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
            .read_ahead("Select By Attributes", true, |s, p, _| Ok(by_attributes_ahead(s, p).into()))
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
        C::new("select.all", "Select All", "Data › Selection", select_all).roles(&[]).effects(crate::policy::Effects::NONE)
            .on_a_copy(OnACopy::UnlessItTouchesFiles)
            .read_ahead("Select All", true, |s, p, _| Ok(select_all_ahead(s, p).into()))
            .params(r#"{"layer"?: name|id (default: the active layer; selects only the features drawn, leaving out those hidden by a definition query, time window or display filter)}"#)
        .when(need_layer),
        C::new("select.switch", "Switch Selection", "Data › Selection", select_switch).roles(&[]).effects(crate::policy::Effects::NONE)
            .on_a_copy(OnACopy::UnlessItTouchesFiles)
            .read_ahead("Switch Selection", true, |s, p, _| Ok(select_switch_ahead(s, p).into()))
            .params(r#"{"layer"?: name|id (default: the active layer; switches only the features drawn, leaving out those hidden by a definition query, time window or display filter)}"#)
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
            layer_from_selection(s, p)
        }).roles(&[]).effects(crate::policy::Effects::NONE).params(r#"{"layer"?: name|id (default: the active layer, which need not be the layer last selected in)}"#)
        .read_ahead("Make Layer From Selected Features", false, |s, p, _| Ok(layer_from_selection_ahead(s, p).into()))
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

/// Looks at Cancel every [`rustgis_data::query::CHECK_ROWS`] rows.
fn look_every(i: usize) -> Result<(), String> {
    if i > 0 && i.is_multiple_of(rustgis_data::query::CHECK_ROWS) {
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Whether `command` with `p` needs background read-ahead work in the desktop app (#5847).
/// Mirrors the preconditions of [`select_all_ahead`], [`select_switch_ahead`] and
/// [`by_attributes_ahead`] without scanning polygon geometries, and of
/// [`layer_from_selection_ahead`], so unfiltered `select.all` / `select.switch`, standalone tables,
/// invalid clauses and small selections stay inline even while another read is running.
pub fn reads_ahead(s: &Session, command: &str, p: &Value) -> bool {
    match command {
        "select.layerFromSelection" => {
            s.layer_id(p).ok().and_then(|id| s.map().layer(id)).is_some_and(|l| l.selection.len() >= COPY_AHEAD_ROWS)
        }
        "select.all" | "select.switch" => {
            s.layer_id(p).ok().and_then(|id| s.map().layer(id)).is_some_and(|l| l.has_drawn_filter(s.scale()))
        }
        "select.byAttributes" => {
            if !matches!(named_table(s, p), Ok(None)) {
                return false;
            }
            let Ok(id) = s.layer_id(p) else { return false };
            let Some(w) = ps(p, "where") else { return false };
            let Some(layer) = s.map().layer(id) else { return false };
            rustgis_data::query::parse_fields_with_diagnostics(w, &layer.dataset).is_ok()
        }
        _ => false,
    }
}

/// The fewest selected rows whose copy is made off the window thread: fewer take no time worth
/// waiting for.
pub(crate) const COPY_AHEAD_ROWS: usize = 50_000;

/// The dataset `select.layerFromSelection` makes of the rows `selection` lists of `from`, counting
/// them for the progress and looking at Cancel a part at a time.
fn selection_dataset(
    name: &str,
    geometry_type: rustgis_data::GeometryType,
    from: &rustgis_data::Dataset,
    selection: &[usize],
) -> Result<rustgis_data::Dataset, String> {
    if selection.is_empty() {
        return Err(rustgis_data::error::ErrorCode::NothingSelected.message("nothing is selected in this layer"));
    }
    let mut ds = rustgis_data::Dataset::new(format!("{name} selection"), geometry_type, from.fields.clone());
    // Its coordinates as they are, held in the layer's system, which it exports in.
    ds.held_in = from.held_in;
    ds.crs = from.crs;
    // What the import lost, Define Projection can't recover in the copy either.
    ds.crs_incomplete = from.crs_incomplete;
    ds.zm_dropped = from.zm_dropped;
    ds.crs_block = from.crs_block.clone();
    ds.polygon_on_left = from.polygon_on_left;
    // Shares the input's storage where it keeps every row of a part, rather than a second copy of
    // them; every copied buffer grows fallibly.
    rustgis_data::progress::begin(selection.len());
    ds.features = from.features.subset(selection, rustgis_data::progress::step).map_err(|e| match e {
        rustgis_data::CopyStop::Memory(e) => rustgis_data::error::ErrorCode::OutOfMemory
            .message(format!("not enough memory to make a layer from the selected features: {e}")),
        rustgis_data::CopyStop::Step(e) => e.to_string(),
    })?;
    ds.features.fit_values(ds.fields.len());
    Ok(ds)
}

/// The copy `select.layerFromSelection` made on a thread of its own, with what it read.
struct CopyAhead {
    input: SelectInput,
    made: Result<rustgis_data::Dataset, String>,
}

/// Makes a large selection's copy off the window thread (#5982).
fn layer_from_selection_ahead(s: &mut Session, p: &Value) -> Option<super::reads::ReadWork> {
    let id = s.layer_id(p).ok()?;
    if s.map().layer(id)?.selection.len() < COPY_AHEAD_ROWS {
        return None;
    }
    let input = SelectInput::layer(s, id, true)?;
    Some(super::reads::ahead("Make Layer From Selected Features", "select.layerFromSelection".into(), move || {
        let made = input
            .layers
            .first()
            .ok_or_else(|| "no layer".to_string())
            .and_then(|l| selection_dataset(&l.name, l.drawn.geometry_type(), &l.data, l.selection.as_deref().unwrap_or_default()));
        CopyAhead { input, made }
    }))
}

fn layer_from_selection(s: &mut Session, p: &Value) -> CmdResult {
    let ahead = super::reads::take::<CopyAhead>(s, "select.layerFromSelection");
    let id = s.layer_id(p)?;
    let ds = match ahead {
        Some(a) => {
            if !a.input.matches_layer(s, id) {
                return Err("the layer, its selection or the map changed while the layer was being made: run it again".into());
            }
            a.made?
        }
        None => {
            let l = s.map().layer(id).ok_or("no layer")?;
            selection_dataset(&l.name, l.geometry_type(), &l.dataset, &l.selection)?
        }
    };
    let nid = super::layer::add_dataset(s, ds);
    Ok(json!({"layer": nid}))
}

/// Prepared rows for `select.all` or `select.switch`, with the snapshot it read.
struct LayerRowsAhead {
    input: SelectInput,
    found: Result<(Vec<usize>, u64), String>,
}

fn select_all_rows(input: &SelectInput) -> Result<(Vec<usize>, u64), String> {
    let layer = input.layers.first().ok_or("no layer")?;
    let drawn = layer.drawn.drawn_rows_checked(input.scale).map_err(|e| e.to_string())?;
    let mut rows = Vec::new();
    for (r, shown) in drawn.into_iter().enumerate() {
        look_every(r)?;
        if shown {
            rows.push(r);
        }
    }
    let count = rows.len() as u64;
    Ok((rows, count))
}

/// Prepares `select.all` off the window thread only when the layer has a row-level filter at the
/// current scale (#5847). An unfiltered `select.all` stays inline.
fn select_all_ahead(s: &mut Session, p: &Value) -> Option<super::reads::ReadWork> {
    let id = s.layer_id(p).ok()?;
    let scale = s.scale();
    if !s.map().layer(id)?.has_drawn_filter(scale) {
        return None;
    }
    let input = SelectInput::layer(s, id, false)?;
    Some(super::reads::ahead("Select All", "select.all".into(), move || {
        let found = select_all_rows(&input);
        LayerRowsAhead { input, found }
    }))
}

fn select_all(s: &mut Session, p: &Value) -> CmdResult {
    let ahead = super::reads::take::<LayerRowsAhead>(s, "select.all");
    let id = s.layer_id(p)?;
    // As every selection tool, only the features drawn (#5836).
    let (rows, drawn) = match ahead {
        Some(a) => {
            if !a.input.matches_layer(s, id) {
                return Err("the layer or the map changed while Select All ran: select again".into());
            }
            a.found?
        }
        None => {
            let l = s.map().layer(id).ok_or("no layer")?;
            let scale = s.scale();
            if l.has_drawn_filter(scale) {
                let drawn = l.drawn_rows_checked(scale).map_err(|e| e.to_string())?;
                let rows: Vec<usize> = drawn.into_iter().enumerate().filter_map(|(r, shown)| shown.then_some(r)).collect();
                let count = rows.len() as u64;
                (rows, count)
            } else {
                // Unfiltered: every row is drawn, so no expression is evaluated; the only work is
                // building the selection vector that is immediately stored on the layer (#5847).
                // Filtered layers run on the background worker via `select_all_ahead`.
                let n = l.dataset.features.len();
                ((0..n).collect(), n as u64)
            }
        }
    };
    set(s, id, rows, Mode::New);
    say_streamed_covered(s, id, Covered::Selected, drawn);
    Ok(Value::Null)
}

fn select_switch_rows(input: &SelectInput) -> Result<(Vec<usize>, u64), String> {
    let layer = input.layers.first().ok_or("no layer")?;
    let selected = layer.selection.as_deref().unwrap_or(&[]);
    let drawn = layer.drawn.drawn_rows_checked(input.scale).map_err(|e| e.to_string())?;
    let n = layer.data.features.len();
    let mut mask = if selected.is_empty() { Vec::new() } else { vec![false; n] };
    for (i, r) in selected.iter().enumerate() {
        look_every(i)?;
        if let Some(m) = mask.get_mut(*r) {
            *m = true;
        }
    }
    let mut drawn_count = 0u64;
    let mut rows = Vec::new();
    for (r, shown) in drawn.into_iter().enumerate() {
        look_every(r)?;
        if shown {
            drawn_count += 1;
            if mask.get(r) != Some(&true) {
                rows.push(r);
            }
        }
    }
    Ok((rows, drawn_count))
}

/// Prepares `select.switch` off the window thread only when the layer has a row-level filter at the
/// current scale (#5847). An unfiltered `select.switch` stays inline.
fn select_switch_ahead(s: &mut Session, p: &Value) -> Option<super::reads::ReadWork> {
    let id = s.layer_id(p).ok()?;
    let scale = s.scale();
    if !s.map().layer(id)?.has_drawn_filter(scale) {
        return None;
    }
    let input = SelectInput::layer(s, id, true)?;
    Some(super::reads::ahead("Switch Selection", "select.switch".into(), move || {
        let found = select_switch_rows(&input);
        LayerRowsAhead { input, found }
    }))
}

fn select_switch(s: &mut Session, p: &Value) -> CmdResult {
    let ahead = super::reads::take::<LayerRowsAhead>(s, "select.switch");
    let id = s.layer_id(p)?;
    // Only drawn features are switched: a selected feature hidden since drops out of the selection.
    let (rows, drawn) = match ahead {
        Some(a) => {
            if !a.input.matches_layer(s, id) {
                return Err("the layer or the map changed while Switch Selection ran: select again".into());
            }
            a.found?
        }
        None => {
            let l = s.map().layer(id).ok_or("no layer")?;
            let scale = s.scale();
            if l.has_drawn_filter(scale) {
                let selected = l.selection_mask();
                let mut drawn = 0u64;
                let mut rows = Vec::new();
                for (r, shown) in l.drawn_rows_checked(scale).map_err(|e| e.to_string())?.into_iter().enumerate() {
                    if shown {
                        drawn += 1;
                        if selected.get(r) != Some(&true) {
                            rows.push(r);
                        }
                    }
                }
                (rows, drawn)
            } else {
                // Unfiltered: every row is drawn, so no expression is evaluated; building the
                // complement vector stays inline on the window thread (#5847), while filtered
                // layers run on the background worker via `select_switch_ahead`.
                let selected = l.selection_mask();
                let n = l.dataset.features.len();
                let rows: Vec<usize> = (0..n).filter(|r| selected.get(*r) != Some(&true)).collect();
                (rows, n as u64)
            }
        }
    };
    set(s, id, rows, Mode::New);
    say_streamed_covered(s, id, Covered::Switched, drawn);
    Ok(Value::Null)
}

/// What `select.byAttributes` computed for a layer: the resulting selection (already sorted,
/// deduplicated and in bounds) and the counts its notices and return value report.
struct ByAttributesFound {
    selection: Vec<usize>,
    applied: usize,
    unselected: usize,
}

/// An attribute selection made on a thread of its own, with the inputs it read.
struct ByAttributesAhead {
    input: SelectInput,
    where_: String,
    mode: Mode,
    found: Result<ByAttributesFound, String>,
}

fn by_attributes_eval(layer: &rustgis_map::Layer, scale: f64, existing: &[usize], w: &str, m: Mode) -> Result<ByAttributesFound, String> {
    // As every selection tool, only the features drawn: the definition query, time window and
    // display filters hide the rest (#1995). Skip building a drawn mask when nothing restricts rows.
    let drawn = if layer.has_drawn_filter(scale) { Some(layer.drawn_rows_checked(scale).map_err(|e| e.to_string())?) } else { None };
    // Split in place, so only the hidden matches get a list of their own.
    let mut rows = rustgis_data::query::select_with_diagnostics_checked(w, &layer.dataset)?;
    let mut hidden = Vec::new();
    if let Some(drawn) = &drawn {
        for (i, r) in rows.iter().enumerate() {
            look_every(i)?;
            if drawn.get(*r) == Some(&false) {
                hidden.push(*r);
            }
        }
        if !hidden.is_empty() {
            rows.retain(|r| drawn.get(*r).is_none_or(|d| *d));
        }
    }
    let applied = rows.len();
    let n = layer.dataset.features.len();
    // The selection the mode leaves, not the rows it was applied to: after Add, Remove or Subset
    // they differ (#4165). The mode's operand is the drawn matches only, so a feature selected
    // before it was hidden is kept by Add and Remove (and counted) and dropped by Subset.
    let selection = match m {
        Mode::New => rows,
        Mode::Add => {
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
            let mut sorted = true;
            for (i, pair) in existing.windows(2).enumerate() {
                look_every(i)?;
                if let [a, b] = pair
                    && a > b
                {
                    sorted = false;
                    break;
                }
            }
            if sorted {
                // Both `existing` and `rows` are sorted ascending: merge in one linear pass with
                // periodic Cancel checks and no sort on the full union.
                let mut sel = Vec::with_capacity(existing.len().saturating_add(rows.len()));
                let (mut i, mut j, mut steps) = (0usize, 0usize, 0usize);
                while let (Some(&a), Some(&b)) = (existing.get(i), rows.get(j)) {
                    look_every(steps)?;
                    steps += 1;
                    let next = if a <= b {
                        i += 1;
                        a
                    } else {
                        j += 1;
                        b
                    };
                    if next < n && sel.last() != Some(&next) {
                        sel.push(next);
                    }
                }
                while let Some(&a) = existing.get(i) {
                    look_every(steps)?;
                    steps += 1;
                    i += 1;
                    if a < n && sel.last() != Some(&a) {
                        sel.push(a);
                    }
                }
                while let Some(&b) = rows.get(j) {
                    look_every(steps)?;
                    steps += 1;
                    j += 1;
                    if b < n && sel.last() != Some(&b) {
                        sel.push(b);
                    }
                }
                sel
            } else {
                let mut sel = Vec::with_capacity(existing.len().saturating_add(rows.len()));
                for (i, &r) in existing.iter().enumerate() {
                    look_every(i)?;
                    if r < n {
                        sel.push(r);
                    }
                }
                for (i, r) in rows.into_iter().enumerate() {
                    look_every(i)?;
                    sel.push(r);
                }
                sel.sort_unstable();
                sel.dedup();
                sel
            }
        }
        Mode::Remove | Mode::Subset => {
            let keep = m == Mode::Subset;
            let mut sel = Vec::new();
            for (i, &r) in existing.iter().enumerate() {
                look_every(i)?;
                if r < n && rows.binary_search(&r).is_ok() == keep {
                    sel.push(r);
                }
            }
            sel.sort_unstable();
            sel.dedup();
            sel
        }
    };
    // Hidden matches the selection holds (Add or Remove leave one selected before it was hidden)
    // aren't counted as "aren't selected".
    let mut unselected = 0usize;
    for (i, r) in hidden.iter().enumerate() {
        look_every(i)?;
        if selection.binary_search(r).is_err() {
            unselected += 1;
        }
    }
    Ok(ByAttributesFound { selection, applied, unselected })
}

/// Prepares `select.byAttributes` on a layer off the window thread (#5847). Standalone tables and
/// invalid requests prepare nothing so they answer inline.
fn by_attributes_ahead(s: &mut Session, p: &Value) -> Option<super::reads::ReadWork> {
    if named_table(s, p).ok()?.is_some() {
        return None;
    }
    let id = s.layer_id(p).ok()?;
    let w = ps(p, "where")?.to_string();
    let m = mode(p);
    // Validate syntax, fields and geometry type without scanning polygon geometries for `$area`
    // ambiguity on the window thread: schema errors answer inline, and the worker validates `$area`.
    {
        let layer = s.map().layer(id)?;
        rustgis_data::query::parse_fields_with_diagnostics(&w, &layer.dataset).ok()?;
    }
    let input = SelectInput::layer(s, id, m != Mode::New)?;
    Some(super::reads::ahead("Select By Attributes", "select.byAttributes".into(), move || {
        let found = input
            .layers
            .first()
            .ok_or_else(|| "no layer".to_string())
            .and_then(|layer| by_attributes_eval(&layer.drawn, input.scale, layer.selection.as_deref().unwrap_or(&[]), &w, m));
        ByAttributesAhead { input, where_: w, mode: m, found }
    }))
}

fn by_attributes(s: &mut Session, p: &Value) -> CmdResult {
    let ahead = super::reads::take::<ByAttributesAhead>(s, "select.byAttributes");
    if let Some(i) = named_table(s, p)? {
        return table_by_attributes(s, i, p);
    }
    let id = s.layer_id(p)?;
    let w = ps(p, "where").ok_or("where is required")?;
    let m = mode(p);
    let found = match ahead {
        Some(a) => {
            if a.where_ != w || a.mode != m || !a.input.matches_layer(s, id) {
                return Err("the layer or the map changed while Select By Attributes ran: select again".into());
            }
            a.found?
        }
        None => {
            let layer = s.map().layer(id).ok_or("no layer")?;
            by_attributes_eval(layer, s.scale(), &layer.selection, w, m)?
        }
    };
    if m == Mode::New {
        s.map_mut().clear_selection();
    }
    s.selection_intent = s.selection_intent.max(s.selection_epoch());
    let layer = s.map_mut().layer_mut(id).ok_or("no layer")?;
    // `by_attributes_eval` already returned rows sorted, deduplicated and in bounds, so assigning
    // directly avoids re-filtering and sorting on the window thread as `apply` would.
    layer.selection = found.selection;
    let selected = layer.selection.len();
    let unselected = found.unselected;
    let applied = found.applied;
    let searched = partly_read(layer).map(|(_, read, total)| (read, total));
    // Parsed again for the hint alone, against the fields: no row or geometry is read.
    let counted_unit = (layer.dataset.geometry_type == rustgis_data::GeometryType::Polyline)
        .then(|| rustgis_data::query::parse_fields(w, &layer.dataset).ok())
        .flatten()
        .and_then(|expr| rustgis_data::query::counted_unit(&expr));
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
    if let Some(unit) = counted_unit {
        super::edit::say_counted_unit(s, unit);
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
                    clustered.binary_search(r).is_ok() || l.dataset.features.row(*r).is_some_and(|f| f.extent().intersects(&own))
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

/// What a background selection reads of one layer: its rows shared (no copy), and a light layer
/// carrying only what decides which rows are drawn, so a thread can build the drawn mask.
struct SelectLayer {
    id: u32,
    instance: u64,
    name: String,
    data: rustgis_data::Dataset,
    drawn: rustgis_map::Layer,
    query: Option<String>,
    filters: Vec<rustgis_map::effects::DisplayFilter>,
    time: Option<(String, Option<(f64, f64)>)>,
    /// Captured only when the prepared result depends on the existing selection
    /// (`select.switch`, and `select.byAttributes` in Add/Remove/Subset modes).
    selection: Option<Vec<usize>>,
}

impl SelectLayer {
    fn of(l: &rustgis_map::Layer, scale: f64, with_selection: bool) -> Self {
        let mut drawn = rustgis_map::Layer::new(l.id, l.dataset.clone());
        drawn.definition_query = l.definition_query.clone();
        drawn.time = l.time.clone();
        drawn.display_filters = l.display_filters.clone();
        drawn.source = l.source.clone();
        Self {
            id: l.id,
            instance: l.instance_id(),
            name: l.name.clone(),
            data: l.dataset.clone(),
            drawn,
            query: l.definition_query.clone(),
            filters: l.display_filters.iter().filter(|f| f.applies(scale)).cloned().collect(),
            time: l.time.as_ref().map(|t| (t.field.clone(), t.window)),
            selection: with_selection.then(|| l.selection.clone()),
        }
    }

    fn same(&self, other: &Self) -> bool {
        self.matches_snapshot(LayerSnapshot {
            id: other.id,
            instance: other.instance,
            name: &other.name,
            data: &other.data,
            drawn: &other.drawn,
            query: &other.query,
            time: other.time.as_ref().map(|(f, w)| (f.as_str(), *w)),
            selection: other.selection.as_deref(),
            filters_same: self.filters == other.filters,
        })
    }

    fn matches(&self, l: &rustgis_map::Layer, scale: f64) -> bool {
        self.matches_snapshot(LayerSnapshot {
            id: l.id,
            instance: l.instance_id(),
            name: &l.name,
            data: &l.dataset,
            drawn: l,
            query: &l.definition_query,
            time: l.time.as_ref().map(|t| (t.field.as_str(), t.window)),
            selection: self.selection.is_some().then_some(l.selection.as_slice()),
            filters_same: self.filters.iter().eq(l.display_filters.iter().filter(|f| f.applies(scale))),
        })
    }

    fn matches_snapshot(&self, other: LayerSnapshot<'_>) -> bool {
        self.id == other.id
            && self.instance == other.instance
            && self.name == other.name
            && self.data.features.shares(&other.data.features)
            && self.data.fields == other.data.fields
            && self.data.crs == other.data.crs
            && self.data.held_in == other.data.held_in
            && self.data.geometry_type == other.data.geometry_type
            && self.data.windowed == other.data.windowed
            && self.data.polygon_on_left == other.data.polygon_on_left
            && self.drawn.same_drawn_source(other.drawn)
            && self.query == *other.query
            && other.filters_same
            && same_time(&self.time, other.time)
            && self.selection.as_deref() == other.selection
    }
}

struct LayerSnapshot<'a> {
    id: u32,
    instance: u64,
    name: &'a str,
    data: &'a rustgis_data::Dataset,
    drawn: &'a rustgis_map::Layer,
    query: &'a Option<String>,
    time: Option<(&'a str, Option<(f64, f64)>)>,
    selection: Option<&'a [usize]>,
    filters_same: bool,
}

fn same_time(a: &Option<(String, Option<(f64, f64)>)>, b: Option<(&str, Option<(f64, f64)>)>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some((fa, wa)), Some((fb, wb))) => {
            fa.as_str() == fb
                && match (wa, wb) {
                    (None, None) => true,
                    (Some((a0, a1)), Some((b0, b1))) => a0.to_bits() == b0.to_bits() && a1.to_bits() == b1.to_bits(),
                    _ => false,
                }
        }
        _ => false,
    }
}

/// The layers and map a background selection read, to refuse its result when they are not the ones
/// it lands on.
struct SelectInput {
    opened: u64,
    map: u64,
    /// Used to build the drawn mask only: which layers are selectable at it and which display
    /// filters apply are compared, so zooming without changing them leaves the result good.
    scale: f64,
    /// Datum grid generation when prepared: a grid arriving changes `$area`/`$length` expressions.
    grids: u64,
    /// Session selection intent when prepared (`Some` for single-layer background selections, so
    /// a later Clear Selection or selection on another layer isn't overwritten; `None` for radius
    /// selection, which applies its mode to the selection present at landing).
    selection_intent: Option<u64>,
    layers: Vec<SelectLayer>,
    _retained: crate::undo_memory::ReadRows,
}

impl SelectInput {
    fn selectable(s: &mut Session) -> Self {
        let (opened, scale) = (s.opened, s.scale());
        let map = s.map().instance_id();
        let grids = rustgis_data::raster::crs::grid_generation();
        let layers: Vec<SelectLayer> = s.map_mut().selectable_layers(scale).map(|l| SelectLayer::of(l, scale, false)).collect();
        let pieces = layers.iter().flat_map(|l| l.data.features.pieces()).collect();
        Self { opened, map, scale, grids, selection_intent: None, _retained: s.undo_memory.readers().retain(pieces), layers }
    }

    fn layer(s: &mut Session, id: u32, with_selection: bool) -> Option<Self> {
        let (opened, scale) = (s.opened, s.scale());
        let map = s.map().instance_id();
        let grids = rustgis_data::raster::crs::grid_generation();
        let selection_intent = Some(s.selection_intent);
        let layer = SelectLayer::of(s.map().layer(id)?, scale, with_selection);
        let pieces = layer.data.features.pieces().collect();
        Some(Self { opened, map, scale, grids, selection_intent, _retained: s.undo_memory.readers().retain(pieces), layers: vec![layer] })
    }

    /// Whether `now` holds the same rows, fields, queries, filters and time windows in the same
    /// layers of the same map and project. Rows compare by allocation; radius searches capture no
    /// selection, so nothing row-sized is visited on the window.
    fn same(&self, now: &Self) -> bool {
        self.opened == now.opened
            && self.map == now.map
            && self.grids == now.grids
            && self.selection_intent == now.selection_intent
            && self.layers.len() == now.layers.len()
            && self.layers.iter().zip(&now.layers).all(|(a, b)| a.same(b))
    }

    /// Whether `s` still holds the same rows, fields, queries, filters, time window and selection
    /// intent (plus target selection when captured) for layer `id` without cloning on the window.
    /// Selection intent is compared by counter first so concurrent Clear Selection or another
    /// layer's selection is rejected in O(1); captured selections compare by reference.
    fn matches_layer(&self, s: &Session, id: u32) -> bool {
        let Some(layer) = self.layers.first() else { return false };
        let Some(current) = s.map().layer(id) else { return false };
        self.opened == s.opened
            && self.map == s.map().instance_id()
            && self.grids == rustgis_data::raster::crs::grid_generation()
            && self.selection_intent.is_none_or(|intent| intent == s.selection_intent)
            && self.layers.len() == 1
            && layer.matches(current, s.scale())
    }
}

/// What a radius search found: the rows to select, and what its notices count.
struct RadiusFound {
    hits: Vec<(u32, Vec<usize>)>,
    bounded: Vec<(String, usize)>,
    invalid: Vec<(String, usize, usize)>,
}

/// Searches the drawn rows of each layer, looking at Cancel between layers, during each layer's
/// drawn-row filter passes ([`rustgis_map::Layer::drawn_rows_checked`]) and between shapes
/// ([`network::within_report`]); one shape's measure has no check of its own. It runs one thread:
/// the polar step budget is shared in row order, and the answer must be the same as one thread's,
/// bit for bit.
fn radius_search(input: &SelectInput, center: Coord, radius: f64) -> Result<RadiusFound, String> {
    let mut found = RadiusFound { hits: Vec::new(), bounded: Vec::new(), invalid: Vec::new() };
    for layer in &input.layers {
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        let drawn = layer.drawn.drawn_rows_checked(input.scale).map_err(|e| e.to_string())?;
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
    input: SelectInput,
    found: Result<RadiusFound, String>,
}

/// The search `select.byRadius` makes before it runs in the desktop app (#3241): on a thread of its
/// own, with progress and Cancel. A request that can't run prepares nothing: the command says why.
fn radius_ahead(s: &mut Session, p: &Value) -> Option<super::reads::ReadWork> {
    area_mode(p).ok()?;
    let (center, radius) = radius_request(s, p).ok()?;
    let input = SelectInput::selectable(s);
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
    let now = SelectInput::selectable(s);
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

    /// A layer with a definition query, display filter and time window, plus a second layer holding
    /// an unrelated selection so `new` vs `add`/`remove`/`subset` can be told apart.
    fn filtered_fixture(rows: usize) -> (Session, u32, u32) {
        let mut s = Session::new(Project::default());
        let mut ds =
            Dataset::new("Items", GeometryType::Point, vec![Field::new("n", FieldType::Integer), Field::new("date", FieldType::Text)]);
        for i in 0..rows {
            let day = (i % 5) + 1;
            ds.push(
                Some(Geometry::Point(Coord::new(i as f64 * 0.001, 0.0))),
                vec![DataValue::Int(i as i64), DataValue::Text(format!("2025-01-0{day}T00:00:00Z"))],
            );
        }
        let id = s.map_mut().add_dataset(ds);
        let mut other_ds = Dataset::new("Other", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
        other_ds.push(Some(Geometry::Point(Coord::new(9.0, 9.0))), vec![DataValue::Int(1)]);
        let other = s.map_mut().add_dataset(other_ds);
        let scale = s.scale();
        let l = s.map_mut().layer_mut(id).unwrap();
        // Definition query hides multiples of 7; time window keeps days 1..=3; display filter keeps n % 2 = 0.
        l.definition_query = Some("n % 7 <> 0".into());
        let start = rustgis_map::time::instants(&l.dataset, "date")[0].unwrap();
        let end = rustgis_map::time::instants(&l.dataset, "date")[3].unwrap();
        let mut binding = rustgis_map::time::TimeBinding::new("date");
        binding.window = Some((start, end));
        l.time = Some(binding);
        l.display_filters = vec![rustgis_map::effects::DisplayFilter {
            name: "Even".into(),
            min_scale: Some(scale * 2.0),
            max_scale: Some(scale * 0.5),
            where_: "n % 2 = 0".into(),
        }];
        s.active_layer = Some(id);
        (s, id, other)
    }

    fn run_prepared(s: &mut Session, command: &str, p: &Value) -> (Value, Vec<String>) {
        use crate::cmd::reads::{read_ahead, read_land};
        use rustgis_analysis::control::Control;
        let mark = s.notice_mark();
        let read = read_ahead(s, command, p).unwrap();
        assert!(read.reads(), "{command} should prepare background work");
        let done = read.run(&Control::stoppable()).unwrap();
        let out = read_land(s, done).unwrap();
        let notices = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        (out, notices)
    }

    fn run_inline(s: &mut Session, command: &str, p: &Value) -> (Value, Vec<String>) {
        let mark = s.notice_mark();
        let out = s.run(command, p).unwrap();
        let notices = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        (out, notices)
    }

    /// Prepared and inline give the same selection, result JSON and notices for `select.all`,
    /// `select.switch` and every mode of `select.byAttributes` under a definition query, display
    /// filter and time window, including hidden matches.
    #[test]
    fn filtered_selection_prepared_matches_inline_across_commands_and_modes() {
        let cases: Vec<(&str, Value, Vec<usize>)> = vec![
            ("select.all", json!({}), vec![0, 5]),
            ("select.switch", json!({}), vec![0, 2, 12]),
            ("select.byAttributes", json!({"where": "n < 20", "mode": "new"}), vec![0, 2]),
            ("select.byAttributes", json!({"where": "n < 20", "mode": "add"}), vec![0, 1, 14]),
            ("select.byAttributes", json!({"where": "n < 20", "mode": "remove"}), vec![0, 2, 12, 14]),
            ("select.byAttributes", json!({"where": "n < 20", "mode": "subset"}), vec![0, 2, 12, 14]),
        ];
        for (command, params, seed) in cases {
            let (mut a, id, other) = filtered_fixture(30);
            let (mut b, _, _) = filtered_fixture(30);
            for s in [&mut a, &mut b] {
                s.map_mut().layer_mut(id).unwrap().selection = seed.clone();
                s.map_mut().layer_mut(other).unwrap().selection = vec![0];
            }
            let (out_inline, notices_inline) = run_inline(&mut a, command, &params);
            let (out_prep, notices_prep) = run_prepared(&mut b, command, &params);
            assert_eq!(out_prep, out_inline, "{command} {params}: result JSON");
            assert_eq!(notices_prep, notices_inline, "{command} {params}: notices");
            assert_eq!(selected(&b, id), selected(&a, id), "{command} {params}: layer selection");
            assert_eq!(selected(&b, other), selected(&a, other), "{command} {params}: other layer selection");
        }
    }

    /// Cancelling while evaluating a definition query, display filter or where clause stops the
    /// background selection and leaves the selection and project untouched.
    #[test]
    fn filtered_selection_cancel_leaves_selection_and_project_unchanged() {
        use crate::cmd::reads::{read_ahead, read_land};
        use rustgis_analysis::control::Control;
        let commands =
            [("select.all", json!({})), ("select.switch", json!({})), ("select.byAttributes", json!({"where": "n >= 10", "mode": "add"}))];
        for (command, params) in commands {
            let (mut s, id, _) = filtered_fixture(600);
            s.map_mut().layer_mut(id).unwrap().selection = vec![1, 3];
            let before = serde_json::to_value(&s.project).unwrap();
            // First-check cancel and mid-loop cancel (past row 256).
            for control in [Control::cancelled_once_started(), Control::cancelled_at_look(3)] {
                let read = read_ahead(&mut s, command, &params).unwrap();
                assert!(read.reads(), "{command} should prepare background work");
                let cancelled = read.run(&control).and_then(|done| read_land(&mut s, done));
                assert!(cancelled.as_ref().is_err_and(|e| e.contains("cancelled")), "{command}: {cancelled:?}");
                assert!(control.looked() > 0, "{command} never looked at Cancel");
                assert_eq!(selected(&s, id), [1, 3], "{command} changed selection on Cancel");
                assert_eq!(serde_json::to_value(&s.project).unwrap(), before, "{command} changed project on Cancel");
            }
        }
    }

    /// Editing the layer, changing its filter/query/time/scale, or changing a selection the mode
    /// depends on between preparing and landing refuses the stale result without changing selection.
    #[test]
    fn filtered_selection_refuses_stale_snapshot_when_layer_or_filter_changes() {
        use crate::cmd::reads::{read_ahead, read_land};
        use rustgis_analysis::control::Control;
        for (command, params) in [
            ("select.all", json!({})),
            ("select.switch", json!({})),
            ("select.byAttributes", json!({"where": "n < 20", "mode": "new"})),
            ("select.byAttributes", json!({"where": "n < 20", "mode": "add"})),
        ] {
            // 1. Layer edited (feature added) while prepared.
            let (mut s, id, _) = filtered_fixture(20);
            s.map_mut().layer_mut(id).unwrap().selection = vec![5];
            let done = read_ahead(&mut s, command, &params).unwrap().run(&Control::stoppable()).unwrap();
            s.run("edit.addFeature", &json!({"layer": id, "geometry": {"type": "Point", "coordinates": [1.0, 1.0]}})).unwrap();
            let kept = selected(&s, id);
            assert!(read_land(&mut s, done).is_err(), "{command}: edited layer should refuse stale result");
            assert_eq!(selected(&s, id), kept, "{command}: stale selection landed after edit");

            // 2. Display filter changed while prepared.
            let (mut s, id, _) = filtered_fixture(20);
            s.map_mut().layer_mut(id).unwrap().selection = vec![5];
            let done = read_ahead(&mut s, command, &params).unwrap().run(&Control::stoppable()).unwrap();
            s.map_mut().layer_mut(id).unwrap().display_filters[0].where_ = "n % 2 = 1".into();
            assert!(read_land(&mut s, done).is_err(), "{command}: changed filter should refuse stale result");
            assert_eq!(selected(&s, id), [5], "{command}: stale selection landed after filter change");

            // 3. Scale changed past the display filter's scale bound while prepared.
            let (mut s, id, _) = filtered_fixture(20);
            s.map_mut().layer_mut(id).unwrap().selection = vec![5];
            let done = read_ahead(&mut s, command, &params).unwrap().run(&Control::stoppable()).unwrap();
            s.map_mut().camera.res *= 10.0;
            assert!(read_land(&mut s, done).is_err(), "{command}: changed scale across filter should refuse stale result");
            assert_eq!(selected(&s, id), [5], "{command}: stale selection landed after scale change");
        }

        // 4. Direct selection mutation between preparing and landing: refused where the mode depends on it.
        for (command, params, depends) in [
            ("select.all", json!({}), false),
            ("select.switch", json!({}), true),
            ("select.byAttributes", json!({"where": "n < 20", "mode": "new"}), false),
            ("select.byAttributes", json!({"where": "n < 20", "mode": "add"}), true),
            ("select.byAttributes", json!({"where": "n < 20", "mode": "remove"}), true),
            ("select.byAttributes", json!({"where": "n < 20", "mode": "subset"}), true),
        ] {
            let (mut s, id, _) = filtered_fixture(20);
            s.map_mut().layer_mut(id).unwrap().selection = vec![2];
            let done = read_ahead(&mut s, command, &params).unwrap().run(&Control::stoppable()).unwrap();
            s.map_mut().layer_mut(id).unwrap().selection = vec![6];
            let landed = read_land(&mut s, done);
            if depends {
                assert!(landed.is_err(), "{command} {params}: changed selection should refuse stale result");
                assert_eq!(selected(&s, id), [6], "{command} {params}: stale selection landed");
            } else {
                assert!(landed.is_ok(), "{command} {params}: independent mode should still land: {landed:?}");
            }
        }

        // 5. Concurrent Clear Selection or selecting another layer advances selection_intent:
        // refused for all three commands and every mode so a pending selection never overwrites
        // a newer user selection action.
        for (command, params) in [
            ("select.all", json!({})),
            ("select.switch", json!({})),
            ("select.byAttributes", json!({"where": "n < 20", "mode": "new"})),
            ("select.byAttributes", json!({"where": "n < 20", "mode": "add"})),
        ] {
            let (mut s, id, _) = filtered_fixture(20);
            s.map_mut().layer_mut(id).unwrap().selection = vec![2];
            let done = read_ahead(&mut s, command, &params).unwrap().run(&Control::stoppable()).unwrap();
            s.run("select.clear", &json!({})).unwrap();
            assert!(read_land(&mut s, done).is_err(), "{command} {params}: Clear Selection should refuse pending result");
            assert!(selected(&s, id).is_empty(), "{command} {params}: pending result restored cleared selection");

            let (mut s, _id, other) = filtered_fixture(20);
            let done = read_ahead(&mut s, command, &params).unwrap().run(&Control::stoppable()).unwrap();
            s.run("select.rows", &json!({"layer": other, "rows": [0]})).unwrap();
            assert!(read_land(&mut s, done).is_err(), "{command} {params}: newer selection on another layer should refuse pending result");
            assert_eq!(selected(&s, other), [0], "{command} {params}: pending result erased other layer's selection");
        }
    }

    /// An unfiltered `select.all` or `select.switch` stays inline (prepares no background read);
    /// a display filter outside the current scale, a blank query or an off time slider do not
    /// trigger background work either.
    #[test]
    fn unfiltered_select_all_and_switch_stay_inline() {
        use crate::cmd::reads::{read_ahead, read_land};
        use rustgis_analysis::control::Control;
        let (mut s, id) = numbered();
        s.active_layer = Some(id);
        let scale = s.scale();
        // Blank definition query, off time slider and out-of-scale display filter leave the layer unfiltered.
        let l = s.map_mut().layer_mut(id).unwrap();
        l.definition_query = Some("   ".into());
        l.time = Some(rustgis_map::time::TimeBinding::new("date"));
        l.display_filters = vec![rustgis_map::effects::DisplayFilter {
            name: "Out of scale".into(),
            min_scale: Some(scale * 0.1),
            max_scale: None,
            where_: "n = 1".into(),
        }];
        for command in ["select.all", "select.switch"] {
            assert!(!reads_ahead(&s, command, &json!({})), "unfiltered {command} should not route to readjob");
            let read = read_ahead(&mut s, command, &json!({})).unwrap();
            assert!(!read.reads(), "unfiltered {command} should stay inline");
            let done = read.run(&Control::stoppable()).unwrap();
            read_land(&mut s, done).unwrap();
        }
        assert!(selected(&s, id).is_empty(), "all then switch leaves nothing selected");

        // Invalid SQL or standalone table in `select.byAttributes` prepares no background work.
        let bad = json!({"where": "missing > 1"});
        assert!(!reads_ahead(&s, "select.byAttributes", &bad), "invalid SQL should stay inline");
        let invalid = read_ahead(&mut s, "select.byAttributes", &bad).unwrap();
        assert!(!invalid.reads(), "invalid SQL should not prepare background work");
        assert!(read_land(&mut s, invalid.run(&Control::stoppable()).unwrap()).is_err());

        let mut tbl = Dataset::new("stats", GeometryType::None, vec![Field::new("n", FieldType::Integer)]);
        tbl.push(None, vec![DataValue::Int(1)]);
        s.project.add_table(tbl);
        let tbl_p = json!({"table": "stats", "where": "n = 1"});
        assert!(!reads_ahead(&s, "select.byAttributes", &tbl_p), "standalone table should stay inline");
        let table_read = read_ahead(&mut s, "select.byAttributes", &tbl_p).unwrap();
        assert!(!table_read.reads(), "standalone table stays inline");
        assert_eq!(read_land(&mut s, table_read.run(&Control::stoppable()).unwrap()).unwrap(), json!({"selected": 1, "matched": 1}));

        // `$area` on a polygon layer with an ambiguous ring still routes to the worker (preflight
        // skips the area scan on the window thread) and the worker reports the ambiguous-area error.
        let mut poly_ds = Dataset::new("Polys", GeometryType::Polygon, vec![Field::new("n", FieldType::Integer)]);
        let eq = Geometry::Polygon(vec![vec![vec![
            Coord::new(-180.0, 0.0),
            Coord::new(-60.0, 0.0),
            Coord::new(60.0, 0.0),
            Coord::new(180.0, 0.0),
        ]]]);
        poly_ds.push(Some(eq), vec![DataValue::Int(1)]);
        let poly_id = s.map_mut().add_dataset(poly_ds);
        let area_p = json!({"layer": poly_id, "where": "$area > 0"});
        assert!(reads_ahead(&s, "select.byAttributes", &area_p), "$area should prepare background work");
        let area_read = read_ahead(&mut s, "select.byAttributes", &area_p).unwrap();
        assert!(area_read.reads(), "$area validation runs off the window thread");
        let err = read_land(&mut s, area_read.run(&Control::stoppable()).unwrap()).unwrap_err();
        assert!(err.contains("ambiguous"), "worker should still report ambiguous area: {err}");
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

    /// A large selection is copied on a thread of its own, with Cancel, and lands as the inline copy
    /// does; a selection changed meanwhile is refused (#5982).
    #[test]
    fn a_large_selection_is_copied_off_the_window() {
        use crate::cmd::reads::{read_ahead, read_land};
        use rustgis_analysis::control::Control;
        use rustgis_data::{Dataset, GeometryType};
        let n = super::COPY_AHEAD_ROWS + 10;
        let mut ds = Dataset::new("many", GeometryType::Point, vec![]);
        for i in 0..n {
            ds.push(Some(rustgis_data::Geometry::Point(rustgis_data::Coord::new((i % 100) as f64, 0.0))), vec![]);
        }
        let mut s = Session::new(crate::Project::default());
        let id = crate::cmd::layer::add_dataset(&mut s, ds);
        let p = json!({"layer": id});
        let select = |s: &mut Session, rows: usize| {
            s.run("select.rows", &json!({"layer": id, "rows": (0..rows).collect::<Vec<_>>()})).unwrap();
        };
        select(&mut s, 3);
        assert!(!super::reads_ahead(&s, "select.layerFromSelection", &p));
        select(&mut s, n - 1);
        assert!(super::reads_ahead(&s, "select.layerFromSelection", &p));

        let cancel = Control::stoppable();
        cancel.cancel();
        let read = read_ahead(&mut s, "select.layerFromSelection", &p).unwrap();
        assert!(read.run(&cancel).is_err(), "a cancelled copy lands nothing");

        let done = read_ahead(&mut s, "select.layerFromSelection", &p).unwrap().run(&Control::stoppable()).unwrap();
        let before = s.map().layers.len();
        select(&mut s, n - 2);
        assert!(read_land(&mut s, done).unwrap_err().contains("changed"));
        assert_eq!(s.map().layers.len(), before);

        let done = read_ahead(&mut s, "select.layerFromSelection", &p).unwrap().run(&Control::stoppable()).unwrap();
        let made = read_land(&mut s, done).unwrap()["layer"].as_u64().unwrap() as u32;
        assert_eq!(s.map().layer(made).unwrap().dataset.features.len(), n - 2);
        assert_eq!(s.map().layer(made).unwrap().name, "many selection");
    }
}
