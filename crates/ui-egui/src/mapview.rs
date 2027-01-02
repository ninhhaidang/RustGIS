//! The map view: the rendered map as a texture (re-rendered when the map or camera changes;
//! during pan/zoom the last frame is shifted and scaled for smoothness), the interactive tools,
//! sketches, labels, the identify pop-up, scale bar and north arrow, and the map view tabs.

use egui::{Align2, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, Ui, pos2, vec2};
use rustgis_engine::Tool;
use rustgis_engine::analysis::{
    network::{radius_boundary_point, radius_distance_m},
    selection::MAX_POINTS,
};
use rustgis_engine::data::Geometry;
use rustgis_engine::geom::{
    Coord, Extent, geodesic_length_m, geodesic_ring_area_m2, geodesic_ring_perimeter_m, wgs84_length_m, wgs84_ring_perimeter_area_m2,
};
use rustgis_engine::map::layout::TextAlign;
use rustgis_engine::map::line_place::{LinePlace, OnLine, share_on_line};
use rustgis_engine::map::projection::Flat;
use rustgis_engine::map::symbology::MovedLabel;
use rustgis_engine::map::{Camera, Globe, Projection};
use rustgis_engine::render::rustgis_tiles::Unfinished;
use rustgis_engine::render::rustgis_tiles::{address::Reach, cache};
use rustgis_engine::render::{PlacedLabel, Rendered, View};
use serde_json::{Value, json};

use crate::theme::{Tokens, c32, regular, semibold};
use crate::{RustGisApp, icons};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Key {
    rev: u64,
    cam: (i64, i64, i64, i64, i64),
    size: [usize; 2],
    /// A temporary preview: an exact frame follows once motion settles.
    draft: bool,
    /// The tile cache's generation (0 for a map without tile layers).
    tiles: u64,
    /// Streamed layers' reads finished so far: a new one draws the map again.
    sources: u64,
    /// Which map, and which of its layers in what order, are shown ([`shown_layers`]): a frame
    /// is kept through a change to the contents only while this holds.
    shown: u64,
    /// The live map drawn (`Map::instance_id`): a frame of another map never stands in.
    map: u64,
}

/// Where `labels.lock` turned Lock on: the map, the revision after it, and its camera then.
#[derive(Clone, Copy)]
struct LockPressed {
    map: u64,
    rev: u64,
    camera: Camera,
}

/// Quantises `cam` for frame cache keys and pressed-view matching.
fn quantised_camera(cam: Camera) -> (i64, i64, i64, i64, i64) {
    (
        (cam.center.x * 100.0) as i64,
        (cam.center.y * 100.0) as i64,
        (cam.res * 1000.0) as i64,
        (cam.bearing * 1000.0) as i64,
        (cam.pitch * 1000.0) as i64,
    )
}

#[derive(Clone, Copy, PartialEq)]
enum DragKind {
    Pan,
    /// Turning and tilting the flat map (Ctrl+drag with the Pan tool, as in MapLibre).
    Turn,
    Box,
    /// Drawing a graphic by dragging (rectangle, circle, ellipse, freehand, lasso, picture).
    Sketch,
    SelectLasso,
    SelectRadius,
    /// Moving or inserting a vertex with the Edit Vertices tool.
    Vertex,
    BoxEdit,
    CircleEdit,
    /// Moving the selected text graphic, grabbed by its text (#516): its layer id and row, and
    /// where the press was. Held by the drag itself, so it ends with it, however it ends.
    Text {
        layer: u32,
        row: usize,
        origin: Pos2,
    },
    /// Moving the selected shape (any graphic but a text), grabbed on it: its layer id and row, and
    /// the place pressed. It ends on the primary button's release, which moves the shape; it is
    /// dropped, moving nothing, when what was grabbed changes (see the drag in `interact`: the
    /// selection, the map or project, the tool, what the map draws, an undo or redo, the place
    /// pressed turning off the map, Esc, another button's release, the window losing focus, egui
    /// losing the drag, the project edited by something else, the map not shown).
    Shape {
        layer: u32,
        row: usize,
        /// The place on the map that was grabbed: the press follows it when the view moves under
        /// the drag (the arrow keys), and the move starts from it.
        from: Coord,
        /// The project and the map it was grabbed in (by their identity): another one shown drops
        /// the drag.
        scene: (u64, u64),
    },
    /// Moving a layer's label with the Move Label tool: where the press was. The label, and what
    /// it labels, are in `MapView::moving_label`.
    Label {
        origin: Pos2,
    },
    /// Moving a point of a row of the Georeference table, grabbed on its mark (#5493): the row's index. It ends on
    /// release, which writes the image point's new column and row, or the map point's new x and y.
    GeorefMark {
        row: usize,
        /// The row's map point (the square), not its image point (the circle).
        map: bool,
        /// The scan it was grabbed on ([`crate::analysispane::georef_drag_target`]): another by the release ends the drag.
        target: Option<(u64, u64, bool, usize)>,
    },
    /// Moving or scaling the scan Move Scan is on for (#5876): what was grabbed, the box it lay over and the place pressed,
    /// and the scan ([`crate::analysispane::georef_drag_target`]), which another by the release ends the drag of. It ends on
    /// release, which lays the scan over the box the drag made.
    MoveScan {
        grab: crate::georefscan::Grab,
        /// The box it lay over, and where its corners were on the screen, when the press landed at `from`.
        start: [f64; 4],
        quad: [Pos2; 4],
        /// The turn it had (degrees clockwise, 0 for none): `quad` is the box as drawn, turned by it (#5932).
        turn: f64,
        from: Pos2,
        /// The view it was grabbed in: the corners are on its screen, so another view (a wheel zoom, the arrow keys) drops the drag.
        view: (rustgis_engine::map::Camera, Rect),
        layer: u32,
        target: Option<(u64, u64, bool, usize)>,
    },
}

/// A mark of `row` grabbed, as the press on it leaves the drag.
#[cfg(test)]
pub(crate) fn georef_mark_drag_begin_for_test(app: &mut RustGisApp, row: usize) {
    app.map.drag = Some((Pos2::ZERO, DragKind::GeorefMark { row, map: false, target: None }));
}

#[cfg(test)]
pub(crate) fn georef_mark_dragging_for_test(app: &RustGisApp) -> bool {
    matches!(app.map.drag, Some((_, DragKind::GeorefMark { .. })))
}

/// Drops the drag of a Georeference mark: its row was named before a change of the table (Undo, Redo of its points, #6411).
pub(crate) fn georef_mark_drag_end(app: &mut RustGisApp) {
    if matches!(app.map.drag, Some((_, DragKind::GeorefMark { .. }))) {
        app.map.drag = None;
    }
}

/// The corners of the box a scan lies over, on the screen: none when one can't be placed (off the globe's near side).
fn scan_quad(app: &RustGisApp, rect: Rect, bbox: [f64; 4]) -> Option<[Pos2; 4]> {
    let c = crate::georefscan::corners(bbox);
    Some([
        lonlat_to_screen(app, rect, c[0])?,
        lonlat_to_screen(app, rect, c[1])?,
        lonlat_to_screen(app, rect, c[2])?,
        lonlat_to_screen(app, rect, c[3])?,
    ])
}

/// What a press at `at` grabs of the scan Move Scan is on for (#5876): the scan, what of it, the box it lies over, its turn and
/// where its corners are on the screen, turned as it is drawn.
fn scan_grab(app: &RustGisApp, rect: Rect, at: Pos2) -> Option<(u32, crate::georefscan::Grab, [f64; 4], f64, [Pos2; 4])> {
    let (layer, bbox) = crate::analysispane::georef_move_active(app)?;
    let turn = crate::analysispane::georef_scan_turn(app);
    let quad = crate::georefscan::turned(scan_quad(app, rect, bbox)?, turn);
    Some((layer, crate::georefscan::grab_at(quad, at)?, bbox, turn, quad))
}

/// Graphic shapes drawn by dragging rather than clicking.
fn drag_shape(tool: Tool) -> Option<&'static str> {
    match tool {
        Tool::Graphic(s) if matches!(s, "rectangle" | "circle" | "ellipse" | "freehand" | "lasso" | "picture") => Some(s),
        _ => None,
    }
}

/// Graphic shapes drawn vertex by vertex, finished with a double-click.
fn vertex_shape(tool: Tool) -> bool {
    matches!(tool, Tool::Graphic("line" | "curve" | "polygon"))
}

pub struct Popup {
    pub info: Value,
    pub at: Coord,
    /// Which of the identified features is shown (Visible Layers identifies several).
    pub index: usize,
    /// The map it was opened on (the project's `active_map` then): layer and feature ids belong to
    /// a map, and a duplicated map has the same ones.
    pub map: usize,
    /// The project it was opened on (`Session::opened`): answers still on their way when another
    /// project opens are dropped.
    pub opened: u64,
    /// While the Identify popup is pinned, the screen point the panel stays at: the map can pan or
    /// zoom under it without moving or hiding it. `None` until the pinned pop-up is first drawn.
    pin_pos: Option<Pos2>,
    /// The live map's instance when a hidden candidate was asked, beside its index: a map
    /// removed from under the index leaves another (a duplicate) in its place, and the
    /// candidate must not answer there. The instance survives renaming; `None` on a pop-up that
    /// never was a hidden candidate.
    pub(crate) map_instance: Option<u64>,
    /// Whether this pop-up's Identify owns the selection, as an Explore click's does; a popup
    /// command's does not, so showing it never touches the selection — not even when a hidden
    /// candidate of a command's blank click is promoted.
    pub(crate) select_owned: bool,
    /// Weak identity stamps for vector layers shown in this popup when it opened, so reloads or
    /// edits refresh or close stale attributes without holding a strong `Arc` copy of the table (#2643).
    layer_stamps: Option<Vec<LayerStamp>>,
    /// The WMS layers being asked what is at the point, whose features join the list.
    pub asks: Vec<Ask>,
    /// When it opened: it waits for the WMS layers' answers up to [`ASK_WAIT`] from then.
    since: web_time::Instant,
    pixel_read: Option<crate::Slot<Result<rustgis_engine::cmd::reads::Read, String>>>,
    pixel_control: std::sync::Arc<rustgis_engine::analysis::control::Control>,
    /// The area it was last drawn in: another result is another area.
    area: Option<egui::Id>,
}

/// Non-owning identity of a layer shown in an open Identify popup: `rows` is a `Weak` handle so
/// edits can mutate in place without forcing `Arc::make_mut` to copy the whole table (#2643).
struct LayerStamp {
    id: u32,
    instance: u64,
    replacement: u64,
    rows: std::sync::Weak<rustgis_engine::data::Table>,
}

/// How long a pop-up waits for the WMS layers asked before it shows what was found: then their
/// answers join it as they come.
const ASK_WAIT: std::time::Duration = std::time::Duration::from_secs(4);

/// A WMS layer asked what is at a popup's point (GetFeatureInfo), its answer on the way: the
/// request's, or first its service's capabilities (a layer from a project doesn't know its request).
pub struct Ask {
    layer: String,
    /// The other layers waiting for the same capabilities: fetched and read once for all.
    also: Vec<String>,
    capabilities: bool,
    /// The GetFeatureInfo request asked, whose answer format tells what to ask next after the
    /// service's error; or the capabilities asked for, which only layers of that service take.
    request: Option<String>,
    /// The answer, with the reach it was read at.
    slot: crate::Slot<Result<(Vec<u8>, Reach), String>>,
}

/// Asks for a request identify listed, within the layer's reach (`"public"`: a document read from
/// the internet listed the layer, or its capabilities were read from there).
fn ask_within(a: &Value, url: &str) -> crate::Slot<Result<(Vec<u8>, Reach), String>> {
    let ceiling = if a["public"] == true { Reach::Public } else { Reach::Local };
    crate::fetch_within(url, rustgis_engine::data::ogc::MAX_INFO_BYTES, None, ceiling)
}

impl Popup {
    /// A popup for what identify found at `at`, asking the WMS layers it lists.
    pub fn new(info: Value, at: Coord, map: usize, opened: u64) -> Popup {
        let mut asks: Vec<Ask> = Vec::new();
        // The capabilities each fetch is for: layers of one service share it, asked within the
        // narrowest reach of those layers (any listed by a document read from the internet holds
        // the fetch there).
        let mut fetched: Vec<(String, usize)> = Vec::new();
        let held: std::collections::HashSet<&str> = info["featureInfo"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|a| a["public"] == true)
            .filter_map(|a| a["capabilities"].as_str())
            .collect();
        for a in info["featureInfo"].as_array().into_iter().flatten() {
            let Some(layer) = a["tileLayer"].as_str().map(str::to_string) else { continue };
            let (url, capabilities) = match (a["url"].as_str(), a["capabilities"].as_str()) {
                (Some(u), _) => (u, false),
                (None, Some(c)) => (c, true),
                _ => continue,
            };
            if capabilities && let Some(&(_, i)) = fetched.iter().find(|(c, _)| c == url) {
                if let Some(ask) = asks.get_mut(i) {
                    ask.also.push(layer);
                }
                continue;
            }
            if capabilities {
                fetched.push((url.to_string(), asks.len()));
            }
            let slot = if capabilities && held.contains(url) { ask_within(&json!({"public": true}), url) } else { ask_within(a, url) };
            let request = Some(url.to_string());
            asks.push(Ask { layer, also: Vec::new(), capabilities, request, slot });
        }
        Popup {
            info,
            at,
            index: 0,
            map,
            opened,
            pin_pos: None,
            map_instance: None,
            select_owned: true,
            layer_stamps: None,
            asks,
            since: web_time::Instant::now(),
            pixel_read: None,
            pixel_control: rustgis_engine::analysis::control::Control::stoppable(),
            area: None,
        }
    }

    /// Captures weak identity stamps for the vector layers listed in this popup from `map`, so a
    /// subsequent reload or edit is detected even if it lands before the first visible frame (#2643).
    pub(crate) fn capture_layers(&mut self, map: &rustgis_engine::map::Map) {
        let results = self.info["results"].as_array().cloned().unwrap_or_else(|| vec![self.info.clone()]);
        let mut stamps = Vec::new();
        for r in &results {
            if let Some(id) = r.get("layerId").and_then(Value::as_u64).and_then(|v| u32::try_from(v).ok())
                && !stamps.iter().any(|s: &LayerStamp| s.id == id)
                && let Some(layer) = map.layer(id)
            {
                stamps.push(LayerStamp {
                    id,
                    instance: layer.instance_id(),
                    replacement: layer.replacement_revision(),
                    rows: layer.dataset.features.allocation_key(),
                });
            }
        }
        self.layer_stamps = Some(stamps);
    }

    /// Whether it waits for the WMS layers asked, to show their answers and what was found
    /// together, in drawing order: a layer drawn over the feature found may answer, and take its
    /// place.
    fn asking(&self) -> bool {
        !self.asks.is_empty() && self.since.elapsed() < ASK_WAIT
    }
}

impl Drop for Popup {
    fn drop(&mut self) {
        self.pixel_control.cancel();
    }
}

pub(crate) fn start_pixel_read(app: &mut RustGisApp, ahead: rustgis_engine::cmd::reads::ReadAhead) {
    let Some(popup) = &mut app.map.popup else {
        return;
    };
    if !results_of(&popup.info).iter().any(|v| v["pixelState"] == "pending" && v["overviewPending"] != true) {
        return;
    }
    let slot = crate::Slot::default();
    let out = slot.clone();
    #[cfg(not(target_arch = "wasm32"))]
    {
        let control = popup.pixel_control.clone();
        let diagnostics = app.session.diagnostics.capture();
        crate::work_off_frame("identify-pixels", &slot, move || {
            let _diagnostics = diagnostics.enter();
            *out.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(ahead.run(&control));
        });
    }
    #[cfg(target_arch = "wasm32")]
    ahead.run_async(Box::new(move |answer| {
        *out.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(answer);
    }));
    popup.pixel_read = Some(slot);
}

/// Installs what an Identify at `c` found, as an Explore click and the `ui.identify` command
/// both do: a real feature replaces the pop-up, a WMS-only answer (`featureInfo` without
/// results — asks on their way, not a result) either waits in the background while a pinned
/// pop-up with a result shows, or replaces a waiting pop-up and opens as before, and a blank
/// place closes an unpinned pop-up while a pinned one stays. A newer Identify also invalidates
/// an older blank click's hidden candidate. `select` says whether this Identify owns the
/// selection, as a click does: it selects the feature it found and clears the selection when
/// it found none — the popup commands pass `false` and leave the selection as it is, as they
/// always have.
pub(crate) fn install_identify(app: &mut RustGisApp, info: Value, c: Coord, ahead: rustgis_engine::cmd::reads::ReadAhead, select: bool) {
    let found = (!info.is_null()).then_some(&info);
    // A real feature, or only a WMS ask still on its way: an answer that is neither is a blank
    // place.
    let has_feature = found.is_some_and(has_results);
    let wms_only = !has_feature && found.is_some_and(|v| v["featureInfo"].as_array().is_some_and(|a| !a.is_empty()));
    // A new Identify invalidates whatever an earlier blank one was still waiting for.
    app.map.clear_pending_identify();
    let mut installed = false;
    if let Some(v) = found.filter(|_| has_feature) {
        if select {
            select_first_found(app, v);
        }
        let mut popup = Popup::new(v.clone(), c, app.session.project.active_map, app.session.opened);
        popup.select_owned = select;
        popup.capture_layers(app.session.map());
        app.map.popup = Some(popup);
        installed = true;
    } else if let Some(v) = found.filter(|_| wms_only) {
        // Behind a pinned pop-up **with a result**, the ask waits in the background as a hidden
        // candidate that takes over only if it finds a feature ([`follow_asks`]); the candidate
        // is bound to the map it was asked of by its live instance, so a map removed from under
        // the index never answers there. A waiting pop-up (no result yet) is replaced by the
        // newest ask instead — a stale one must not take the newer request's answer in.
        let behind_a_result = app.map.popup_pinned && app.map.popup.as_ref().is_some_and(|p| has_results(&p.info));
        if behind_a_result {
            let mut probe = Popup::new(v.clone(), c, app.session.project.active_map, app.session.opened);
            probe.map_instance = Some(app.session.map().instance_id());
            probe.select_owned = select;
            app.map.pending_identify = Some(probe);
        } else {
            // A click owns the selection: finding no local row of its own clears it. The popup
            // commands leave it as it is while the waiting pop-up opens.
            if select {
                select_first_found(app, v);
            }
            let mut popup = Popup::new(v.clone(), c, app.session.project.active_map, app.session.opened);
            popup.select_owned = select;
            popup.capture_layers(app.session.map());
            app.map.popup = Some(popup);
            installed = true;
        }
    } else if !app.map.popup_pinned || app.map.popup.is_none() {
        // An empty place closes the pop-up; while pinned it stays open with what it shows
        // selected.
        if select {
            clear_selection_quietly(app);
        }
        app.map.popup = None;
    }
    // Only a call that installed the pop-up this read belongs to may start it: a blank click
    // beside a pinned pop-up must not take over its pixel read.
    if installed {
        start_pixel_read(app, ahead);
    }
}

/// Ends the pending pixel reads in `info` as `state`, `failed` (with `error`) or `cancelled`.
fn fail_pixels(info: &mut Value, error: &str, state: &str) {
    if info["pixelState"] == "pending" && info["overviewPending"] != true {
        info["pixelState"] = json!(state);
        info["pixelError"] = json!(error);
    }
    if let Some(results) = info.get_mut("results").and_then(Value::as_array_mut) {
        for value in results {
            fail_pixels(value, error, state);
        }
    }
}

pub(crate) fn follow_pixels(app: &mut RustGisApp, ctx: &egui::Context) {
    let Some(popup) = &mut app.map.popup else {
        return;
    };
    let Some(slot) = &popup.pixel_read else {
        return;
    };
    let answer = slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
    let Some(answer) = answer else {
        ctx.request_repaint_after(web_time::Duration::from_millis(100));
        return;
    };
    popup.pixel_read = None;
    if popup.opened != app.session.opened || popup.map != app.session.project.active_map {
        app.map.popup = None;
        return;
    }
    let answer = answer.and_then(|read| rustgis_engine::cmd::reads::read_land(&mut app.session, read));
    match answer {
        Ok(info) => {
            // WMS answers may have arrived while the pixels were read. Replace only the
            // placeholders, preserving those answers and their ordering.
            let values = info.get("results").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_else(|| std::slice::from_ref(&info));
            let replace = |value: &mut Value| {
                if value["pixelState"] == "pending"
                    && let Some(answer) = values.iter().find(|v| v["layerId"] == value["layerId"])
                {
                    let results = value.as_object_mut().and_then(|o| o.remove("results"));
                    let asks = value.as_object_mut().and_then(|o| o.remove("featureInfo"));
                    *value = answer.clone();
                    if let Some(results) = results {
                        value["results"] = results;
                    }
                    if let Some(asks) = asks {
                        value["featureInfo"] = asks;
                    }
                }
            };
            replace(&mut popup.info);
            if let Some(results) = popup.info.get_mut("results").and_then(Value::as_array_mut) {
                for value in results {
                    replace(value);
                }
            }
        }
        // The popup's Cancel ends the read with an error: it says it was cancelled, not failed.
        Err(error) => {
            let state = if popup.pixel_control.is_cancelled() { "cancelled" } else { "failed" };
            fail_pixels(&mut popup.info, &error, state);
        }
    }
}

/// Whether a popup's value is a feature or pixel found, not only WMS layers still being asked.
fn is_found(v: &Value) -> bool {
    v.get("layer").is_some() || v.get("attributes").is_some()
}

/// A popup's results: its list, or the one feature or pixel found; none while it only waits for
/// WMS layers' answers.
fn results_of(info: &Value) -> Vec<Value> {
    match info["results"].as_array() {
        Some(r) => r.clone(),
        None if is_found(info) => vec![info.clone()],
        None => Vec::new(),
    }
}

/// Whether `info` holds any result at all: its list, or the one feature or pixel — false while
/// it only waits for WMS layers' answers.
fn has_results(info: &Value) -> bool {
    info["results"].as_array().is_some_and(|r| !r.is_empty()) || is_found(info)
}

/// Where the result at `index` of `before` is in `after`, the pop-up's results once some were
/// added or left out: the same one of identical results (a service may answer a feature twice,
/// and both lists keep their order), or the first when it's gone.
fn index_after(before: &[Value], index: usize, after: &[Value]) -> usize {
    let Some(shown) = before.get(index) else { return 0 };
    let nth = before.iter().take(index).filter(|v| *v == shown).count();
    after.iter().enumerate().filter(|(_, v)| *v == shown).nth(nth).map_or(0, |(i, _)| i)
}

/// A popup's results with the WMS layers' answers `found` added, in the map's drawing order, top
/// first, as identify ranks what it finds itself: a WMS layer drawn over the feature found comes
/// before it, and with topmost, the map's pop-up mode by default, takes its place once it answers
/// with features. `None` with nothing to show.
fn with_answers(map: &rustgis_engine::map::Map, info: &Value, found: Vec<Value>) -> Option<Value> {
    use rustgis_engine::map::Drawn;
    let mut all = results_of(info);
    all.extend(found);
    // A tile layer's results show while it draws: one hidden since must not keep a later answer
    // out. Of two layers of one name, the answers are placed by the one drawn (though
    // identify.featureInfo tells its answer to the first of them, drawn or not).
    let drawn = |name: &str| map.tiles.iter().position(|t| t.name == name && t.draws());
    all.retain(|v| v["tileLayer"].as_str().is_none_or(|name| drawn(name).is_some()));
    // As identify ranks them: the drawing order, a higher depth priority on top (#2488).
    let stack = map.draw_order();
    // A tile layer's feature by its layer's name (two of one name drawn take the higher one's
    // place, as their answers are told apart by name too), a map layer's (or raster's pixel) by
    // its id; anything else after them all.
    let place = |v: &Value| {
        let drawn = match v["tileLayer"].as_str() {
            Some(name) => drawn(name).map(Drawn::Tile),
            None => v["layerId"].as_u64().and_then(|id| u32::try_from(id).ok()).and_then(|id| map.layer_index(id)).map(Drawn::Layer),
        };
        drawn.and_then(|d| stack.iter().position(|o| *o == d)).unwrap_or(usize::MAX)
    };
    // Stable: each layer's results keep the order identify or the service gave them.
    all.sort_by_cached_key(place);
    if map.popup_mode == rustgis_engine::map::PopupMode::Topmost {
        let top = all.first().map(place);
        all.retain(|v| Some(place(v)) == top);
    }
    let mut first = all.first().cloned()?;
    if let Value::Object(o) = &mut first {
        o.remove("featureInfo");
        o.insert("results".into(), Value::Array(all));
    }
    Some(first)
}

/// A notice shown as a toast.
pub struct Toast {
    /// What it says: for an error with a leading code, the cause in plain words
    /// ([`crate::diagnosticlog::plain_cause`]); otherwise the whole notice.
    pub text: String,
    /// The command that said it, by name, over the text of an error.
    pub title: Option<String>,
    /// The error's code, if it leads the notice.
    pub code: Option<rustgis_engine::data::error::ErrorCode>,
    /// The whole notice, when `text` is its short form.
    pub details: Option<String>,
    /// Open details (the phone's) survive a pause in UI frames.
    pub details_open: bool,
    /// Its entry in Messages › History, which **Show in Messages** opens.
    pub record: Option<u64>,
    /// What is known of the failure it says, when it is a command's own error: what it left, and
    /// what its fix, if it has one, is bound to.
    pub failed: Option<rustgis_engine::data::cmd_error::Failed>,
    /// The layer, by its incarnation, and field whose date-times it says were taken as UTC, which a
    /// time zone set on the field settles.
    pub unzoned: Option<(u64, String)>,
    pub error: bool,
    /// When it came, or was last hovered (it stays while the pointer is on it).
    pub at: f64,
    /// Its number, for a steady id.
    pub id: u64,
}

impl Toast {
    /// Whether it still shows at `now`: errors, and a notice with something to do, stay longer.
    pub(crate) fn live(&self, now: f64) -> bool {
        self.details_open || now - self.at < if self.error || self.unzoned.is_some() { 6.0 } else { 3.0 }
    }
}

/// A selection outline belongs to one unchanged view, not just to a tool code.
struct SelectionGesture {
    tool: Tool,
    map: usize,
    camera: Camera,
    projection: Projection,
    rect: Rect,
}

/// The frame key that triggered the last tile-label lock check for a map: the main view's
/// [`Key`] or the side-by-side view's cache key (as raw bits).
#[derive(Clone, Copy, PartialEq, Eq)]
enum LockTilesFrame {
    Main(Option<Key>),
    Split([u64; 13]),
}

/// Per-map state for `DroppedLockedTileLabel` notices (#4607, #5115).
#[derive(Default)]
struct LockTilesState {
    /// Runtime ids (`TileLayer::instance_id`) of tile layers already named under the current lock.
    said: std::collections::HashSet<u64>,
    /// The revision and frame shown when this map was last checked while holding a lock.
    seen: Option<(u64, LockTilesFrame)>,
}

pub struct MapView {
    /// The project whose frames and reported tile errors are kept here.
    project: Option<u64>,
    theme_paper: Option<rustgis_engine::map::Rgba>,
    texture: Option<egui::TextureHandle>,
    key: Option<Key>,
    /// A preview is attempted once for each frame key, including when drawing fails.
    preview_attempt: Option<Key>,
    /// The frame on screen kept through a change to the map's contents, and since when (s).
    kept: Option<(Key, f64)>,
    tex_camera: Camera,
    /// The size (points) of the view the texture was drawn for: larger than the map while it
    /// moves, so zooming out and panning have more of it to show.
    tex_size: (f64, f64),
    /// Where the texture sits on screen this frame.
    tex_rect: Rect,
    /// Where the map view was drawn on screen (points), and on which frame: what a screen
    /// snapshot for the MCP relay crops to.
    pub view_rect: Option<(Rect, u64)>,
    /// The map's controls, scale bar, sketches and pop-up are left out (a screen snapshot for the
    /// MCP relay that asked for the map alone).
    pub hide_overlays: bool,
    /// How long a frame of the view at full resolution takes to draw (ms), as the last one
    /// measured it: frames drawn mid-motion are spaced out by it, and drawn coarser only when
    /// full resolution would be too slow (see `motion_resolution`).
    motion_cost: f64,
    labels: Vec<PlacedLabel>,
    /// On the globe, where each label stands on the Earth, so it follows the globe as it turns
    /// and zooms until the next frame places them again.
    label_lonlat: Vec<Option<Coord>>,
    /// Where on a tilted map's ground each label is (the camera's coordinates), so it stays there
    /// while the map moves.
    label_map: Vec<Option<Coord>>,
    /// Where each label's callout starts (its feature), as `label_lonlat` and `label_map` keep the
    /// labels: its line stays on its feature while the map moves.
    callout_lonlat: Vec<Option<Coord>>,
    callout_map: Vec<Option<Coord>>,
    /// The camera the labels were placed for.
    label_camera: Camera,
    /// The map revision whose GPU scene had only live tile layers (#635): tiles arriving draw
    /// no new scene of it.
    live_rev: Option<u64>,
    last_interaction: f64,
    /// The view's size (physical pixels) on the last frame, and when it last changed: while a
    /// side pane is dragged the last frame is shown as it is, drawn again once the size holds.
    view_px: [usize; 2],
    resized_at: f64,
    drag: Option<(Pos2, DragKind)>,
    /// The label being moved with the Move Label tool.
    moving_label: Option<MovingLabel>,
    /// The label last slid along its line, which the arrow keys then move: the project and the map
    /// it was in, and its layer, feature and class.
    slid_label: Option<((u64, u64), u32, u64, String)>,
    /// Its text's size as last drawn (points), for an arrow pressed while the map is being drawn again.
    slid_size: f32,
    /// Whether it was in view as last drawn, likewise.
    slid_shown: bool,
    sketch: Vec<Coord>,
    sketch_class: Option<crate::annotation_classes::SketchClass>,
    selection_gesture: Option<SelectionGesture>,
    radius_preview: Option<(Coord, f64, Vec<Option<Pos2>>)>,
    radius_text: String,
    /// The selection mode and input time of the last click that selected with a typed radius: the
    /// second click of a double-click right after it selects again only with another mode (Shift
    /// then Ctrl, say).
    radius_click: Option<(&'static str, f64)>,
    radius_imperial: bool,
    /// A finished measurement stays on screen until the next click.
    sketch_done: bool,
    /// The next click splits the selected lines there (Editing pane › Split).
    pub split_mode: bool,
    /// The vertex chosen with the Edit Vertices tool (layer, row, vertex): Delete removes it.
    pub vertex: Option<(u32, usize, rustgis_engine::data::VertexId)>,
    /// Source replacement identity captured when the vertex was chosen.
    pub(crate) vertex_owner: Option<crate::vertexedit::VertexOwner>,
    /// The vertex being dragged with the Edit Vertices tool.
    pub vertex_drag: Option<crate::vertexedit::VertexDrag>,
    /// Non-owning source identity for the held vertex gesture; never persisted with the project.
    pub(crate) vertex_drag_owner: Option<crate::vertexedit::DragOwner>,
    /// The selected features Edit Vertices last said it can't give handles to (their place can't
    /// be given in longitude/latitude), by map index, live layer ([`rustgis_engine::map::Layer::instance_id`])
    /// and row, so it says so once per selection.
    pub(crate) vertex_unplaced_said: Vec<(usize, u64, usize)>,
    /// Whether there were more than those, the notice saying "at least" so many.
    pub(crate) vertex_unplaced_more: bool,
    /// How many of each layer's selected rows that scan went through, by live layer.
    pub(crate) vertex_unplaced_visited: Vec<(u64, usize)>,
    /// What those features were last looked for under, so they aren't looked for each frame.
    pub(crate) vertex_unplaced_seen: Option<u64>,
    /// Session-only opt-in for coincident polygon moves; never saved with a project or preference.
    pub move_shared_vertices: bool,
    /// A sketch vertex clicked on an edge follows that edge from the previous vertex (Trace);
    /// session only.
    pub trace_edges: bool,
    /// A notice said the sketch reached the drawn-line limit (a trace refused, or a full sketch):
    /// once per sketch.
    sketch_full_said: bool,
    /// The magnifying lens follows the pointer.
    pub magnifier: bool,
    pub popup: Option<Popup>,
    /// Whether the Identify popup is pinned: it stays open (at a fixed screen position) while the
    /// map moves or an empty place is clicked, until the Pin button is pressed again. Kept for the
    /// session, like the popup's size.
    pub popup_pinned: bool,
    /// The WMS-only Identify a blank click started while a pinned pop-up was showing: asked but
    /// not answered yet, it is advanced in the background ([`follow_asks`]) and never drawn; it
    /// takes over as the pop-up only if its answers find a feature.
    pending_identify: Option<Popup>,
    /// The session revision the popup was last checked against the map at ([`follow_popup`]).
    popup_rev: u64,
    /// A map or layout waiting for the user to confirm its deletion.
    pub deleting: Option<Deletion>,
    pub pointer_lonlat: Option<Coord>,
    /// The last pointer position seen over a map, kept for the status bar readout after the
    /// pointer leaves the map; with the map's instance and the session's `opened` it belongs to.
    kept_lonlat: Option<(Coord, u64, u64)>,
    /// Where the map's context menu was opened: the pointer leaves the map for the menu.
    pub menu_lonlat: Option<Coord>,
    /// The text graphic the context menu was opened on (layer id, row), for Edit Text.
    pub menu_text: Option<(u32, usize)>,
    /// How the pointer's coordinates read (status bar, right-click menu); a preference.
    pub coord_format: crate::CoordReadout,
    pub render_ms: u64,
    /// The session's notice mark when toasts were last made ([`rustgis_engine::Session::notice_mark`]).
    pub notices_seen: u64,
    pub toasts: Vec<Toast>,
    /// Toasts made so far, numbering each for a steady id.
    pub toasts_made: u64,
    camera_moved: bool,
    /// The last snap: its inputs (pointer, camera, undo depth) and where it snapped, if anywhere,
    /// so snapping runs only when one of them changes rather than every frame.
    snap: Option<([f64; 5], Option<Coord>)>,
    /// The side-by-side map's last render (texture and labels) and what it was drawn for, so it
    /// redraws only when that map, the project or the view changes.
    split: Option<([f64; 13], egui::TextureHandle, Vec<PlacedLabel>)>,
    /// The picture an identified feature carries (a photo's thumbnail, a `data:image/…` value):
    /// a hash of the value, and its texture (or why it couldn't be read).
    picture: Option<(u64, Result<egui::TextureHandle, String>)>,
    /// Pictures fetched from web addresses in features' values, by address, for the session.
    pictures: crate::popupmedia::Pictures,
    /// The tile layers' credits, from the last render.
    attribution: Vec<String>,
    /// Tile layer errors (by kind, see [`say_tile_error`]), why layers were drawn without their
    /// cast shadows (in the map or the Layout view), and what frames approximated, already
    /// reported.
    pub(crate) tile_errors: std::collections::HashSet<String>,
    /// When the map last rendered (seconds).
    last_render: f64,
    /// The map drawn flat and laid over the globe while it moves.
    drape: crate::globe_drape::GlobeDrape,
    /// The moving tilted map's drape.
    tilt_drape: crate::tilt_drape::TiltDrape,
    /// Exact globe, tilted and tiled flat frames, composed off the UI thread.
    tilt_settle: crate::tilt_settle::TiltSettle<Key>,
    /// The frame a flat map draws while it moves (a gap to fill, a stretched frame to sharpen, a
    /// GPU scene the view has outgrown), off the UI thread too (#1750): see `main_view`.
    motion_frame: crate::tilt_settle::TiltSettle<Key>,
    /// The frame `motion_frame` is drawing is no longer wanted (the map came to rest, or changed):
    /// it is dropped when it lands, even if it finished before it saw the stop.
    motion_dropped: bool,
    /// Per-map tile-label lock notice state (#4607, #5115), keyed by `Map::instance_id()` and
    /// pruned to live maps ([`say_locked_tile_labels_for`]).
    lock_tiles: std::collections::HashMap<u64, LockTilesState>,
    /// Maps that were locked as their project opened (`Map::instance_id`), and since when (s) each
    /// has held the lock back for the rows of its labelled layers ([`lock_waits_for_rows`]).
    lock_waits: std::collections::HashMap<u64, Option<f64>>,
    /// A frame was shown that may not take the lock (drawn while the map moves, or before its rows
    /// are in): the first frame that may is drawn though nothing else changed.
    lock_owed: bool,
    split_lock_owed: bool,
    /// The main map is moving or playing an animation: kept apart from its row wait so a linked
    /// split map defers only for motion that can move it.
    lock_moving: bool,
    /// Frames drawn now may not take a lock: the map moves or waits for rows.
    lock_deferred: bool,
    /// Where the frame on screen placed its labels while Lock was off, and what it was a frame of:
    /// Lock pressed on that view keeps them ([`lock_pressed_view`]).
    lock_candidate: Option<(Key, rustgis_engine::map::LabelDisplay, rustgis_engine::render::LockCandidate)>,
    /// Where `labels.lock` last turned Lock on ([`lock_pressed_view`]).
    lock_pressed: Option<LockPressed>,
    /// The change (revision, camera and size) whose frame waits for streamed reads still on their
    /// way, and since when ([`STREAM_WAIT_S`]).
    stream_wait: Option<(StreamWait, f64)>,
    /// The last frame waited so: there is a frame still to come ([`MapView::drawing`]).
    stream_waiting: bool,
    /// A change to what is drawn waits for the moving map to rest: its frame is still to come
    /// ([`MapView::drawing`]).
    change_waiting: bool,
    /// Draws a flat map's frames on the UI thread, as the browser does (diagnostics and tests).
    pub inline_frames: bool,
    /// The frame shown has tile pictures still to draw: drawn again.
    filling: bool,
    /// The last frame painted showed the tilted map's drape.
    drape_painted: bool,
    /// When the settled frame of a tilted map over terrain replaced its drape: it fades in over
    /// the drape (see [`settle_fade`]).
    tilt_fade: Option<f64>,
    /// Shooting stars around the globe.
    comets: crate::comets::Comets,
    /// GPU map backend: pipelines (built lazily from the render state), the uploaded scene,
    /// and egui's wgpu render state handed over by the host app.
    pub(crate) gpu_renderer: Option<std::sync::Arc<crate::mapgpu::GpuMapRenderer>>,
    pub(crate) gpu_frame: Option<std::sync::Arc<crate::mapgpu::SceneBuffers>>,
    /// The map revision and zoom level a turned or tilted GPU scene was declined at (it couldn't
    /// be drawn on the GPU: labels with icons, or over the device's limits): until either
    /// changes such views stay on the CPU, with the tilted map's drape and its settled frame
    /// drawn off the UI thread.
    pub(crate) gpu_turn_declined: Option<(u64, i32)>,
    /// The GPU scene's offscreen MSAA target, shared with the paint callback across frames.
    pub(crate) gpu_target: std::sync::Arc<std::sync::Mutex<Option<crate::mapgpu::SceneTarget>>>,
    /// The last side-by-side map's GPU scene (its key, buffers and labels), when the second
    /// map rendered on the GPU.
    pub(crate) split_gpu: Option<([f64; 13], std::sync::Arc<crate::mapgpu::SceneBuffers>, Vec<PlacedLabel>)>,
    /// The split map's offscreen MSAA target (its own slot — main and split differ in size).
    pub(crate) gpu_target_split: std::sync::Arc<std::sync::Mutex<Option<crate::mapgpu::SceneTarget>>>,
    pub(crate) render_state: Option<egui_wgpu::RenderState>,
    /// The GPU map backend, for now gated on the RUSTGIS_GPU environment variable.
    pub gpu_enabled: bool,
    /// Whether the user turned the GPU off (`ui.map.gpu`, or its saved preference) or the card ran
    /// out of memory. Only then is the tilted map's kept mesh placed on the CPU where egui draws
    /// with wgpu: the CPU map backend, the default, places it on the GPU too
    /// ([`MapView::places_tilt_on_gpu`]).
    pub(crate) gpu_turned_off: bool,
    /// What the device's error handler found since the map last looked ([`handle_gpu_errors`]).
    pub(crate) gpu_errors: std::sync::Arc<GpuErrors>,
    /// Set by an upload of the tilted map's kept mesh that found the card out of memory (its own
    /// error scope catches it, not the device's handler). Held here and given to each placer, so
    /// it outlives the placer and the drape (another project, a system short of memory); taken by
    /// [`leave_gpu_if_out_of_memory`], and replaced when the GPU is turned on.
    pub(crate) placing_ran_out: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Whether a graphics card error other than running out of memory was said this session.
    gpu_error_said: bool,
    /// What a moving tilted map left out as more than egui's buffers take, said once a session
    /// for each kind.
    tilt_left_out_said: crate::tilt_drape::LeftOut,
    /// Whether that handler is on the device yet.
    gpu_handler_on: bool,
    /// Rolling map-frame timestamps (for the status-bar FPS readout).
    frame_times: std::collections::VecDeque<f64>,
}

impl Default for MapView {
    /// Starts with no chosen node, preview or retained gesture owner, alongside empty map caches.
    fn default() -> Self {
        MapView {
            theme_paper: None,
            texture: None,
            key: None,
            preview_attempt: None,
            kept: None,
            tex_camera: Camera::world(),
            tex_size: (0.0, 0.0),
            tex_rect: Rect::NOTHING,
            view_rect: None,
            hide_overlays: false,
            motion_cost: 0.0,
            labels: Vec::new(),
            label_lonlat: Vec::new(),
            callout_lonlat: Vec::new(),
            callout_map: Vec::new(),
            label_camera: Camera::world(),
            live_rev: None,
            last_interaction: -10.0,
            view_px: [0, 0],
            resized_at: -10.0,
            drag: None,
            moving_label: None,
            slid_label: None,
            slid_size: 0.0,
            slid_shown: false,
            sketch: Vec::new(),
            sketch_class: None,
            selection_gesture: None,
            radius_preview: None,
            radius_text: String::new(),
            radius_click: None,
            radius_imperial: false,
            sketch_done: false,
            split_mode: false,
            vertex: None,
            vertex_owner: None,
            vertex_drag: None,
            vertex_drag_owner: None,
            vertex_unplaced_said: Vec::new(),
            vertex_unplaced_more: false,
            vertex_unplaced_visited: Vec::new(),
            vertex_unplaced_seen: None,
            move_shared_vertices: false,
            trace_edges: false,
            sketch_full_said: false,
            magnifier: false,
            popup: None,
            popup_pinned: false,
            pending_identify: None,
            popup_rev: 0,
            deleting: None,
            pointer_lonlat: None,
            kept_lonlat: None,
            menu_lonlat: None,
            menu_text: None,
            coord_format: crate::CoordReadout::default(),
            render_ms: 0,
            notices_seen: 0,
            toasts: Vec::new(),
            toasts_made: 0,
            camera_moved: false,
            snap: None,
            split: None,
            picture: None,
            pictures: Default::default(),
            attribution: Vec::new(),
            tile_errors: std::collections::HashSet::new(),
            project: None,
            last_render: -10.0,
            drape: Default::default(),
            tilt_drape: Default::default(),
            tilt_settle: Default::default(),
            motion_frame: Default::default(),
            motion_dropped: false,
            lock_tiles: std::collections::HashMap::new(),
            lock_waits: Default::default(),
            lock_owed: false,
            split_lock_owed: false,
            lock_moving: false,
            lock_deferred: false,
            lock_candidate: None,
            lock_pressed: None,
            stream_wait: None,
            stream_waiting: false,
            change_waiting: false,
            inline_frames: false,
            filling: false,
            drape_painted: false,
            tilt_fade: None,
            label_map: Vec::new(),
            comets: Default::default(),
            gpu_renderer: None,
            gpu_frame: None,
            gpu_target: std::sync::Arc::new(std::sync::Mutex::new(None)),
            split_gpu: None,
            gpu_turn_declined: None,
            gpu_target_split: std::sync::Arc::new(std::sync::Mutex::new(None)),
            render_state: None,
            gpu_enabled: std::env::var_os("RUSTGIS_GPU").is_some(),
            gpu_turned_off: false,
            gpu_errors: std::sync::Arc::new(GpuErrors::default()),
            placing_ran_out: std::sync::Arc::default(),
            gpu_error_said: false,
            tilt_left_out_said: Default::default(),
            gpu_handler_on: false,
            frame_times: std::collections::VecDeque::new(),
        }
    }
}

impl MapView {
    /// Closes the Identify popup from a map-view gesture (pan, wheel/double-click zoom, an empty
    /// click, a navigation button). A pinned popup stays open; only the user's ×, another map or
    /// project, or stale data closes it.
    pub(crate) fn dismiss_popup(&mut self) {
        if !self.popup_pinned {
            self.popup = None;
        }
    }

    /// Lets go of a blank click's hidden WMS candidate, as a newer Identify does.
    pub(crate) fn clear_pending_identify(&mut self) {
        self.pending_identify = None;
    }

    pub(crate) fn cancel_rotated_box_drag(&mut self) {
        if matches!(self.drag, Some((_, DragKind::BoxEdit))) {
            self.drag = None;
        }
    }
    pub(crate) fn cancel_circle_drag(&mut self) {
        if matches!(self.drag, Some((_, DragKind::CircleEdit))) {
            self.drag = None;
        }
    }

    /// Lets go of the wait a map opened with Lock on had for its rows.
    pub(crate) fn forget_lock_wait(&mut self, map: u64) {
        self.lock_waits.remove(&map);
    }

    /// Records where `labels.lock` turned Lock on, so [`lock_pressed_view`] keeps that view's
    /// labels even if navigation moves the camera before the next paint.
    pub(crate) fn note_lock_pressed(&mut self, map: u64, rev: u64, camera: Camera) {
        self.lock_pressed = Some(LockPressed { map, rev, camera });
    }

    /// Drops any recorded `labels.lock` press.
    pub(crate) fn clear_lock_pressed(&mut self) {
        self.lock_pressed = None;
    }

    /// Retire old drawings before any of them can report errors for a replacement project.
    fn follow_project(&mut self, opened: u64) {
        if self.project.is_some_and(|p| p != opened) {
            self.invalidate();
            self.texture = None;
            self.split = None;
            self.split_gpu = None;
            self.live_rev = None;
            self.gpu_turn_declined = None;
            self.vertex_unplaced_said.clear();
            self.vertex_unplaced_more = false;
            self.vertex_unplaced_visited.clear();
            self.vertex_unplaced_seen = None;
            self.labels.clear();
            self.label_lonlat.clear();
            self.label_map.clear();
            self.callout_lonlat.clear();
            self.callout_map.clear();
            self.attribution.clear();
            self.tile_errors.clear();
            self.lock_tiles.clear();
            self.lock_waits.clear();
            self.lock_owed = false;
            self.split_lock_owed = false;
            self.lock_moving = false;
            self.lock_deferred = false;
            self.lock_candidate = None;
            self.lock_pressed = None;
            self.drape = Default::default();
            // With their relays: what the old project's frames approximated on workers isn't the
            // new one's. The drape's mesh builds still take turns with the old project's.
            self.tilt_drape = self.tilt_drape.for_another_project();
            self.tilt_settle.relay = Default::default();
            self.motion_frame.relay = Default::default();
            self.filling = false;
        }
        self.project = Some(opened);
    }

    /// The position the status bar shows: the last one over this map, kept while the pointer is
    /// elsewhere. A position from another map or project no longer applies, so it is dropped.
    pub fn kept_pointer_lonlat(&mut self, map_instance: u64, opened: u64) -> Option<Coord> {
        match self.kept_lonlat {
            Some((c, m, o)) if m == map_instance && o == opened => Some(c),
            _ => {
                self.kept_lonlat = None;
                None
            }
        }
    }

    /// Whether an exact frame is being composed off the UI thread, or the frame shown waits for
    /// streamed reads, tile pictures or full-resolution popup values still to arrive, or for the
    /// map to rest before a change is drawn.
    pub fn drawing(&self) -> bool {
        self.tilt_settle.busy()
            || self.motion_frame.busy()
            || self.stream_waiting
            || self.change_waiting
            || self.filling
            || self.popup.as_ref().is_some_and(|p| p.pixel_read.is_some())
    }

    /// egui's wgpu render state from the host (`frame.wgpu_render_state()`), for the GPU map
    /// backend. Cheap to call every frame: the state is Arc-backed and pipelines build lazily.
    pub fn set_render_state(&mut self, rs: Option<egui_wgpu::RenderState>) {
        self.render_state = rs;
    }

    /// Records one drawn map frame (the status bar's FPS readout reads the rolling window).
    fn record_frame(&mut self, now: f64) {
        self.frame_times.push_back(now);
        while self.frame_times.len() > 240 {
            self.frame_times.pop_front();
        }
        while self.frame_times.front().is_some_and(|t| *t < now - 2.0) {
            self.frame_times.pop_front();
        }
    }

    /// Frames drawn in the last second; `None` when the map is idle (egui repaints on demand,
    /// so no frames means nothing is moving — distinct from "0 fps" when moving).
    pub(crate) fn fps(&self, now: f64) -> Option<usize> {
        let live = self.frame_times.back().is_some_and(|t| *t > now - 0.5);
        live.then(|| self.frame_times.iter().filter(|t| **t > now - 1.0).count())
    }
    /// Drops what the map keeps only to draw sooner, for a system short of memory: the moving
    /// globe's and tilted map's drapes, and what [`MapView::drop_gpu`] does.
    pub(crate) fn release_memory(&mut self) {
        self.drape.clear();
        self.tilt_drape.clear();
        self.drop_gpu();
        // A frame drawn mid-motion, finished or stopped, would put back the drawing copies of
        // its map when taken: it is let go untaken.
        let relay = self.motion_frame.relay.clone();
        self.motion_frame = Default::default();
        self.motion_frame.relay = relay;
        self.motion_dropped = false;
    }

    /// Drops the GPU renderer's scenes, textures and buffers (the renderer itself too): a frame
    /// drawn on the GPU after this makes them again.
    pub(crate) fn drop_gpu(&mut self) {
        self.gpu_renderer = None;
        self.gpu_frame = None;
        // (No live GPU scene is left to keep the tile key for.)
        self.live_rev = None;
        self.split_gpu = None;
        // The tilted map's placed mesh and its buffers go too: the CPU places it from now on.
        #[cfg(not(target_arch = "wasm32"))]
        self.tilt_drape.set_gpu(None);
        for target in [&self.gpu_target, &self.gpu_target_split] {
            *target.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
        self.invalidate();
    }

    /// Whether the tilted map's kept mesh is placed on the GPU, given egui's wgpu render state:
    /// unless the user turned the GPU off or the card ran out of memory ([`MapView::gpu_turned_off`]),
    /// whichever backend draws the map. egui draws the window with wgpu either way; the card then
    /// holds the kept mesh (16 bytes a vertex, 4 an index), and the CPU's placement, which held
    /// each frame of a moving tilted map for about 200 ms on a city's buildings, is left out.
    #[cfg_attr(target_arch = "wasm32", expect(dead_code, reason = "the browser builds the mesh for each view, placing none"))]
    pub(crate) fn places_tilt_on_gpu(&self) -> bool {
        !self.gpu_turned_off
    }

    /// Lets the tilted map's drape place its kept mesh on the GPU, through egui's wgpu render
    /// state, or stops it, letting go of the placer and its buffers, as
    /// [`MapView::places_tilt_on_gpu`] says.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn hand_tilt_placer(&mut self) {
        let on = self.places_tilt_on_gpu();
        self.tilt_drape.set_gpu(self.render_state.as_ref().filter(|_| on).map(|rs| (rs, &self.placing_ran_out)));
    }

    /// Replaces the upload out-of-memory flag and lets go of any retained placer when GPU
    /// rendering is turned on: a late report from an earlier worker writes to the replaced flag
    /// and cannot undo the enable, and a mesh marked failed on the old placer is tried again.
    pub(crate) fn reset_tilt_placement(&mut self) {
        self.placing_ran_out = std::sync::Arc::default();
        #[cfg(not(target_arch = "wasm32"))]
        self.tilt_drape.set_gpu(None);
    }

    /// Forces a re-render on the next frame; also drops the GPU frame (the backend toggle
    /// relies on it).
    pub fn invalidate(&mut self) {
        self.key = None;
        self.preview_attempt = None;
        self.kept = None;
        self.stream_wait = None;
        self.stream_waiting = false;
        self.change_waiting = false;
        self.gpu_frame = None;
        // The frame being drawn is out of date: stopped, so it uploads no scene nobody will show.
        self.tilt_settle.cancel();
        self.tilt_settle = Default::default();
        // One still being drawn is stopped, and dropped when it lands.
        self.motion_frame.cancel();
        self.motion_dropped = self.motion_frame.busy();
    }
    /// The camera the last full render was drawn with (diagnostics and tests).
    pub fn full_frame_camera(&self) -> Camera {
        self.tex_camera
    }

    /// The camera the GPU scene on screen is drawn for now (diagnostics and tests).
    pub fn scene_camera(&self) -> Option<Camera> {
        self.gpu_frame.as_ref().map(|f| f.camera())
    }

    /// Whether the map shown is a GPU scene that moves with the camera (vector meshes and raster
    /// tiles) rather than a picture shifted and scaled until it is drawn again (diagnostics and
    /// tests).
    pub fn moves_on_gpu(&self) -> bool {
        self.gpu_frame.as_ref().is_some_and(|f| !f.has_images)
    }

    /// Whether the map shown places its tile layers for every frame (#635): its tiles are for the
    /// camera shown, whatever camera its scene was drawn for (diagnostics and tests).
    pub fn shows_live_tiles(&self) -> bool {
        self.gpu_frame.as_ref().is_some_and(|f| f.tiles_live)
    }

    /// How long the last map draw took, in milliseconds.
    pub fn render_ms(&self) -> u64 {
        self.render_ms
    }

    /// Drops unfinished map sketches, selection shapes, node previews and a shape or text being
    /// dragged without committing them.
    pub fn cancel_sketch(&mut self) {
        self.sketch.clear();
        self.sketch_class = None;
        self.sketch_done = false;
        self.sketch_full_said = false;
        if self.drag.is_some_and(|(_, kind)| matches!(kind, DragKind::SelectLasso | DragKind::SelectRadius)) {
            self.drag = None;
        }
        self.cancel_graphic_drags();
        self.selection_gesture = None;
        self.radius_preview = None;
        self.cancel_vertex_drag();
        self.cancel_label_drag();
    }

    /// Drops a box being dragged: letting go of it does nothing (a plugin's pick it was drawn
    /// for has ended).
    pub(crate) fn cancel_box_drag(&mut self) {
        if self.drag.is_some_and(|(_, kind)| kind == DragKind::Box) {
            self.drag = None;
        }
    }

    /// Drops a label being moved with the Move Label tool, leaving it where it was.
    pub(crate) fn cancel_label_drag(&mut self) {
        self.moving_label = None;
        if self.drag.is_some_and(|(_, kind)| matches!(kind, DragKind::Label { .. })) {
            self.drag = None;
        }
    }

    /// Adds a point to the unfinished sketch.
    #[cfg(test)]
    pub(crate) fn add_sketch_point_for_tests(&mut self, point: Coord) {
        self.sketch.push(point);
    }

    /// Marks the sketch finished, as a double-click ends a measurement.
    #[cfg(test)]
    pub(crate) fn finish_sketch_for_tests(&mut self) {
        self.sketch_done = true;
    }

    #[cfg(test)]
    pub(crate) fn label_dragging_for_tests(&self) -> bool {
        self.moving_label.is_some()
    }

    #[cfg(test)]
    pub(crate) fn label_position_for_tests(&self, text: &str) -> Option<Pos2> {
        let label = self.labels.iter().find(|label| label.text == text)?;
        Some(self.view_rect?.0.min + vec2(label.x, label.y))
    }

    /// What a change made to the project by something else (a relay, a plugin, a script) ends: a
    /// label, a text or a shape being dragged, which were grabbed in what it may have changed. (Those
    /// reach the project only on the desktop.)
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn cancel_edit_drags(&mut self) {
        self.cancel_label_drag();
        self.cancel_graphic_drags();
    }

    /// Drops a shape or a text being dragged, leaving it where it is: what was grabbed is a row of
    /// a layer, and what ends the drag here (a history step, the tool, the map not shown, something
    /// else editing the project) may have changed that row.
    pub(crate) fn cancel_graphic_drags(&mut self) {
        if self.drag.is_some_and(|(_, kind)| matches!(kind, DragKind::Shape { .. } | DragKind::Text { .. })) {
            self.drag = None;
        }
    }

    /// Cancels a vertex preview and its pending release together, leaving other map gestures
    /// alone. The chosen node is cleared because its row/address may now belong to another shape.
    pub(crate) fn cancel_vertex_drag(&mut self) {
        self.vertex = None;
        self.vertex_owner = None;
        self.vertex_drag = None;
        self.vertex_drag_owner = None;
        if self.drag.is_some_and(|(_, kind)| kind == DragKind::Vertex) {
            self.drag = None;
        }
    }

    /// Takes the last vertex off an unfinished line or polygon sketch (Backspace, or Undo while
    /// drawing). An edge followed with Trace comes off a point at a time. `false` when there is
    /// none to take: no sketch, or a finished measurement.
    pub fn remove_last_sketch_vertex(&mut self) -> bool {
        if self.sketch_done || self.sketch.pop().is_none() {
            return false;
        }
        // The sketch may take more points again; an emptied one has no annotation class.
        self.sketch_full_said = false;
        if self.sketch.is_empty() {
            self.sketch_class = None;
        }
        true
    }

    /// Whether a line or polygon is being drawn: vertices placed and not yet finished. A shape
    /// being dragged out (a rectangle, circle, freehand line) is not: its points follow the pointer.
    pub fn sketching(&self) -> bool {
        !self.sketch.is_empty() && !self.sketch_done && !matches!(self.drag, Some((_, DragKind::Sketch)))
    }

    pub fn sketch_len(&self) -> usize {
        self.sketch.len()
    }
}

fn now(ui: &Ui) -> f64 {
    ui.input(|i| i.time)
}

/// Puts [`handle_gpu_errors`] on the device once there is one, from the app's frame (the start
/// page and backstage included, so egui's own uploads are covered from the first frame).
pub(crate) fn handle_gpu_errors_once(app: &mut RustGisApp, ctx: &egui::Context) {
    if app.map.gpu_handler_on {
        return;
    }
    if let Some(rs) = &app.map.render_state {
        handle_gpu_errors(&rs.device, app.map.gpu_errors.clone(), ctx.clone());
        app.map.gpu_handler_on = true;
    }
}

/// Puts a handler on the desktop device for the errors nothing else catches (#1777). wgpu's own
/// closes the app on any of them, a graphics card running out of memory (2 GB at 2560 × 1440)
/// too; this one logs them, and notes running out in `out_of_memory`, after which the map
/// leaves the graphics card ([`leave_gpu_if_out_of_memory`]). In the browser none is put on:
/// WebGPU already only logs what nothing catches, and wgpu would turn its rare internal errors
/// into a crash once a handler is there.
///
/// A frame is asked of `ctx` for each error, so the map leaves the card even when nothing else
/// would draw again (an error in the last frame before the window goes idle).
#[cfg_attr(target_arch = "wasm32", expect(unused_variables, reason = "only native builds catch uncaptured GPU errors"))]
pub(crate) fn handle_gpu_errors(device: &egui_wgpu::wgpu::Device, errors: std::sync::Arc<GpuErrors>, ctx: egui::Context) {
    #[cfg(not(target_arch = "wasm32"))]
    device.on_uncaptured_error(std::sync::Arc::new(move |e: egui_wgpu::wgpu::Error| {
        errors.note(&e);
        ctx.request_repaint();
    }));
}

/// What the graphics card's error handler found since the map last looked.
#[derive(Default)]
pub(crate) struct GpuErrors {
    /// It ran out of memory.
    pub(crate) out_of_memory: std::sync::atomic::AtomicBool,
    /// It reported another error (a bug: the map may be drawn wrong).
    pub(crate) other: std::sync::atomic::AtomicBool,
    /// Errors logged so far: after [`MAX_GPU_ERRORS_LOGGED`], no more, as one repeated each frame
    /// would fill the log.
    logged: std::sync::atomic::AtomicU32,
}

/// The most graphics card errors logged in a session.
const MAX_GPU_ERRORS_LOGGED: u32 = 20;

impl GpuErrors {
    /// Notes `e`, and logs it while few have been: whether it was logged.
    #[cfg_attr(target_arch = "wasm32", expect(dead_code, reason = "only native builds catch uncaptured GPU errors"))]
    fn note(&self, e: &egui_wgpu::wgpu::Error) -> bool {
        use std::sync::atomic::Ordering;
        let oom = matches!(e, egui_wgpu::wgpu::Error::OutOfMemory { .. });
        if oom { &self.out_of_memory } else { &self.other }.store(true, Ordering::SeqCst);
        let n = self.logged.fetch_add(1, Ordering::SeqCst);
        if n < MAX_GPU_ERRORS_LOGGED {
            log::error!("graphics card error: {e}");
        }
        if n.saturating_add(1) == MAX_GPU_ERRORS_LOGGED {
            log::error!("further graphics card errors are not logged");
        }
        n < MAX_GPU_ERRORS_LOGGED
    }
}

/// Once the graphics card has run out of memory, the map is drawn on the CPU: the GPU map's
/// pictures, tiles and targets are let go, and a notice says so and how to go back. Turning the
/// GPU on again from the status bar is up to the user; running out again comes back here.
/// Another error the card reports is said once a session, as it may leave the map drawn wrong;
/// so is running out with the map already on the CPU (egui's own textures), for the window. On
/// either backend the tilted map's kept mesh is placed on the CPU from then on, as it is when an
/// upload of it runs out on its worker, which leaves the map itself on the card.
pub(crate) fn leave_gpu_if_out_of_memory(app: &mut RustGisApp) {
    use std::sync::atomic::Ordering;
    let ran_out = app.map.gpu_errors.out_of_memory.swap(false, Ordering::SeqCst);
    // Errors with running out of memory follow from it (what couldn't be made, used): when the
    // map leaves the card for it, only that is said, and the notice for another error is kept
    // for one of its own. With the map already off the card, running out is said as another
    // error is.
    let leaves = ran_out && app.map.gpu_enabled;
    // (The swap comes first, so the flag is cleared every frame whatever else holds.) An unrelated
    // error in the very frame the card ran out goes unsaid with the rest: a trade-off, as the
    // errors that follow from running out can't be told apart from it.
    let other = (app.map.gpu_errors.other.swap(false, Ordering::SeqCst) || ran_out) && !leaves;
    if other && !app.map.gpu_error_said {
        app.map.gpu_error_said = true;
        // (Clicking GPU helps only with the map on the GPU; otherwise it's egui's own drawing.)
        let text = if app.map.gpu_enabled {
            tl!(
                "The graphics card reported an error, so the map may be drawn wrongly. Clicking GPU in the status bar draws it on the CPU instead."
            )
        } else {
            tl!("The graphics card reported an error, so the window may be drawn wrongly.")
        };
        app.session.notify(text, true);
    }
    // An upload of the tilted map's kept mesh that ran out caught it itself, leaving the map on
    // the card: only the placement leaves it, as below.
    let placing_ran_out = app.map.placing_ran_out.swap(false, Ordering::SeqCst);
    if placing_ran_out && !ran_out && !app.map.gpu_turned_off {
        // The phone has no GPU switch: there it lasts until the app starts again. On desktop,
        // when the map itself stays on the GPU, the switch already reads on, so turning it off
        // and on again is what tries 3D placement on the card again.
        let text = if app.chrome.is_some() {
            tl!(
                "The graphics card ran out of memory for the tilted map's 3D layers, so they are now placed without it (CPU), which is slower, until the app is restarted."
            )
        } else if app.map.gpu_enabled {
            tl!(
                "The graphics card ran out of memory for the tilted map's 3D layers, so they are now placed without it (CPU), which is slower, until GPU rendering is turned off and on again."
            )
        } else {
            tl!(
                "The graphics card ran out of memory for the tilted map's 3D layers, so they are now placed without it (CPU), which is slower, until GPU rendering is turned on again."
            )
        };
        app.session.notify(text, true);
    }
    if ran_out || placing_ran_out {
        // On either map backend, the tilted map's kept mesh is placed on the CPU from now on.
        app.map.gpu_turned_off = true;
        #[cfg(not(target_arch = "wasm32"))]
        app.map.tilt_drape.set_gpu(None);
    }
    if !ran_out || !app.map.gpu_enabled {
        return;
    }
    app.map.gpu_enabled = false;
    app.map.drop_gpu();
    app.session.notify(
        tl!(
            "The graphics card ran out of memory, so the map is now drawn without it (CPU), which is slower. Click CPU in the status bar to try the graphics card again, with a smaller window or fewer layers."
        ),
        true,
    );
}

/// Says, once a session for each, what a moving tilted frame left out as more than egui's buffers
/// on the graphics card take, with the counts of the frame that first did: the 3D layers when the
/// GPU doesn't place them, and point markers past the first that fit. The settled frame, a
/// picture, shows them all.
fn say_tilt_left_out(app: &mut RustGisApp) {
    let left = app.map.tilt_drape.take_left_out();
    let said = &mut app.map.tilt_left_out_said;
    let shapes = left.shapes > 0 && std::mem::replace(&mut said.shapes, left.shapes) == 0;
    let markers = left.markers.0 > 0 && std::mem::replace(&mut said.markers, left.markers).0 == 0;
    if shapes {
        app.session.notify(
            crate::i18n::fmt(
                "The tilted map's 3D layers ({shapes} shapes) are more than the graphics card can draw while the map moves, so a moving frame left them out; they are drawn when it stops.",
                &[("shapes", &left.shapes.to_string())],
            ),
            false,
        );
    }
    if markers {
        app.session.notify(
            crate::i18n::fmt(
                "The tilted map has more point markers than the graphics card can draw while the map moves, so a moving frame left out {left} of the {of} in view; they are drawn when it stops.",
                &[("left", &left.markers.0.to_string()), ("of", &left.markers.1.to_string())],
            ),
            false,
        );
    }
}

/// Shows the active map workspace, discarding stale node gestures after map-tab changes and
/// before rendering their overlays or consuming pointer releases.
pub fn show(app: &mut RustGisApp, ui: &mut Ui) {
    // Again here, as the app checks before what it shows: running out since then (or for a caller
    // that draws the map by itself, as `ui_shot` does) lets go of the card before the map is drawn.
    leave_gpu_if_out_of_memory(app);
    // Read before the cache was cleared (a sign-out), a picture goes with it: checked on every
    // frame, whatever is shown (a view with no map frame, a catalog or a layout included).
    app.map.pictures.forget_if_cleared(rustgis_engine::render::rustgis_tiles::cache::clears());
    follow_opened(app);
    let t = Tokens::get(ui.ctx());
    crate::modeldesigner::follow_view(app);
    // A shell with its own interface (the touch interface) switches views itself.
    if app.chrome.is_none() {
        view_tabs(app, ui, &t);
    }
    app.ui.in_use.drawn(crate::inuse::Pane::View, ui.layer_id(), ui.available_rect_before_wrap());
    crate::vertexedit::cancel_stale_drag(app);
    crate::vertexedit::say_unplaced(app);
    // A shape held while the map isn't shown never sees its release: it is let go.
    if app.mb.shown() {
        app.map.cancel_graphic_drags();
        refresh_lock_motion(app, ui.ctx(), false, false);
        crate::modeldesigner::show(app, ui);
        return;
    }
    // A layout in a window of its own leaves the view to the map.
    if app.session.active_layout.is_some() && !crate::layoutview::detached(app) {
        app.map.cancel_graphic_drags();
        refresh_lock_motion(app, ui.ctx(), false, false);
        crate::layoutview::show(app, ui);
        return;
    }
    if app.ws.catalog_view {
        app.map.cancel_graphic_drags();
        refresh_lock_motion(app, ui.ctx(), false, false);
        egui::Frame::NONE.inner_margin(egui::Margin::same(16)).show(ui, |ui| crate::workspacepanes::catalog_view(app, ui, &t));
        return;
    }
    // A text selected on the map opens the Format pane (#516).
    crate::graphicformat::follow(app, ui.ctx());
    animate(app, ui);
    // Side by side: the other map on the right, following this one when views are linked. In its
    // window of its own, the active map has the room.
    if let Some(other) = crate::splitwindow::other(app).filter(|_| !crate::splitwindow::detached(app)) {
        let full = ui.available_rect_before_wrap();
        let right = Rect::from_min_max(pos2(full.center().x + 1.0, full.min.y), full.max);
        split_view(app, ui, other, right, &t);
        // Detach at the right half's top right. Not in the touch interface, which has no such
        // window.
        let at = Rect::from_min_size(pos2(right.max.x - crate::detach::BUTTON.x - 8.0, right.min.y + 6.0), crate::detach::BUTTON);
        // A refusal is told by `run`, as for any command.
        if app.chrome.is_none() && crate::detach::button(ui, Some(at), tl!("Show the second map in a window of its own"), true) {
            let _ = app.run("ui.splitView", json!({"window": true}));
        }
        let mut left = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(full.min, pos2(full.center().x - 1.0, full.max.y))));
        main_view(app, &mut left, &t);
        ui.allocate_rect(full, Sense::hover());
        return;
    }
    main_view(app, ui, &t);
}

/// Plays the map's animation: the camera moves through the keyframes in real time.
fn animate(app: &mut RustGisApp, ui: &mut Ui) {
    let Some(at) = app.ws.playing else { return };
    let dt = ui.input(|i| i.stable_dt).min(0.1) as f64;
    app.ws.playing = play_step(&mut app.session, at, app.ws.play_held, dt);
    if app.ws.playing.is_some() {
        ui.ctx().request_repaint();
    }
}

/// What Play started on: the active map's camera's bearing and pitch, and which map of which
/// project.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PlayHeld {
    bearing: f64,
    pitch: f64,
    /// The map's [`rustgis_engine::map::Map::instance_id`], not its place, which another map
    /// takes when it is deleted.
    map: u64,
    opened: u64,
}

impl PlayHeld {
    pub(crate) fn now(s: &rustgis_engine::Session) -> Self {
        let camera = s.map().camera;
        PlayHeld { bearing: camera.bearing, pitch: camera.pitch, map: s.map().instance_id(), opened: s.opened }
    }
}

/// One step of Play: the active map's camera `dt` seconds on from `t` (0 to 1) of the way from
/// keyframe `k` to the next, and where that leaves the animation (`None` past the last keyframe,
/// or once another map is active or the project was replaced: nothing is moved then). A keyframe
/// saved without a bearing or pitch keeps the camera's as Play started (`held`), as the export
/// keeps the camera's as it starts (#4497).
pub(crate) fn play_step(s: &mut rustgis_engine::Session, (t, k): (f64, usize), held: PlayHeld, dt: f64) -> Option<(f64, usize)> {
    if (s.map().instance_id(), s.opened) != (held.map, held.opened) {
        return None;
    }
    let m = s.map_mut();
    let (Some(a), Some(b)) = (m.animation.get(k).cloned(), m.animation.get(k + 1).cloned()) else {
        return None;
    };
    let t = t + dt / b.seconds.max(0.1);
    let e = t.min(1.0);
    let s = e * e * (3.0 - 2.0 * e);
    let c = Coord::new(a.center.x + (b.center.x - a.center.x) * s, a.center.y + (b.center.y - a.center.y) * s);
    let sc = rustgis_engine::map::camera::scale_between(a.scale, b.scale, s);
    let (bearing, pitch) = rustgis_engine::map::view::Keyframe::turn_between(&a, &b, s, (held.bearing, held.pitch));
    if let Some(mc) = m.to_map(c) {
        m.camera.center = mc;
    }
    m.set_scale(sc);
    m.camera.set_bearing(bearing);
    m.camera.set_pitch(pitch);
    Some(if t >= 1.0 { (0.0, k + 1) } else { (t, k) })
}

/// The second map of a side-by-side view: drawn read-only at its own (or the linked) camera, beside
/// the active map or in its window.
pub(crate) fn split_view(app: &mut RustGisApp, ui: &mut Ui, other: usize, rect: Rect, t: &Tokens) {
    let ppp = ui.ctx().pixels_per_point();
    rustgis_engine::render::rustgis_tiles::template::with_display_scale(ppp, || paint_split_view(app, ui, other, rect, t));
}

fn paint_split_view(app: &mut RustGisApp, ui: &mut Ui, other: usize, rect: Rect, t: &Tokens) {
    let (w, h) = (rect.width() as f64, rect.height() as f64);
    if w < 4.0 || h < 4.0 {
        return;
    }
    let ppp = ui.ctx().pixels_per_point();
    let revision = app.session.revision;
    let time = ui.input(|i| i.time);
    let Some((camera, globe)) = app.session.project.maps.get(other).map(|m| (m.camera, m.projection.is_globe())) else { return };
    let view = View { width: w, height: h, pixels_per_point: ppp as f64, camera, sky: true };
    // The split map is read-only and follows the main map only when views are linked and it is
    // flat (`Session::sync_linked_views` skips globe maps); main-map row waits never defer it.
    let linked_moving = app.session.project.link_views && !globe && app.map.lock_moving;
    let defer = lock_waits_for_rows(app, ui.ctx(), other, &view, time) || linked_moving;
    if app.map.split_lock_owed && !defer {
        // Its frame was not one a lock is taken from: draw it again.
        app.map.split = None;
        app.map.split_gpu = None;
        app.map.split_lock_owed = false;
    }
    let Some(m) = app.session.project.maps.get_mut(other) else { return };
    let saved_paper = m.paper;
    m.paper = theme_paper(m, t).or(saved_paper);
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, c32(m.palette().0));
    let key = [
        other as f64,
        // Pack the RGBA backdrop into the cache key so a theme switch redraws the split map.
        f64::from(u32::from_be_bytes(m.palette().0.0)),
        revision as f64,
        m.camera.center.x,
        m.camera.center.y,
        m.camera.res,
        m.camera.bearing,
        m.camera.pitch,
        w,
        h,
        f64::from(ppp),
        f64::from(rustgis_engine::render::rustgis_tiles::template::detail(ppp)),
        if fetches_tiles(m) { rustgis_engine::render::rustgis_tiles::cache::generation() as f64 } else { 0.0 },
    ];
    let gpu_ok = app.map.gpu_enabled
        && !m.projection.is_globe()
        && m.camera.bearing == 0.0
        && m.camera.pitch == 0.0
        && m.view.effects.is_none()
        && m.view.color_vision == rustgis_engine::map::view::ColorVision::Normal
        && !rustgis_engine::render::blends(m, &view);
    // Fresh GPU scene? Keep it. Stale? Rebuild. Either way `rendered_gpu` tracks whether the
    // split map draws from `split_gpu` this frame.
    let unlocked = m.label_lock.is_none();
    let mut rendered_gpu = gpu_ok && app.map.split_gpu.as_ref().is_some_and(|(k, _, _)| *k == key);
    if gpu_ok && !rendered_gpu {
        if app.map.gpu_renderer.is_none()
            && let Some(rs) = &app.map.render_state
        {
            app.map.gpu_renderer = Some(std::sync::Arc::new(crate::mapgpu::GpuMapRenderer::new(rs)));
        }
        if let (Some(r), Some(rs)) = (&app.map.gpu_renderer, &app.map.render_state)
            && let Some(rustgis_engine::render::RenderOutput::Gpu(scene)) =
                keeping_unlocked(m, defer, |m| rustgis_engine::render::render_backend(m, &view, rustgis_engine::render::Backend::Gpu))
        {
            if scene.tiles_pending {
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
            }
            // None = the scene exceeds the device's limits: the CPU path below renders it.
            if let Some(bufs) = crate::mapgpu::SceneBuffers::from_scene(&rs.device, &rs.queue, r, &scene, m.camera, [w, h], ppp) {
                app.map.split_gpu = Some((key, std::sync::Arc::new(bufs), scene.labels));
                app.map.split_lock_owed = defer && wants_lock(m);
                rendered_gpu = true;
            }
        }
    }
    if !rendered_gpu {
        app.map.split_gpu = None;
        if app.map.split.as_ref().is_none_or(|(k, _, _)| *k != key)
            && let Some(r) = keeping_unlocked(m, defer, |m| rustgis_engine::render::render(m, &view))
        {
            app.map.split_lock_owed = defer && wants_lock(m);
            if r.tiles_pending {
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
            }
            let img = egui::ColorImage::from_rgba_premultiplied([r.pixmap.width() as usize, r.pixmap.height() as usize], r.pixmap.data());
            match app.map.split.take() {
                Some((_, mut tex, _)) => {
                    tex.set(img, egui::TextureOptions::LINEAR);
                    app.map.split = Some((key, tex, r.labels));
                }
                None => app.map.split = Some((key, ui.ctx().load_texture("split_map", img, egui::TextureOptions::LINEAR), r.labels)),
            }
        }
    }
    let took_lock = unlocked && m.label_lock.is_some();
    m.paper = saved_paper;
    if took_lock {
        say_locked_loading_labels_for(&mut app.session, other, &view.camera, Some(view.height));
    }
    say_locked_tile_labels_for(app, other, LockTilesFrame::Split(key.map(f64::to_bits)));
    if let (Some((_, bufs, labels)), Some(gr)) = (&app.map.split_gpu, &app.map.gpu_renderer) {
        painter.add(egui_wgpu::Callback::new_paint_callback(
            rect,
            crate::mapgpu::SceneCallback {
                renderer: gr.clone(),
                buffers: bufs.clone(),
                target: app.map.gpu_target_split.clone(),
                uv: Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                live: None,
                repaint: None,
            },
        ));
        draw_labels(&painter, labels.iter().map(|l| (l, pos2(rect.min.x + l.x, rect.min.y + l.y))));
    } else if let Some((_, tex, labels)) = &app.map.split {
        painter.image(tex.id(), rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        draw_labels(&painter, labels.iter().map(|l| (l, pos2(rect.min.x + l.x, rect.min.y + l.y))));
    }
    painter.line_segment([rect.left_top(), rect.left_bottom()], Stroke::new(2.0, t.border_strong));
    let name = app.session.project.maps.get(other).map(|m| m.name.clone()).unwrap_or_default();
    painter.text(rect.left_top() + vec2(10.0, 10.0), Align2::LEFT_TOP, name, semibold(12.0), t.text);
    // Linked cursors: the pointer's place on the main map, shown on this one.
    if app.ws.link_cursors
        && let Some(c) = app.map.pointer_lonlat
        && let Some(m) = app.session.project.maps.get(other)
        && let Some(mc) = m.to_map(c)
    {
        let (x, y) = m.camera.to_screen(mc, w, h);
        let p = pos2(rect.min.x + x as f32, rect.min.y + y as f32);
        if rect.contains(p) {
            let red = Color32::from_rgb(0xE0, 0x30, 0x30);
            painter.line_segment([p - vec2(10.0, 0.0), p + vec2(10.0, 0.0)], Stroke::new(1.5, red));
            painter.line_segment([p - vec2(0.0, 10.0), p + vec2(0.0, 10.0)], Stroke::new(1.5, red));
        }
    }
}

/// The paper substituted only while drawing the interactive view. Explicit paper colours belong to the map.
fn theme_paper(map: &rustgis_engine::map::Map, t: &Tokens) -> Option<rustgis_engine::map::Rgba> {
    (map.basemap == rustgis_engine::map::Basemap::Blank && map.paper.is_none() && map.tiles.iter().all(|tile| tile.overlay))
        .then(|| crate::theme::rgba(t.canvas))
}

/// Draws the interactive map and its active tool controls before dispatching pointer gestures.
fn main_view(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    let t = *t;
    let rect = ui.available_rect_before_wrap();
    let resp = ui.allocate_rect(rect, Sense::click_and_drag());
    let (w, h) = (rect.width() as f64, rect.height() as f64);
    if w < 4.0 || h < 4.0 {
        refresh_lock_motion(app, ui.ctx(), false, false);
        return;
    }
    app.session.view_size = (w, h);
    app.map.view_rect = Some((rect, ui.ctx().cumulative_frame_nr()));
    // The start extent, fitted to the view's real size.
    if let Some(e) = app.ui.start_view.take() {
        let _ = app.run("map.zoomToExtent", json!({"extent": e}));
    }
    let ppp = ui.ctx().pixels_per_point();
    let time = now(ui);
    app.map.record_frame(time);

    if app.session.tool == Tool::SelectRadius {
        sync_radius_units(app);
        if !app.map.hide_overlays {
            radius_panel(app, ui, rect);
        }
    }
    interact(app, ui, &resp, rect);

    let paper = theme_paper(app.session.map(), &t);
    if app.map.theme_paper != paper {
        app.map.theme_paper = paper;
        app.map.texture = None;
        app.map.invalidate();
        app.map.drape.clear();
        app.map.tilt_drape.clear();
    }
    let saved_paper = app.session.map().paper;
    app.session.map_mut().paper = paper.or(saved_paper);
    rustgis_engine::render::rustgis_tiles::template::with_display_scale(ppp, || paint_map(app, ui, rect, ppp, time));
    app.session.map_mut().paper = saved_paper;
    // Whichever frame took the lock, and whatever starts drawing tile labels while it holds.
    say_locked_tile_labels(app);

    if !app.map.hide_overlays {
        overlays(app, ui, &ui.painter_at(rect), rect, &t);
        popup(app, ui, rect);
    }
}

/// Draws the map and its labels while the view's paper colour is in effect.
fn paint_map(app: &mut RustGisApp, ui: &mut Ui, rect: Rect, ppp: f32, time: f64) {
    let (w, h) = (rect.width() as f64, rect.height() as f64);

    // Render when the map changed and we're not in the middle of a pan/zoom: meanwhile the flat
    // map's last frame is shifted and scaled. The globe can't be faked that way (turning and
    // zooming in perspective aren't shifts and scales): while it moves, the map drawn flat is
    // draped over the sphere (see `globe_drape`), or failing that it redraws every frame at
    // reduced resolution; it is drawn exactly once it settles.
    let cam = app.session.map().camera;
    let globe_view = app.session.map().projection == Projection::Globe;
    let dragging = app.map.drag.is_some_and(|(_, k)| k == DragKind::Pan || k == DragKind::Turn);
    // A tilted map waits longer before its exact (slower) frame: its drape already shows it in
    // perspective, so a short pause in a gesture doesn't stop to draw it.
    let settle = if !globe_view && cam.pitch != 0.0 { 0.4 } else { 0.18 };
    let moving = dragging || time - app.map.last_interaction < settle;
    let turned_view = View { width: w, height: h, pixels_per_point: ppp as f64, camera: cam, sky: true };
    follow_opened(app);
    // Lock keeps what a map at rest shows: no frame drawn while it moves takes one (#5115). Nor
    // does a frame of a project just opened whose rows are still on their way.
    let active = app.session.project.active_map;
    let waiting = lock_waits_for_rows(app, ui.ctx(), active, &turned_view, time);
    refresh_lock_motion(app, ui.ctx(), moving, waiting);
    // The GPU backend draws effect-free flat maps, turned and tilted ones too unless they need
    // pictures drawn on the CPU (tiles, rasters…). Vector scenes re-project in the vertex
    // shader; image scenes shift and scale as cached pictures while navigating.
    // A decline holds at its revision and zoom level (what it shows depends on both).
    let rev = declined_at(app.session.revision, &cam);
    let gpu_ok = app.map.gpu_enabled
        && app.map.render_state.is_some()
        && !globe_view
        && ((cam.bearing == 0.0 && cam.pitch == 0.0)
            || (app.map.gpu_turn_declined != Some(rev) && rustgis_engine::render::gpu_may_turn(app.session.map(), &turned_view)))
        && app.session.map().view.effects.is_none()
        && app.session.map().view.color_vision == rustgis_engine::map::view::ColorVision::Normal
        && !rustgis_engine::render::blends(app.session.map(), &turned_view);
    let mut draped = if globe_view && moving {
        let (key, tiles) = drape_state(app);
        app.map.drape.prepare(ui.ctx(), app.session.map_mut(), key, tiles, w, h, ppp, time)
    } else {
        if !globe_view {
            app.map.drape.clear();
        }
        false
    };
    let draft = globe_view && moving && !draped;
    let render_ppp = if draft { (ppp * 0.6).max(0.5) } else { ppp };
    let key = Key {
        rev: app.session.revision,
        cam: quantised_camera(cam),
        size: [(w as f32 * ppp).round() as usize, (h as f32 * ppp).round() as usize],
        draft,
        tiles: 0,
        sources: rustgis_engine::map::source::generation(),
        // What is drawn (not how it looks), so style edits keep the frame and settle off-frame.
        shown: shown_layers(&app.session),
        map: app.session.map().instance_id(),
    };
    lock_pressed_view(app, key, h);
    if !wants_lock(app.session.map()) {
        app.map.lock_owed = false;
    } else if app.map.lock_owed && !app.map.lock_deferred {
        // The frame on screen was not one a lock is taken from: draw this view again.
        if let Some(k) = app.map.key.as_mut() {
            k.draft = true;
        }
        app.map.lock_owed = false;
    }
    // Tiles arriving draw the map again, at most a few times a second.
    static WAKER: std::sync::Once = std::sync::Once::new();
    WAKER.call_once(|| {
        let ctx = ui.ctx().clone();
        rustgis_engine::render::rustgis_tiles::cache::set_waker(move || ctx.request_repaint());
        // A read that failed is tried again when its wait is over, though nothing else moves.
        let ctx = ui.ctx().clone();
        rustgis_engine::render::rustgis_tiles::cache::set_alarm(move |after| ctx.request_repaint_after(after));
        let ctx = ui.ctx().clone();
        rustgis_engine::map::source::set_waker(move || ctx.request_repaint());
    });
    let mut key = key;
    let rasters_without_pixels = || {
        app.session
            .map()
            .layers
            .iter()
            .filter(|l| l.visible)
            .filter_map(|l| l.raster.as_ref())
            .filter(|r| r.reads_in_place() && r.data.is_none())
    };
    let opening_raster = rasters_without_pixels().any(|r| r.is_reading());
    let drawing_raster_tiles = opening_raster || rasters_without_pixels().any(|r| r.drawing_grid().is_some());
    // A scene whose tile layers are all live places them for every frame: tiles arriving need no
    // new scene (#635).
    if gpu_ok
        && cam.bearing == 0.0
        && cam.pitch == 0.0
        && app.map.live_rev == Some(app.session.revision)
        && !reads_in_place(app.session.map())
        && !casts_shadows(app.session.map())
    {
        key.tiles = 0;
    } else if fetches_tiles(app.session.map()) {
        key.tiles = rustgis_engine::render::rustgis_tiles::cache::generation();
        // The new layer has no frame to fall back on while its first tiles arrive.
        if !opening_raster && let Some(held) = held_tiles(key, app.map.tilt_settle.key(), app.map.key, time - app.map.last_render) {
            key.tiles = held;
            ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(TILE_REDRAW_GAP));
        }
    }
    // A tilted map moving on the CPU: its bands drawn flat once are laid over the tilted ground
    // (see `tilt_drape`), or failing that it redraws every frame. On the GPU it re-projects.
    // So does a flat map turning (to a bearing other than its frame's): drawn again for every
    // step of a turn, on the UI thread, a busy map (a tiled overlay) took over a hundred
    // milliseconds a frame. Its drape is one band round the view; panning it shifts its frame.
    let turned = !globe_view && cam.pitch == 0.0 && cam.bearing != 0.0 && !gpu_ok;
    // A tilted view the GPU has no current scene for (just tilted, resized, or tried again after
    // a map change: every command, a zoom too, is a revision) is tried off the UI thread, the
    // drape standing in meanwhile and kept, so a decline finds it: made here, a city's scene held
    // the window for seconds before the GPU declined it and the CPU drew it. A worker the system
    // refused (or that panicked) falls back to the UI thread, as `flat_settle` and `turned_off` do.
    let gpu_trying = gpu_ok
        && cfg!(not(target_arch = "wasm32"))
        && !app.map.inline_frames
        && !globe_view
        && cam.pitch != 0.0
        && !app.map.tilt_settle.failed(key)
        && !app
            .map
            .gpu_frame
            .as_ref()
            .is_some_and(|f| !f.has_images && f.follows(&cam) && app.map.key.is_some_and(|k| k.rev == key.rev && k.size == key.size));
    let tilted = !globe_view && (cam.pitch != 0.0 || (turned && app.map.tex_camera.bearing != cam.bearing)) && (!gpu_ok || gpu_trying);
    // A map change's first drape (the first tilt, a zoom command, an edit) is drawn off the UI
    // thread too, the last drape, or failing that the last frame, standing in: drawn here, a city's
    // buildings held the window for seconds. Headless shots draw it at once.
    let first_off_frame = !app.map.inline_frames;
    let tilt_draped = if tilted && moving {
        let (drape_key, tiles) = drape_state(app);
        app.map.tilt_drape.prepare_with(ui.ctx(), app.session.map_mut(), drape_key, tiles, w, h, ppp, time, first_off_frame)
    } else {
        if !tilted && !turned {
            app.map.tilt_drape.clear();
        }
        false
    };
    if app.map.view_px != key.size {
        // Not the first size: the view has a picture to hold only after that.
        if app.map.view_px != [0, 0] {
            app.map.resized_at = time;
        }
        app.map.view_px = key.size;
    }
    // A side pane being dragged (or the window resized) resizes the view every frame. Drawing the
    // map each time made the drag stutter: the last frame stays centred at its own scale (the uncovered edge shows the
    // map's background) until the size holds for a moment, as a pan shows its last frame.
    let resizing = time - app.map.resized_at < RESIZE_SETTLE;
    let hold = resizing
        && !moving
        && !globe_view
        && cam.bearing == 0.0
        && cam.pitch == 0.0
        && (app.map.texture.is_some() || app.map.gpu_frame.is_some())
        && app.map.key.is_some_and(|k| (Key { size: k.size, draft: k.draft, ..key }) == k);
    if hold {
        ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(RESIZE_SETTLE));
    }
    // Exact globe, tilted and tiled flat frames are composed off the UI thread. A drape or
    // cached flat picture keeps navigation and layer changes responsive while they finish.
    let tiled_flat = !globe_view && cam.bearing == 0.0 && cam.pitch == 0.0 && !app.session.map().tiles.is_empty();
    // A flat, north-up map's exact frame after a pan, zoom or same-view content restyle, and after
    // a change to what is drawn or to the view's size (below), is drawn off the UI thread too
    // (#1750): its last frame stays on screen until the new one arrives, and moving again stops
    // it. The browser has one thread: there the worker draws it at once, as before.
    // Opening a linked raster also uses the worker, so a wave of newly available tiles can be
    // composed while the already drawn ones stay on the map.
    let off_thread = cfg!(not(target_arch = "wasm32"))
        && !app.map.inline_frames
        && !globe_view
        && cam.bearing == 0.0
        && cam.pitch == 0.0
        // A frame the worker couldn't draw (it panicked, or the system refused its thread) is
        // drawn on the UI thread, as before: a refused thread costs smoothness, not the frame.
        && !app.map.tilt_settle.failed(key);
    let has_frame = app.map.texture.is_some() || app.map.gpu_frame.is_some();
    // A change to what is drawn (a selection, a definition query, a layer shown, hidden or moved),
    // a streamed layer's read arriving, or a new view size is drawn off the UI thread too: drawn
    // here, each stopped the window for as long as drawing the whole map took. The last frame
    // stands in meanwhile, moved and scaled with the view as after a pan, and is swapped for the
    // new one when it lands. Only this thread takes in and starts streamed layers' reads
    // (`render::sync_view`, before the map is copied for the worker); the worker's copy leaves them
    // alone (`Map::leave_reads`), so no read is lost to it or made twice.
    let contents_off = off_thread && has_frame && changes_off_frame(app.map.key, key);
    let flat_settle = off_thread
        && ((app.session.map().tiles.is_empty() && contents_off)
            || settles_off_frame(drawing_raster_tiles, app.session.map().tiles.is_empty() && has_frame, app.map.key, key));
    // A change to a flat map's appearance that leaves what is drawn unchanged (a layer's colour,
    // transparency, symbology, or labels) keeps the frame on screen, labels and all, until the
    // exact frame arrives (#1051).
    let restyled = (tiled_flat || flat_settle)
        && (app.map.texture.is_some() || app.map.gpu_frame.is_some())
        && keeps_frame(app.map.key, key, app.map.render_ms);
    // At most `KEEP_FRAME_S` from when the frame went out of date: the exact frame of a change
    // can take longer than the last one did. A frame shown meanwhile starts the wait again.
    if !restyled {
        app.map.kept = None;
    } else if app.map.kept.is_none_or(|(k, _)| Some(k) != app.map.key) {
        app.map.kept = app.map.key.map(|k| (k, time));
    }
    let waited = app.map.kept.map_or(0.0, |(_, at)| time - at);
    let keep_frame = restyled && waited <= KEEP_FRAME_S;
    if keep_frame {
        ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64((KEEP_FRAME_S - waited).max(0.0) + 0.01));
    }
    // Labels belong to the rendered contents. A change to what is drawn keeps the frame on screen
    // (labels and all) until the exact frame arrives and replaces them; only a change drawn at once
    // clears them here.
    if app.map.key.is_none_or(|k| k.rev != key.rev) && !(keep_frame || flat_settle || contents_off) {
        app.map.labels.clear();
        app.map.label_lonlat.clear();
        app.map.label_map.clear();
        app.map.callout_lonlat.clear();
        app.map.callout_map.clear();
    }
    // A turned or tilted map on the GPU re-projects its scene as the camera moves, but only so far
    // (`SceneBuffers::fits`): turned or tilted half a degree, zoomed by 0.7 or 1.4 or panned a quarter
    // of the view, it needs a scene of its own. Made on the UI thread, each one stopped the window
    // for as long as tessellating every layer took, again and again through a turn, a tilt or a
    // quick zoom. So, like a flat map's frames (#1750), it is made off the UI thread, while it
    // moves and once it rests, and the scene on screen follows the camera meanwhile (ground it
    // left out shows the map's background until the new one lands). The browser has one thread.
    let turned_off = cfg!(not(target_arch = "wasm32"))
        && !app.map.inline_frames
        && gpu_ok
        && !globe_view
        && (cam.bearing != 0.0 || cam.pitch != 0.0)
        && app.map.gpu_frame.as_ref().is_some_and(|f| !f.has_images && f.follows(&cam))
        && app.map.key.is_some_and(|k| k.rev == key.rev && k.size == key.size && (k.cam != key.cam || k.draft || k.sources != key.sources))
        && !app.map.tilt_settle.failed(key);
    let settling = (tilted || globe_view || tiled_flat || flat_settle || turned_off) && !moving && app.ws.playing.is_none() && !hold;
    let mut tilt_draped = tilt_draped;
    // A frame finishing during a new gesture is obsolete. Drain it now so it neither holds
    // the worker slot nor keeps screenshot/idle waiters waiting for a frame we will not show;
    // one still being drawn is stopped, so the worker is free once the map rests again.
    if !settling {
        // A change whose frame is shown, its reads still on their way, has had its wait.
        if app.map.stream_wait.is_some() && !awaits_rows(app.session.map(), &turned_view) {
            app.map.stream_wait = None;
        }
        app.map.stream_waiting = false;
        // Its caches, but not its label lock: it isn't shown (#4607).
        if let Some((_, done)) = app.map.tilt_settle.take() {
            app.session.map_mut().adopt_caches(&done.map);
        } else if app.map.tilt_settle.busy() {
            app.map.tilt_settle.cancel();
        }
    }
    // A GPU scene that re-projects (no pictures) of this map, at this size: a camera move needs
    // no picture drawn on the CPU meanwhile. One whose tile layers are all live, without labels
    // to place again, that still holds the view at about its zoom needs no new scene at all:
    // its tiles are placed for every frame (#635).
    let reprojects = gpu_ok
        && app.map.gpu_frame.as_ref().is_some_and(|f| !f.has_images && f.fits(&cam))
        && app.map.key.is_some_and(|k| k.rev == key.rev && k.size == key.size && k.sources == key.sources && !k.draft);
    let live_holds = reprojects
        && app.map.gpu_frame.as_ref().is_some_and(|f| f.tiles_live)
        && app.map.labels.is_empty()
        && scene_covers(app.map.tex_camera, cam, w, h)
        && (0.5..=2.0).contains(&(cam.res / app.map.tex_camera.res.max(1e-12)));
    if settling && live_holds && app.map.key != Some(key) {
        if let (Some(gf), Some(rs)) = (&app.map.gpu_frame, &app.map.render_state) {
            gf.set_camera(&rs.queue, &cam);
        }
        app.map.key = Some(key);
        if app.map.camera_moved {
            app.session.record_extent();
            app.map.camera_moved = false;
        }
    }
    if settling {
        let same_view = |a: Key, b: Key| Key { tiles: b.tiles, sources: b.sources, ..a } == b;
        if let Some((k, done)) = app.map.tilt_settle.take() {
            // Its caches whether it is shown or not; its label lock only once it is (`take_lock`).
            app.session.map_mut().adopt_caches(&done.map);
            // A frame of this view that couldn't be drawn isn't tried again: nothing is to fill.
            // (One stopped part-way just wasn't wanted any more.)
            if same_view(k, key) && done.rendered.is_none() && !done.cancelled && done.archives.current([&done.map]) {
                app.map.filling = false;
            }
            // One drawn before tiles or data arrived still shows (at one revision, what is drawn
            // differs only by reads that landed since); the next follows. So does one of a change
            // made since, for a view whose frame on screen is older still.
            if (same_view(if k.rev == key.rev { Key { shown: key.shown, ..k } } else { k }, key)
                || ((tiled_flat || flat_settle) && shows_finished(k, key, app.map.key)))
                && done.archives.current([&done.map])
                && let Some(r) = done.rendered
            {
                // With tile pictures still to draw, a draft: the next frame draws more.
                app.map.filling = done.incomplete;
                let k = Key { draft: k.draft || done.incomplete, ..k };
                app.map.render_ms = done.ms;
                app.map.motion_cost = full_cost(done.ms as f64, &done.view, (w, h), ppp);
                match r {
                    rustgis_engine::render::RenderOutput::Cpu(r) => {
                        // A turned or tilted view the GPU declined stays on the CPU, as when it is
                        // drawn here, until the map or its data change.
                        if !globe_view && (done.view.camera.bearing != 0.0 || done.view.camera.pitch != 0.0) && gpu_ok {
                            app.map.gpu_turn_declined = Some(declined_at(k.rev, &done.view.camera));
                        }
                        app.map.gpu_frame = None;
                        show_frame(app, ui.ctx(), r, &done.view, (w, h), k, time, globe_view);
                        // A globe draft (the browser's, with tile pictures still to draw) keeps the
                        // labels already on screen, so its own aren't shown: the next frame's are.
                        if app.map.lock_deferred {
                            owe_lock(app, ui.ctx());
                        } else if !(globe_view && k.draft) {
                            take_lock(app, k, &done.map, &done.view.camera, Some(done.view.height));
                        }
                        // Over terrain the settled frame's mesh is finer than the drape's
                        // (#1523): the relief's outline would jump, so it fades in over it.
                        if app.map.drape_painted && done.view.camera.pitch != 0.0 && done.map.view.terrain.is_some() {
                            app.map.tilt_fade = Some(time);
                        }
                    }
                    rustgis_engine::render::RenderOutput::Gpu(scene) => {
                        if show_gpu_frame(app, scene, uploaded(done.prepared), &done.view, k, time) {
                            if app.map.lock_deferred {
                                owe_lock(app, ui.ctx());
                            } else {
                                take_lock(app, k, &done.map, &done.view.camera, Some(done.view.height));
                            }
                            // The GPU scene is now on screen: stop any drape worker started while
                            // trying the GPU off the UI thread.
                            app.map.tilt_drape.clear();
                        } else {
                            // Device limits can decline a scene: compose the CPU fallback on
                            // the worker too, keeping oversized images off the UI thread. Its
                            // lock, the same, is taken when that frame is shown.
                            app.map.tilt_settle.start(ui.ctx(), k, done.map, done.view);
                        }
                    }
                }
                if app.map.camera_moved {
                    app.session.record_extent();
                    app.map.camera_moved = false;
                }
            }
        }
        if app.map.key != Some(key) {
            // Takes in the reads that landed and starts those the view lacks; the key then says
            // what the map holds now, which is what the worker draws.
            rustgis_engine::render::sync_view(app.session.map_mut(), &turned_view);
            key.shown = shown_layers(&app.session);
            // A read that changed nothing drawn needs no frame: a layer drawn from its whole file
            // (`SourceLayer::chunk_source`) reads the view's rows only to select and identify. One
            // that failed does: drawing the file is what clears its error.
            if !whole_read_failed(app.session.map())
                && let Some(k) = app.map.key.as_mut()
                && (Key { sources: k.sources, ..key }) == *k
            {
                k.sources = key.sources;
            }
        }
        let awaiting = awaits_rows(app.session.map(), &turned_view);
        let reading = app.map.key != Some(key) && awaiting;
        // A frame still being drawn of what the map showed before another change to it (a
        // selection switched while the last one draws, the last read landing) is stopped: it hands
        // back at its next check, and the next one starts then rather than after the whole frame.
        if contents_off && app.map.tilt_settle.key().is_some_and(|k| superseded(k, key, reading)) {
            app.map.tilt_settle.cancel();
        }
        // Layers drawn from the rows read for the view (a database's) read side by side, and each
        // read that lands is drawn: the first frame waits a moment for them, so that quick ones are
        // drawn together. Not longer: the rest of the map has new ground to show too. The moment is
        // over for the change's later reads, until none of them is on its way.
        app.map.stream_waiting = false;
        if !awaiting {
            app.map.stream_wait = None;
        } else if reading && off_thread && has_frame && !app.map.tilt_settle.busy() {
            let change = (key.rev, key.cam, key.size);
            let since = app.map.stream_wait.filter(|(of, _)| *of == change).map_or(time, |(_, at)| at);
            app.map.stream_wait = Some((change, since));
            let left = STREAM_WAIT_S - (time - since);
            if left > 0.0 {
                app.map.stream_waiting = true;
                ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(left + 0.01));
            }
        }
        if app.map.key != Some(key) && !app.map.tilt_settle.busy() && !app.map.stream_waiting {
            let backend = if gpu_ok { rustgis_engine::render::Backend::GpuLive } else { rustgis_engine::render::Backend::Cpu };
            let upload = gpu_upload(app, gpu_ok);
            app.map.tilt_settle.start_prepared(ui.ctx(), key, app.session.map().clone(), turned_view, backend, upload);
            // A worker the system refused wakes no frame: the next draws it here.
            if (flat_settle || turned_off || gpu_trying) && app.map.tilt_settle.failed(key) {
                ui.ctx().request_repaint();
            }
        }
        // A turned or tilted scene follows a camera that jumped (a zoom box, a bookmark) while
        // the worker makes the scene for it, as it does while the map moves.
        if turned_off
            && app.map.key != Some(key)
            && let (Some(gf), Some(rs)) = (&app.map.gpu_frame, &app.map.render_state)
            && gf.camera() != cam
        {
            gf.set_camera(&rs.queue, &cam);
        }
        let shown = (app.map.texture.is_some() || app.map.gpu_frame.is_some())
            && app.map.key.is_some_and(|k| same_view(Key { draft: false, ..k }, key));
        if !shown {
            let (drape_key, tiles) = drape_state(app);
            if globe_view {
                app.map.gpu_frame = None;
                draped = app.map.drape.prepare(ui.ctx(), app.session.map_mut(), drape_key, tiles, w, h, ppp, time);
            } else if tilted {
                tilt_draped =
                    app.map.tilt_drape.prepare_with(ui.ctx(), app.session.map_mut(), drape_key, tiles, w, h, ppp, time, first_off_frame);
            } else if app.map.preview_attempt != Some(key)
                && !reprojects
                // The last frame, shifted, stands in while the worker draws or waits for a
                // streamed read; if it couldn't, a preview.
                && !((flat_settle || turned_off || contents_off) && (app.map.tilt_settle.busy() || app.map.stream_waiting))
                && !(keep_frame && (app.map.tilt_settle.busy() || app.map.stream_waiting))
            {
                // A kept frame waits for the exact one; if that couldn't be drawn, a preview.
                // Where the worker can't draw a change, a small preview shows it at once while the
                // exact frame follows. Even a failed preview is attempted only once per key.
                app.map.preview_attempt = Some(key);
                let preview_ppp = f64::from(ppp.min(0.75)).min((524_288.0 / (w * h)).sqrt());
                let view = View { width: w, height: h, pixels_per_point: preview_ppp, camera: cam, sky: true };
                // A coarse preview never takes a label lock before the exact settled frame arrives.
                let rendered = keeping_unlocked(app.session.map_mut(), true, |map| rustgis_engine::render::render(map, &view));
                if let Some(r) = rendered {
                    app.map.gpu_frame = None;
                    // With the reads the preview took in as it drew (`Layer::sync_source`).
                    let shown = shown_layers(&app.session);
                    show_frame(app, ui.ctx(), r, &view, (w, h), Key { draft: true, shown, ..key }, time, false);
                }
            }
        }
    }
    // At rest, a turned map's drape is kept up to date off the UI thread: the next turn starts
    // on it.
    // (Not while an animation plays: the view moves every frame, past any drape drawn.)
    if turned && !moving && app.ws.playing.is_none() {
        let (drape_key, tiles) = drape_state(app);
        app.map.tilt_drape.warm(ui.ctx(), app.session.map_mut(), drape_key, tiles, w, h, ppp, time);
    }
    // The first drape of a tilt being drawn off the UI thread while moving, none yet to show: the
    // last frame stands in (as it is, filling the view) until it lands, rather than the view drawn
    // here. Only while moving (at rest `settling` already owns the exact frame, and animation
    // playback renders synchronously).
    let drape_pending = tilted && moving && !tilt_draped && app.map.tilt_drape.pending();
    let interacting = moving && (!globe_view || draped) && (!tilted || tilt_draped);
    if (globe_view || tilted) && moving {
        // Wake up once the motion has settled, for the full-resolution frame.
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
    }
    if globe_view && !moving && app.map.key.is_some_and(|k| k.draft) {
        ui.ctx().request_repaint();
    }
    // A frame drawn off the UI thread while the flat map moves (see `motion_off` below) is shown
    // as it lands, while the map still moves: the camera has moved on since, so it is shifted and
    // scaled like the frame it replaces. Once the map rests or changes it is stopped and dropped:
    // the exact frame follows.
    // A worker's frame that came back on the CPU because the GPU declined its turned or tilted
    // view: the frame shown now is that one, and the next decides again whether to try the GPU.
    let mut declined_now = false;
    if (flat_settle || turned_off) && interacting && !app.map.motion_dropped {
        if let Some((k, done)) = app.map.motion_frame.take() {
            app.session.map_mut().adopt_caches(&done.map);
            if k.map == key.map
                && k.rev == key.rev
                && k.size == key.size
                && done.archives.current([&done.map])
                && let Some(r) = done.rendered
            {
                app.map.render_ms = done.ms;
                app.map.motion_cost = full_cost(done.ms as f64, &done.view, (w, h), ppp);
                match r {
                    rustgis_engine::render::RenderOutput::Cpu(r) => {
                        if gpu_ok && (done.view.camera.bearing != 0.0 || done.view.camera.pitch != 0.0) {
                            app.map.gpu_turn_declined = Some(declined_at(k.rev, &done.view.camera));
                            declined_now = true;
                            ui.ctx().request_repaint();
                        }
                        app.map.gpu_frame = None;
                        show_frame(app, ui.ctx(), r, &done.view, (w, h), k, time, false);
                        owe_lock(app, ui.ctx());
                    }
                    rustgis_engine::render::RenderOutput::Gpu(scene) => {
                        // The map came back (panned away and back) inside the scene on screen
                        // while this one was drawn for where it had gone: the one that still
                        // holds the view stays, rather than one with features left out of it.
                        let keep = app.map.gpu_frame.as_ref().is_some_and(|f| !f.has_images && f.fits(&cam))
                            && scene_covers(app.map.tex_camera, cam, w, h)
                            && !scene_covers(done.view.camera, cam, w, h);
                        // A scene over the device's limits: drawn on the CPU, on the worker too.
                        if !keep {
                            if show_gpu_frame(app, scene, uploaded(done.prepared), &done.view, k, time) {
                                owe_lock(app, ui.ctx());
                            } else {
                                app.map.motion_frame.start(ui.ctx(), Key { draft: true, ..k }, done.map, done.view);
                            }
                        }
                    }
                }
            }
        }
    } else if let Some((_, done)) = app.map.motion_frame.take() {
        // Its caches, but not its label lock: it isn't shown (#4607).
        app.session.map_mut().adopt_caches(&done.map);
        app.map.motion_dropped = false;
    } else if app.map.motion_frame.busy() {
        app.map.motion_frame.cancel();
        app.map.motion_dropped = true;
    } else {
        app.map.motion_dropped = false;
    }
    // GPU fast path: during pan/zoom (or a camera animation) with an all-GPU scene (no CPU
    // image runs — rasters and tiles don't re-project), only the camera changes, so rewrite
    // the per-draw uniforms instead of re-tessellating. `key` and `tex_camera` stay at the
    // last full render: the scene's contents (extent culling, the 0.35 px decimation, label
    // placement) are baked for that camera, so once the motion settles the still-stale key
    // makes the branch below do one full re-render. The meshes reach half a view past each
    // side (`GPU_CULL_MARGIN`); zooming out or panning further would show gaps where features
    // were left out, so then the branch below re-renders mid-motion instead.
    let stale = app.map.key != Some(key);
    // Image runs (tiles, rasters, CPU effects) move as one cached picture on a north-up
    // flat map. Re-uploading them every frame is much slower than shifting the GPU callback,
    // just as the CPU texture is shifted below. Turned/tilted scenes still re-project.
    let gpu_picture = gpu_ok && cam.bearing == 0.0 && cam.pitch == 0.0 && app.map.gpu_frame.as_ref().is_some_and(|f| f.has_images);
    // An asynchronous tiled preview is a CPU texture until its GPU scene arrives.
    let texture_motion = !gpu_ok || gpu_picture || (tiled_flat && app.map.gpu_frame.is_none());
    let has_picture = app.map.texture.is_some() || gpu_picture;
    let cam_only = app.map.key.is_some_and(|k| (Key { cam: k.cam, ..key }) == k);
    // Or only the camera and the streamed layers' rows: a read that landed as the map moves (at one
    // revision nothing else changes) is drawn off the UI thread while the scene moves on.
    let data_behind = (off_thread || turned_off)
        && interacting
        && !cam_only
        && app.map.key.is_some_and(|k| (Key { cam: k.cam, sources: k.sources, shown: k.shown, ..key }) == k);
    let mut fast_engaged = false;
    if stale
        && gpu_ok
        && (interacting || app.ws.playing.is_some())
        && (cam_only || data_behind)
        && scene_covers(app.map.tex_camera, cam, w, h)
        && let (Some(gf), Some(rs)) = (&app.map.gpu_frame, &app.map.render_state)
        && !gf.has_images
        && gf.fits(&cam)
        // Tiles zoomed in past their own zoom blur, and zoomed out (no mipmaps) shimmer: the
        // tiles for the new zoom are placed, as often as a stretched CPU frame is sharpened below.
        && !(gf.has_tiles
            && !(app.map.tex_camera.res / MOTION_STRETCH..=app.map.tex_camera.res * TILE_SHRINK).contains(&cam.res)
            && time - app.map.last_render >= motion_gap(app.map.motion_cost))
    {
        gf.set_camera(&rs.queue, &cam);
        fast_engaged = true;
    }
    let stale = app.map.key != Some(key);
    // While the flat map moves on the CPU its last frame is shifted and scaled, until that no
    // longer covers the view (zooming out, panning past its edge) or stretches it noticeably
    // (zooming in). Then a frame is drawn mid-motion: for a gap, over 1.5 times the width and
    // height, so the next steps are covered too (as MapLibre keeps showing the tiles around the
    // view); when stretched, at the view. They are drawn at full resolution, as QGIS draws its
    // previews, unless that would take too long (see `motion_resolution`); sharpening ones are
    // spaced out by how long they take, so the motion between them stays smooth.
    // Turning the map isn't a shift and a scale: each step is drawn.
    // Nor is moving a tilted map (its perspective changes).
    // The tilted map's drape stands in for both.
    let turning =
        !globe_view && !tilt_draped && (app.map.tex_camera.bearing != cam.bearing || app.map.tex_camera.pitch != cam.pitch || tilted);
    let motion = (stale && interacting && texture_motion && !globe_view && !tilted && !turning && has_picture)
        .then(|| {
            let r = tex_rect(app, cam, rect, false);
            let stretch = r.width() as f64 / app.map.tex_size.0.max(1.0);
            let full = app.map.motion_cost;
            let since = time - app.map.last_render;
            // Drawn on this thread (the browser, a tiled map, a worker refused), a frame stops the
            // window for as long as it takes: see `inline_frame_due`.
            let inline = !flat_settle;
            let (vw, vh, k) = if !r.expand(0.5).contains_rect(rect) {
                // A gap is filled at once: off the UI thread, or by a quick frame on it.
                let area = GAP_SPAN * GAP_SPAN;
                let k = motion_resolution(full, area);
                if inline && !inline_frame_due(full * area * k * k, since) {
                    return None;
                }
                (w * GAP_SPAN, h * GAP_SPAN, k)
            } else {
                let k = motion_resolution(full, 1.0);
                // Tile pictures still to draw are drawn as a stretched frame is sharpened.
                if (stretch <= MOTION_STRETCH && !app.map.filling)
                    || since < motion_gap(full * k * k)
                    || (inline && full * k * k > MOTION_HOLD_MS)
                {
                    return None;
                }
                (w, h, k)
            };
            Some((vw, vh, ppp * k as f32))
        })
        .flatten();
    let (vw, vh, vppp) = motion.unwrap_or((w, h, render_ppp));
    // A frame a flat, north-up map needs while it moves is drawn off the UI thread too (#1750),
    // like its exact frame once it rests (`flat_settle`): a gap to fill (zooming out, panning past
    // the frame's edge), a stretched frame to sharpen (zooming in), or a GPU scene the view has
    // outgrown (zooming out past the margin its meshes were collected for). Drawn here, each one
    // stopped the window for as long as it took: zooming out of a detailed layer, which needs one
    // every few steps, stalled again and again while zooming in and panning stayed smooth.
    // Meanwhile the frame on screen keeps moving with the camera (the map's background shows in
    // a gap), and the new one is swapped in when it lands. One frame is drawn at a time; a frame
    // the worker can't draw (the system refused its thread, the renderer panicked) and a GPU
    // scene that can't follow the camera are drawn here, as before. The browser has one thread.
    let gpu_vector = gpu_ok && !texture_motion;
    let mut motion_off = false;
    if stale
        && (!fast_engaged || data_behind)
        && ((flat_settle && !turning) || turned_off)
        && interacting
        && !hold
        && !app.map.motion_dropped
        // The frame that just came back was declined by the GPU: a new GPU job now would only be
        // declined again and thrown away.
        && !declined_now
        && (motion.is_some() || gpu_vector)
        // The scene on screen follows the camera while its successor is drawn.
        && (!gpu_vector
            || ((cam_only || data_behind) && app.map.gpu_frame.as_ref().is_some_and(|f| !f.has_images && f.follows(&cam))))
    {
        let mut job = Key { draft: motion.is_some(), ..key };
        if !app.map.motion_frame.busy() {
            let view = View { width: vw, height: vh, pixels_per_point: vppp as f64, camera: cam, sky: true };
            // As at rest: the reads are this thread's to take in.
            rustgis_engine::render::sync_view(app.session.map_mut(), &view);
            job.shown = shown_layers(&app.session);
            if fast_engaged && app.map.key.is_some_and(|k| k.shown == job.shown) && !whole_read_failed(app.session.map()) {
                // What landed changed nothing drawn, and the scene still holds the view.
                if let Some(k) = app.map.key.as_mut() {
                    k.sources = key.sources;
                }
            } else {
                let backend = if gpu_ok { rustgis_engine::render::Backend::GpuLive } else { rustgis_engine::render::Backend::Cpu };
                let upload = gpu_upload(app, gpu_ok);
                app.map.motion_frame.start_prepared(ui.ctx(), job, app.session.map().clone(), view, backend, upload);
            }
        }
        motion_off = !app.map.motion_frame.failed(job);
        if motion_off
            && gpu_vector
            && let (Some(gf), Some(rs)) = (&app.map.gpu_frame, &app.map.render_state)
        {
            gf.set_camera(&rs.queue, &cam);
        }
    }
    // A change the worker draws, made while the map still counts as moving (just after a wheel
    // zoom), waits for it to rest rather than drawing the map here, where the frame on screen
    // follows the camera meanwhile: shifted and scaled as a picture, or a scene that still holds
    // the view (moved to the camera below). A scene that doesn't is drawn here as before.
    let defer_moving =
        contents_off && moving && motion.is_none() && !turning && if gpu_vector { scene_holds(app, cam, w, h) } else { has_picture };
    // While moving on a tilted view, a pending first drape or a revision change whose drape still
    // shows an earlier revision keeps capture readiness false until resolved, without blocking
    // same-revision in-motion drape captures.
    let tilted_change_waiting = tilted && moving && (drape_pending || app.map.key.is_some_and(|k| k.rev != key.rev));
    app.map.change_waiting = stale && !fast_engaged && (defer_moving || tilted_change_waiting);
    if stale
        && !fast_engaged
        && !motion_off
        && !declined_now
        && !settling
        && !hold
        && !defer_moving
        && !draped
        && !tilt_draped
        && !drape_pending
        && (motion.is_some()
            || (gpu_ok && !texture_motion)
            || turning
            || !interacting
            || !has_picture
            || app.map.key.is_some_and(|k| k.rev != key.rev || k.size != key.size))
    {
        let t0 = web_time::Instant::now();
        let shown_before = app.map.last_render;
        let view = View { width: vw, height: vh, pixels_per_point: vppp as f64, camera: cam, sky: true };
        let unlocked = app.session.map().label_lock.is_none();
        let mut rendered_gpu = false;
        // Tile pictures already drawn stand in for missing ones mid-motion, and pictures are
        // drawn a frame's worth at a time: then the frame is a draft, drawn again.
        let mut lacks = None;
        if gpu_ok {
            if app.map.gpu_renderer.is_none()
                && let Some(rs) = &app.map.render_state
            {
                app.map.gpu_renderer = Some(std::sync::Arc::new(crate::mapgpu::GpuMapRenderer::new(rs)));
            }
            // A scene over the device's limits (huge buffers, oversized images) is declined
            // here too: the CPU block below renders the frame instead.
            let out = match (&app.map.gpu_renderer, &app.map.render_state) {
                (Some(_), Some(_)) => {
                    let (out, s) = drawing(interacting, || {
                        keeping_unlocked(app.session.map_mut(), app.map.lock_deferred, |map| {
                            rustgis_engine::render::render_backend(map, &view, rustgis_engine::render::Backend::GpuLive)
                        })
                    });
                    lacks = s;
                    out
                }
                _ => None,
            };
            // A turned or tilted view the GPU declined comes back drawn on the CPU: shown, and
            // such views stay there until the map or its data change.
            let out = match out {
                Some(rustgis_engine::render::RenderOutput::Cpu(r)) if cam.bearing != 0.0 || cam.pitch != 0.0 => {
                    app.map.gpu_turn_declined = Some(rev);
                    app.map.gpu_frame = None;
                    show_frame(app, ui.ctx(), r, &view, (w, h), key, time, false);
                    rendered_gpu = true;
                    None
                }
                other => other,
            };
            if let Some(rustgis_engine::render::RenderOutput::Gpu(scene)) = out {
                let key = Key { draft: key.draft || motion.is_some() || lacks.is_some(), ..key };
                rendered_gpu = show_gpu_frame(app, scene, None, &view, key, time);
            }
        }
        // The CPU path, unchanged — also the fallback when the GPU backend declines a frame
        // (render_backend's own compatibility guard, or a scene over the device's limits), or
        // no render state arrived yet.
        if !rendered_gpu {
            // A turned or tilted scene the GPU couldn't take (over the device's limits) isn't
            // tried again until the map changes.
            if gpu_ok && (cam.bearing != 0.0 || cam.pitch != 0.0) {
                app.map.gpu_turn_declined = Some(rev);
            }
            app.map.gpu_frame = None;
            let view = View { width: vw, height: vh, pixels_per_point: vppp as f64, camera: cam, sky: true };
            let (r, s) = drawing(interacting, || {
                keeping_unlocked(app.session.map_mut(), app.map.lock_deferred, |map| rustgis_engine::render::render(map, &view))
            });
            lacks = s;
            if let Some(r) = r {
                // Mid-motion the frame stands in for the real one, which follows once it settles.
                let key = Key { draft: key.draft || motion.is_some() || lacks.is_some(), ..key };
                show_frame(app, ui.ctx(), r, &view, (w, h), key, time, globe_view);
            }
        }
        if unlocked && app.session.map().label_lock.is_some() {
            let active = app.session.project.active_map;
            say_locked_loading_labels_for(&mut app.session, active, &view.camera, Some(vh));
        }
        if app.map.lock_deferred {
            owe_lock(app, ui.ctx());
        }
        app.map.filling = lacks == Some(Unfinished::Next);
        app.map.render_ms = t0.elapsed().as_millis() as u64;
        // Drawing it took in the reads of streamed layers that had finished (`Layer::sync_source`),
        // which changes the layers' state in the key: the frame shows that state, so its key says
        // so. Otherwise the next frame saw the key change and drew the same picture again, a
        // second full redraw after every read (12 s on a 448k-parcel layer).
        if app.map.last_render == time
            && shown_before != time
            && let Some(k) = app.map.key.as_mut()
        {
            k.shown = shown_layers(&app.session);
            if let Some((of, ..)) = app.map.lock_candidate.as_mut() {
                of.shown = k.shown;
            }
        }
        let view = View { width: vw, height: vh, pixels_per_point: vppp as f64, camera: cam, sky: true };
        app.map.motion_cost = full_cost(t0.elapsed().as_secs_f64() * 1000.0, &view, (w, h), ppp);
        if motion.is_some() {
            ui.ctx().request_repaint();
        } else if lacks == Some(Unfinished::Next) {
            // The next pictures.
            ui.ctx().request_repaint();
        } else if lacks.is_some() {
            // Once the motion has settled, for the exact frame.
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
        } else if app.map.camera_moved {
            app.session.record_extent();
            app.map.camera_moved = false;
        }
    } else if stale && !settling && !hold && !drape_pending {
        ui.ctx().request_repaint();
    }

    // Draw the (possibly shifted) map texture.
    let painter = ui.painter_at(rect);
    // Behind the (possibly shifted or shrunk) last frame: the map's own background, so zooming
    // out never shows a band of window colour around it.
    let background = app.session.map().palette().0;
    let fade = app.map.tilt_fade.filter(|_| !tilt_draped && app.map.tilt_drape.drawn()).and_then(|at| settle_fade(time - at));
    if fade.is_some() {
        ui.ctx().request_repaint();
    } else {
        app.map.tilt_fade = None;
    }
    app.map.drape_painted = tilt_draped;
    if draped {
        app.map.drape.paint(ui.ctx(), &painter, rect, app.session.map(), ppp);
    } else if globe_view {
        app.map.drape.paint_space(ui.ctx(), &painter, rect, app.session.map(), ppp);
    } else if tilt_draped || fade.is_some() {
        // On either map backend, unless the GPU was turned off (or ran out of memory): then the
        // placer and its buffers are let go and the CPU places the kept mesh.
        #[cfg(not(target_arch = "wasm32"))]
        app.map.hand_tilt_placer();
        // What a frame hands egui stays within what its buffers take (see `tilt_drape::Room`).
        let limit = app.map.render_state.as_ref().map(|rs| rs.device.limits().max_buffer_size);
        app.map.tilt_drape.set_egui_limit(limit);
        app.map.tilt_drape.paint(ui.ctx(), &painter, rect, app.session.map());
        say_tilt_left_out(app);
        // The 3D layers placed from the last view's mesh while the next is built: marked in the
        // top-right corner, below the navigation buttons where there are some, or beside them in
        // a map too short for that (a docked table above or below it).
        if app.map.tilt_drape.standing_in() && !app.map.hide_overlays {
            let down = if app.chrome.is_none() { NAVIGATION_BOTTOM + 15.0 } else { 28.0 };
            let at = if rect.min.y + down <= rect.max.y - 40.0 {
                pos2(rect.max.x - 28.0, rect.min.y + down)
            } else {
                pos2(rect.max.x - 68.0, rect.min.y + 28.0)
            };
            crate::layoutview::busy_mark(ui, at, tl!("3D layers still being drawn"));
        }
    } else {
        painter.rect_filled(rect, 0.0, c32(background));
    }
    let old = app.map.tex_camera;
    let tex_rect = tex_rect(app, cam, rect, globe_view);
    app.map.tex_rect = tex_rect;
    // A GPU scene with image runs shifts/scales as a picture during north-up navigation;
    // vector-only scenes re-project in their shaders. Both draw inside egui's wgpu pass. The GPU
    // backend only serves flat maps, so the globe's drape never meets it.
    // Not under the tilted map's drape: a flat GPU frame from before the tilt would cover it.
    // A scene that re-projects is drawn for the view's camera. One that followed a camera jump
    // (a zoom box, a bookmark) while the worker made the scene for it stayed at that camera when
    // the view came back to the one it was made for before that scene landed: then nothing above
    // is out of date, and nothing else moves it back.
    // A flat one that stands in for a change still being drawn follows the camera too, where it
    // holds the view.
    let standing_in = cam.bearing == 0.0 && cam.pitch == 0.0 && scene_holds(app, cam, w, h);
    if !tilt_draped
        && let (Some(gf), Some(rs)) = (&app.map.gpu_frame, &app.map.render_state)
        && !gf.has_images
        && gf.camera() != cam
        && (standing_in || (app.map.key == Some(key) && gf.follows(&cam)))
    {
        gf.set_camera(&rs.queue, &cam);
    }
    if let (Some(gf), Some(gr)) = (app.map.gpu_frame.as_ref().filter(|_| !tilt_draped), &app.map.gpu_renderer) {
        // A scene with pictures (or drawn for another size, a pane being dragged) is shown as a
        // picture of itself, shifted and scaled until it is drawn again.
        let picture = gpu_ok && cam.bearing == 0.0 && cam.pitch == 0.0 && (gf.has_images || gf.size != [w, h]);
        // Live tile layers, placed for this frame's camera; drawn again while tiles are uploaded.
        // In a picture, for the camera it was drawn for: the picture moves them with the rest (a
        // basemap zoomed in past what f32 holds is such a picture, under the tiles).
        let (live_frame, live_pending) = match gf.live_frame(if picture { app.map.tex_camera } else { cam }) {
            Some((mut f, pending, declined)) => {
                for error in f.tile_errors.drain(..) {
                    say_tile_error(&mut app.map.tile_errors, &mut app.session, error);
                }
                // Only from a frame of this view of the map as it is: a scene standing in for a
                // changed map, or placed for the camera or size it was drawn for, would count
                // other layers or tiles, and the kind is said once.
                if app.map.key.is_some_and(|k| (k.rev, k.map) == (key.rev, key.map)) && f.camera == cam && gf.size == [w, h] {
                    say_once(&mut app.map.tile_errors, &mut app.session, f.elevation.drain(..));
                }
                // A layer no longer drawn live (its style turned out to draw more than raster
                // tiles): the map is drawn again, as tiles arriving would draw it.
                if declined && app.map.live_rev.take().is_some() {
                    ui.ctx().request_repaint();
                }
                (Some(f), pending)
            }
            None => (None, false),
        };
        let backlog = live_frame.is_some() && gr.live_backlog.load(std::sync::atomic::Ordering::Relaxed);
        if backlog {
            ui.ctx().request_repaint();
        }
        // A scene whose tiles are all live is never drawn again for tiles arriving: whether the
        // map is still filling in is this frame's (tiles on their way, pictures to upload).
        if gf.tiles_live {
            app.map.filling = (live_pending || backlog) && !moving && app.ws.playing.is_none();
        }
        painter.add(egui_wgpu::Callback::new_paint_callback(
            rect,
            crate::mapgpu::SceneCallback {
                renderer: gr.clone(),
                buffers: gf.clone(),
                target: app.map.gpu_target.clone(),
                uv: if picture {
                    Rect::from_min_max(
                        ((rect.min - tex_rect.min) / tex_rect.size()).to_pos2(),
                        ((rect.max - tex_rect.min) / tex_rect.size()).to_pos2(),
                    )
                } else {
                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0))
                },
                live: live_frame,
                repaint: Some(ui.ctx().clone()),
            },
        ));
    } else if let Some(tex) = app.map.texture.as_ref().filter(|_| !draped && !tilt_draped) {
        let tint = fade.map_or(Color32::WHITE, |a| Color32::from_white_alpha((a * 255.0).round() as u8));
        painter.image(tex.id(), tex_rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), tint);
    }
    // Shooting stars, while space shows around the globe.
    let g = Globe::new(&cam, w, h);
    let (gx, gy) = g.center();
    // Outside the disc (an ellipse when the globe is tilted).
    let k = g.disc_height() / g.disc_radius().max(1e-9);
    let space = [(0.0, 0.0), (w, 0.0), (0.0, h), (w, h)].iter().any(|&(x, y)| (x - gx).hypot((y - gy) / k) > g.disc_radius());
    if globe_view && space && app.session.map().view.effects.stars {
        let wait = app.map.comets.paint(&painter, rect, &g, time);
        ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(wait.clamp(0.0, 60.0)));
    } else {
        app.map.comets.clear();
    }
    // Labels stay on screen while the map moves, at their own size, as MapLibre keeps them
    // (rather than vanishing until it settles): on the flat map they move with the texture,
    // spreading apart or closing up as it zooms; on the globe each follows its place on the
    // Earth, and those turned behind the horizon drop out.
    let placed = app.map.label_camera;
    let mut shown = Vec::with_capacity(app.map.labels.len());
    if globe_view && (placed.center != cam.center || placed.res != cam.res) {
        let g = Globe::new(&cam, w, h);
        let screen = |c: &Option<Coord>| c.and_then(|c| g.forward(c)).map(|(x, y)| rect.min + vec2(x as f32, y as f32));
        for (i, (l, c)) in app.map.labels.iter().zip(&app.map.label_lonlat).enumerate() {
            if let Some(at) = screen(c) {
                let feature = app.map.callout_lonlat.get(i).and_then(screen);
                shown.push((callout_from(l, at, feature), at));
            }
        }
    } else if (tilt_draped || (app.map.gpu_frame.is_some() && !app.map.label_map.is_empty())) && placed != cam {
        // On a moving tilted (or, on the GPU, turned) map each label stays on its ground, turned
        // with it; under the sky (a tilted map's) it drops out.
        let sky = cam.sky_y(h);
        let (fw, fh) = app.map.tex_size;
        let at = |x: f32, y: f32| {
            let m = placed.try_to_map(f64::from(x), f64::from(y), fw, fh)?;
            cam.try_to_screen(m, w, h).map(|(x, y)| (x as f32, y as f32))
        };
        let turns = placed.bearing != cam.bearing || placed.pitch != cam.pitch;
        let screen = |m: &Option<Coord>| m.and_then(|m| cam.try_to_screen(m, w, h)).map(|(x, y)| rect.min + vec2(x as f32, y as f32));
        for (i, (l, m)) in app.map.labels.iter().zip(&app.map.label_map).enumerate() {
            if let Some(pos) = screen(m).filter(|p| sky.is_none_or(|sky| f64::from(p.y - rect.min.y) > sky)) {
                let moved = turns.then(|| {
                    let mut l = l.clone();
                    rustgis_engine::render::turn_label(&mut l, &at);
                    l
                });
                let feature = app.map.callout_map.get(i).and_then(screen);
                let label = match &moved {
                    Some(l) => std::borrow::Cow::Owned(callout_from(l, pos, feature).into_owned()),
                    None => callout_from(l, pos, feature),
                };
                shown.push((label, pos));
            }
        }
    } else {
        let s = if globe_view { 1.0 } else { (old.res / cam.res) as f32 };
        for l in &app.map.labels {
            let at = tex_rect.min + vec2(l.x, l.y) * s;
            // A callout's feature moves with the map, its text's end with the text.
            let feature = l.collide.callout.filter(|_| s != 1.0).map(|c| tex_rect.min + vec2(l.x + c[0], l.y + c[1]) * s);
            shown.push((callout_from(l, at, feature), at));
        }
    }
    draw_labels(&painter, shown.iter().map(|(l, at)| (&**l, *at)));
}

/// What a drape of the map shows besides the view (see `DrapeKey`), and the tiles come so far (0
/// for a map that fetches none): a change of either draws it again.
fn drape_state(app: &RustGisApp) -> (crate::globe_drape::DrapeKey, u64) {
    let key = crate::globe_drape::DrapeKey::new(app.session.revision, rustgis_engine::map::source::generation());
    let tiles = if fetches_tiles(app.session.map()) { rustgis_engine::render::rustgis_tiles::cache::generation() } else { 0 };
    (key, tiles)
}

/// Whether the map draws from web tiles (its tile layers, or elevation tiles for its terrain), or
/// draws cast shadows worked out off the frame: tiles or shadows arriving (both move the tile
/// cache's generation) draw it again.
fn fetches_tiles(m: &rustgis_engine::map::Map) -> bool {
    !m.tiles.is_empty()
        || m.view.terrain.as_ref().is_some_and(|t| matches!(t.source, rustgis_engine::map::view::TerrainSource::Tiles { .. }))
        || reads_in_place(m)
        || casts_shadows(m)
}

/// Whether a visible raster layer of the map is drawn with cast shadows, which land after the
/// frame that asks for them (see `RasterLayer::cast_shadows`).
fn casts_shadows(m: &rustgis_engine::map::Map) -> bool {
    m.layers.iter().any(|l| l.visible && l.raster.as_ref().is_some_and(|r| r.casts_shadows()))
}

/// Whether the map has raster layers read in place: the part in view arrives a tile at a time,
/// through the tile cache, and the map is drawn again as it does.
fn reads_in_place(m: &rustgis_engine::map::Map) -> bool {
    m.layers.iter().any(|l| l.raster.as_ref().is_some_and(|r| r.reads_in_place()))
}

/// What a turned or tilted view the GPU declined is held at (`gpu_turn_declined`): the map's
/// revision and the camera's zoom level, what the decline depends on.
fn declined_at(revision: u64, cam: &Camera) -> (u64, i32) {
    (revision, (cam.res.max(1e-9).log2().round()) as i32)
}

/// The GPU scene buffers a worker uploaded for its frame (see [`gpu_upload`]), if it did.
fn uploaded(prepared: Option<crate::tilt_settle::Prepared>) -> Option<crate::mapgpu::SceneBuffers> {
    prepared.and_then(|p| p.downcast::<crate::mapgpu::SceneBuffers>().ok()).map(|b| *b)
}

/// What uploads a finished frame's GPU scene on the worker that drew it (`None` for a CPU frame,
/// a scene over the device's limits, or a map not drawn on the GPU: `gpu`). Uploading a detailed
/// scene's meshes takes tens of milliseconds: on the UI thread that stopped the window each time
/// a frame landed (#1750).
fn gpu_upload(
    app: &mut RustGisApp,
    gpu: bool,
) -> impl FnOnce(&crate::tilt_settle::Done) -> Option<crate::tilt_settle::Prepared> + Send + 'static {
    let gpu = app.map.render_state.as_ref().filter(|_| gpu).map(|rs| {
        let r = app.map.gpu_renderer.get_or_insert_with(|| std::sync::Arc::new(crate::mapgpu::GpuMapRenderer::new(rs)));
        (rs.device.clone(), rs.queue.clone(), r.clone())
    });
    move |done| {
        let (device, queue, r) = gpu?;
        let Some(rustgis_engine::render::RenderOutput::Gpu(scene)) = &done.rendered else { return None };
        let v = &done.view;
        let bufs =
            crate::mapgpu::SceneBuffers::from_scene(&device, &queue, &r, scene, v.camera, [v.width, v.height], v.pixels_per_point as f32)?;
        Some(Box::new(bufs) as crate::tilt_settle::Prepared)
    }
}

/// Shows a GPU scene drawn for `view` as the map, with its labels, credits and tile errors:
/// from `prepared`, its buffers already uploaded (see [`gpu_upload`]), else uploading them here.
/// False when the scene is over the device's limits, or the map has left the GPU: the caller
/// draws the frame on the CPU.
fn show_gpu_frame(
    app: &mut RustGisApp,
    scene: rustgis_engine::render::gpu_scene::GpuScene,
    prepared: Option<crate::mapgpu::SceneBuffers>,
    view: &View,
    key: Key,
    time: f64,
) -> bool {
    // A scene a worker finished after the map left the graphics card (it ran out of memory,
    // #1777) isn't shown: the caller draws it on the CPU, and no GPU renderer comes back.
    if !app.map.gpu_enabled {
        return false;
    }
    let Some(rs) = &app.map.render_state else { return false };
    let r = app.map.gpu_renderer.get_or_insert_with(|| std::sync::Arc::new(crate::mapgpu::GpuMapRenderer::new(rs)));
    let cam = view.camera;
    let bufs = match prepared {
        Some(bufs) => bufs,
        None => {
            let Some(bufs) = crate::mapgpu::SceneBuffers::from_scene(
                &rs.device,
                &rs.queue,
                r,
                &scene,
                cam,
                [view.width, view.height],
                view.pixels_per_point as f32,
            ) else {
                return false;
            };
            bufs
        }
    };
    app.map.live_rev = bufs.tiles_live.then_some(key.rev);
    app.map.gpu_frame = Some(std::sync::Arc::new(bufs));
    apply_gpu_frame(app, scene, view, key, time);
    true
}

/// Installs the labels, credits and key of a GPU frame once its buffers are ready, clearing any
/// CPU [`MapView::lock_candidate`] from the frame it replaced (#5115).
fn apply_gpu_frame(app: &mut RustGisApp, scene: rustgis_engine::render::gpu_scene::GpuScene, view: &View, key: Key, time: f64) {
    let cam = view.camera;
    app.map.lock_candidate = None;
    app.map.labels = scene.labels;
    app.map.labels.splice(0..0, scene.unplaced);
    app.map.label_lonlat.clear();
    // Where its labels stand: a turn starting from a north-up frame is draped too (on the CPU,
    // when the GPU doesn't turn the map), and they stay on their ground through it.
    app.map.callout_lonlat.clear();
    let to_map = |x: f32, y: f32| cam.try_to_map(x as f64, y as f64, view.width, view.height);
    app.map.label_map = app.map.labels.iter().map(|l| to_map(l.x, l.y)).collect();
    app.map.callout_map = app.map.labels.iter().map(|l| l.collide.callout.and_then(|c| to_map(l.x + c[0], l.y + c[1]))).collect();
    app.map.label_camera = cam;
    app.map.attribution = scene.attribution;
    app.map.last_render = time;
    for e in scene.tile_errors {
        say_tile_error(&mut app.map.tile_errors, &mut app.session, e);
    }
    say_approximations(app);
    app.map.tex_camera = cam;
    app.map.tex_size = (view.width, view.height);
    app.map.key = Some(key);
}

/// Shows a frame the CPU drew for `view` (of a `w × h` map view) as the map's texture, with its
/// labels, credits and tile errors.
fn show_frame(
    app: &mut RustGisApp,
    ctx: &egui::Context,
    mut r: Rendered,
    view: &View,
    (w, h): (f64, f64),
    key: Key,
    time: f64,
    globe_view: bool,
) {
    let cam = view.camera;
    let display = app.session.map().label_display;
    app.map.lock_candidate =
        r.take_lock_candidate().filter(|_| !key.draft && !app.map.lock_deferred && !display.locked).map(|c| (key, display, c));
    let size = [r.pixmap.width() as usize, r.pixmap.height() as usize];
    let img = egui::ColorImage::from_rgba_premultiplied(size, r.pixmap.data());
    match &mut app.map.texture {
        Some(tex) => tex.set(img, egui::TextureOptions::LINEAR),
        None => app.map.texture = Some(ctx.load_texture("map", img, egui::TextureOptions::LINEAR)),
    }
    // A globe drawn roughly mid-motion keeps the last labels, which it would re-place
    // differently every frame.
    if !(globe_view && key.draft) {
        app.map.labels = r.labels;
        app.map.labels.splice(0..0, r.unplaced);
        (app.map.label_lonlat, app.map.callout_lonlat) = match globe_view {
            true => {
                let g = Globe::new(&cam, w, h);
                let at = |x: f32, y: f32| g.inverse(x as f64, y as f64);
                (
                    app.map.labels.iter().map(|l| at(l.x, l.y)).collect(),
                    app.map.labels.iter().map(|l| l.collide.callout.and_then(|c| at(l.x + c[0], l.y + c[1]))).collect(),
                )
            }
            false => (Vec::new(), Vec::new()),
        };
        // Where its labels stand while its drape moves (a north-up frame's too: a turn starting
        // from it is draped).
        (app.map.label_map, app.map.callout_map) = match !globe_view {
            true => {
                let to_map = |x: f32, y: f32| cam.try_to_map(x as f64, y as f64, view.width, view.height);
                (
                    app.map.labels.iter().map(|l| to_map(l.x, l.y)).collect(),
                    app.map.labels.iter().map(|l| l.collide.callout.and_then(|c| to_map(l.x + c[0], l.y + c[1]))).collect(),
                )
            }
            false => (Vec::new(), Vec::new()),
        };
        app.map.label_camera = cam;
    }
    app.map.attribution = r.attribution;
    app.map.last_render = time;
    for e in r.tile_errors {
        say_tile_error(&mut app.map.tile_errors, &mut app.session, e);
    }
    say_approximations(app);
    app.map.tex_camera = cam;
    app.map.tex_size = (view.width, view.height);
    app.map.key = Some(key);
}

/// Says a tile layer's error ("{layer}: {why}", its kinds joined by "; ") once a project for each
/// layer and kind of error, each kind a notice of its own: the count of tiles in the view a kind
/// may carry ("12 tiles left out: …") changes with every pan or zoom, so it is said under its kind
/// ([`rustgis_engine::render::tile_error_kind`]), with the count it had then, rather than again for each new count.
/// Another kind of error, or another layer's, is said all the same. `said` is the map view's
/// [`MapView::tile_errors`].
pub(crate) fn say_tile_error(said: &mut std::collections::HashSet<String>, session: &mut rustgis_engine::Session, error: String) {
    for (key, notice) in rustgis_engine::render::tile_error_notices(session.map(), &error) {
        if said.insert(key) {
            session.notify(notice, true);
        }
    }
}

/// Says, once a project each, what the map view's frames drew otherwise than their layers ask
/// (a dashed line drawn solid, a fill left off a block diagram's walls, see
/// [`rustgis_engine::render::take_approximations`]), each kind with the count it had when first
/// seen: read after each frame it shows, with what its workers' frames handed over.
fn say_approximations(app: &mut RustGisApp) {
    let relays = [&app.map.tilt_settle.relay, &app.map.motion_frame.relay, &app.map.tilt_drape.relay];
    let said = rustgis_engine::render::take_approximations(&relays);
    say_once(&mut app.map.tile_errors, &mut app.session, said);
}

/// Says each notice of a kind not said in this project yet; `said` is the map view's
/// [`MapView::tile_errors`].
fn say_once(
    said: &mut std::collections::HashSet<String>,
    session: &mut rustgis_engine::Session,
    notices: impl IntoIterator<Item = (String, rustgis_engine::data::loss::Note)>,
) {
    for (kind, e) in notices {
        if said.insert(rustgis_engine::render::notice_key(&kind)) {
            session.say_warning(e);
        }
    }
}

/// How much wider and taller than the view a frame drawn mid-motion to fill a gap is, so the
/// next steps of zooming out or panning are covered too.
const GAP_SPAN: f64 = 1.5;

/// How long (s) the settled frame of a tilted map over terrain takes to fade in over its drape.
const SETTLE_FADE: f64 = 0.25;

/// How opaque the settled frame of a tilted map over terrain stands `since` seconds after it
/// replaced the drape, easing in over [`SETTLE_FADE`]; `None` once it has (or for no number).
fn settle_fade(since: f64) -> Option<f32> {
    let t = since / SETTLE_FADE;
    (0.0..1.0).contains(&t).then_some((t * t * (3.0 - 2.0 * t)) as f32)
}

/// How long (s) the view's size holds before the map is drawn at it again (see `hold`).
const RESIZE_SETTLE: f64 = 0.15;

/// How long (ms) a frame drawn mid-motion may take before it is drawn coarser: about two
/// 60 Hz frames, so a pan or zoom that redraws stays smooth.
const MOTION_BUDGET_MS: f64 = 32.0;

/// The share of full resolution for a frame drawn mid-motion over `area` times the view, when
/// one at full resolution over the view takes `full_ms` to draw: full resolution while that
/// fits `MOTION_BUDGET_MS`, coarser (down to half) only for maps that draw slowly.
fn motion_resolution(full_ms: f64, area: f64) -> f64 {
    let cost = full_ms * area;
    if cost.is_nan() || cost <= MOTION_BUDGET_MS {
        return 1.0;
    }
    (MOTION_BUDGET_MS / cost).sqrt().clamp(0.5, 1.0)
}

/// What a frame drawn for `view` in `ms` would have cost at full resolution over the `w × h`
/// map view: drawing grows with its pixels.
fn full_cost(ms: f64, view: &View, (w, h): (f64, f64), ppp: f32) -> f64 {
    let pixels = (view.width * view.height) / (w * h).max(1.0) * (view.pixels_per_point / f64::from(ppp).max(0.01)).powi(2);
    ms / pixels.max(0.01)
}

/// The least time (s) between frames drawn mid-motion, for frames taking `ms` to draw: quick
/// ones as often as 30 a second, slower ones further apart so the motion between them stays
/// smooth.
fn motion_gap(ms: f64) -> f64 {
    let s = ms.min(300.0) / 1000.0;
    (if ms <= 60.0 { s * 1.5 } else { s * 3.0 }).max(1.0 / 30.0)
}

/// How long (ms) a frame may take to be drawn on the UI thread while the map moves: a longer one
/// waits until the map rests, as a freeze of a quarter of a second mid-gesture is worse than the
/// map's background showing round the last frame meanwhile.
const MOTION_HOLD_MS: f64 = 250.0;

/// Whether a frame that fills a gap (zooming out, panning past the last frame's edge) is drawn
/// now on the UI thread, `since` seconds after the last frame, when it would take `ms`: a quick
/// one at once; a slower one spaced out by how long it takes (see `motion_gap`), as frames that
/// sharpen a stretched picture are; one over `MOTION_HOLD_MS` not until the map rests. Filled at
/// once whatever it took, a detailed layer's gaps stopped the window every few steps of zooming
/// out where frames aren't drawn off the UI thread (the browser, #1750), while zooming in, whose
/// frames were spaced, stayed smooth.
fn inline_frame_due(ms: f64, since: f64) -> bool {
    // An unmeasured cost (not a number) is drawn, as `motion_resolution` draws it sharp.
    ms.is_nan() || ms <= MOTION_BUDGET_MS || (ms <= MOTION_HOLD_MS && since >= motion_gap(ms))
}

/// Draws with `f`, the tile pictures the map lacks drawn at the pace of a map `moving` or not
/// (see `rustgis_tiles::Pace`); and what the frame still lacks.
fn drawing<R>(moving: bool, f: impl FnOnce() -> R) -> (R, Option<Unfinished>) {
    use rustgis_engine::render::rustgis_tiles::{Pace, paced};
    paced(if moving { Pace::Moving } else { Pace::Settling }, f)
}

/// Where the map's last frame (drawn for `tex_camera`) lies on screen for the camera `cam`.
fn tex_rect(app: &RustGisApp, cam: Camera, rect: Rect, globe_view: bool) -> Rect {
    let (w, h) = (rect.width() as f64, rect.height() as f64);
    let old = app.map.tex_camera;
    if globe_view {
        // Where the old frame's centre now is, at the new zoom.
        let (old_g, new_g) = (Globe::new(&old, w, h), Globe::new(&cam, w, h));
        let s = (new_g.radius() / old_g.radius()) as f32;
        return match new_g.forward(old.center_lonlat()) {
            Some((x, y)) if s.is_finite() => Rect::from_center_size(pos2(rect.min.x + x as f32, rect.min.y + y as f32), rect.size() * s),
            _ => rect,
        };
    }
    // A tilted or turned frame isn't shifted (its perspective or bearing moves with the camera;
    // the drape stands in while it moves): it fills the view.
    if old.pitch != 0.0 || cam.pitch != 0.0 || old.bearing != cam.bearing {
        return rect;
    }
    let (tw, th) = if app.map.tex_size.0 > 0.0 { app.map.tex_size } else { (w, h) };
    // The frame's corners where they are now (at the same bearing the frame stays upright).
    let to_screen = |x: f64, y: f64| {
        let (sx, sy) = cam.to_screen(old.to_map(x, y, tw, th), w, h);
        pos2(rect.min.x + sx as f32, rect.min.y + sy as f32)
    };
    Rect::from_min_max(to_screen(0.0, 0.0), to_screen(tw, th))
}

/// Map text laid out as the map view draws it: its font (a label class's installed `family`, as
/// [`crate::labelfonts::family`] gives it, and whether egui slants it), and a text graphic's
/// style (#535), its lines aligned in their block, slanted (egui's own slant, as the interface
/// fonts have no italic face) and letter-spaced. The one layout for drawing a label and for
/// picking or dragging a text graphic, so they agree.
fn label_job(
    text: &str,
    size: f32,
    bold: bool,
    italic: bool,
    spacing: f32,
    align: TextAlign,
    family: Option<(egui::FontFamily, bool)>,
) -> egui::text::LayoutJob {
    let (font_id, italics) = match family {
        Some((family, slanted)) => (egui::FontId::new(size * 1.33, family), slanted),
        None => (if bold { semibold(size * 1.33) } else { regular(size * 1.33) }, italic),
    };
    // Letter spacing in points, scaled as the size is.
    let format = egui::TextFormat { font_id, color: Color32::WHITE, italics, extra_letter_spacing: spacing * 1.33, ..Default::default() };
    let mut job = egui::text::LayoutJob::single_section(text.to_owned(), format);
    job.halign = match align {
        TextAlign::Left => egui::Align::LEFT,
        TextAlign::Center => egui::Align::Center,
        TextAlign::Right => egui::Align::RIGHT,
    };
    job
}

/// Where a laid-out text is drawn from so that its block sits at `at` as `anchor` says, and the
/// block's rectangle: centred or right-aligned lines start left of the galley's origin.
fn place_galley(anchor: Align2, at: Pos2, g: &egui::Galley) -> (Pos2, Rect) {
    let r = anchor.anchor_size(at, g.size());
    (r.min - g.rect.min.to_vec2(), r)
}

/// A label being moved with the Move Label tool: as it was drawn when grabbed (in the view's
/// points), what it labels, and the map and label class it is of, named then (so it lands in
/// those, whatever is reordered or shown while it moves).
struct MovingLabel {
    label: PlacedLabel,
    layer: u32,
    feature: u64,
    class: String,
    project: u64,
    map: usize,
    /// Non-owning layer and table identity when grabbed, so a reload or edit cancels the drag
    /// without holding a strong `Arc` clone or reacting to unrelated background reads (#2643).
    layer_instance: u64,
    replacement: u64,
    rows: std::sync::Weak<rustgis_engine::data::Table>,
    /// The line it slides along, when its class's labels do; whether it does now.
    along: Option<LabelledLine>,
    slides: bool,
    /// Where on its line it slid last, while it slides.
    place: Option<LinePlace>,
    /// Alt as of the last frame, and when it was let go.
    alt: bool,
    alt_off: f64,
}

/// How long after Alt is let go a label dropped still goes as if it were held (seconds).
const ALT_GRACE: f64 = 0.2;

/// A label placed along its line as it is drawn off it: level, with what its class draws with one
/// that isn't on its line.
fn level_label(app: &RustGisApp, m: &MovingLabel) -> PlacedLabel {
    let mut l = m.label.clone();
    l.angle = None;
    l.glyphs.clear();
    if let Some(layer) = app.session.map().layer(m.layer)
        && let Some(class) = layer.labels.class(&m.class)
    {
        l.collide.callout_reach = class.callout.unwrap_or(0.0);
        let factor = layer.size_factor(app.session.map().scale());
        l.background = class.background.as_ref().filter(|b| b.draws()).map(|b| b.scaled(factor));
    }
    l
}

/// The line of a label placed along it: its parts in longitude and latitude, and how far the label is
/// from it (points) and whether it curves.
struct LabelledLine {
    parts: Vec<Vec<Coord>>,
    how: (f32, bool),
    /// Its runs on the screen as a drag last had them ([`LabelledLine::look`]), and the view they are for.
    runs: Vec<Vec<(f64, f64)>>,
    seen: Option<(Camera, Projection, egui::Vec2)>,
}

/// The line of a label placed along it. None for any other label.
fn labelled_line(app: &RustGisApp, layer: u32, feature: u64, class: &str) -> Option<LabelledLine> {
    let map = app.session.map();
    let layer = map.layer(layer)?;
    let class = layer.labels.class(class).filter(|c| c.placement.along_line())?;
    let row = layer.dataset.features.rows().find(|f| f.id() == feature)?;
    let held = row.geometry()?;
    let shape = layer.dataset.geometry_to_lonlat(&held).ok()?;
    let Geometry::Line(parts) = shape.into_owned() else { return None };
    let curved = class.placement == rustgis_engine::map::LabelPlacement::Curved;
    Some(LabelledLine { parts, how: (class.line_offset * 1.33 * layer.size_factor(map.scale()), curved), runs: Vec::new(), seen: None })
}

impl LabelledLine {
    /// Makes its runs on the screen as they are now, unless the map is viewed as when they were last made:
    /// a line of many vertices takes too long to put on the screen on every frame of a drag.
    fn look(&mut self, app: &RustGisApp, rect: Rect) {
        let map = app.session.map();
        let view = (map.camera, map.projection.clone(), rect.size());
        if self.seen.as_ref() != Some(&view) {
            self.runs = self.on_screen(app, rect);
            self.seen = Some(view);
        }
    }

    /// Where label `m`, kept on it, is on `runs` ([`LabelledLine::on_screen`]).
    fn place_of(&self, app: &RustGisApp, rect: Rect, runs: &[Vec<(f64, f64)>], m: &MovedLabel) -> Option<OnLine> {
        let screen = |c: Coord| lonlat_to_screen(app, rect, c).map(|p| p - rect.min).map(|p| (f64::from(p.x), f64::from(p.y)));
        let way = || rustgis_engine::render::way_on_screen(&self.parts, m, screen);
        let at = screen(Coord::new(m.at[0], m.at[1]))?;
        let seen: rustgis_engine::render::Seen<'_> = &|part| part_on_screen(app, rect, part);
        rustgis_engine::render::leg_in_sight(&self.parts, runs, at, m.line?.along, uneven(app).then_some(seen), way)
    }

    /// The longitude and latitude at `point` of its runs on the screen, where they run `way`, and the share
    /// of the whole line there.
    fn on_ground(&self, app: &RustGisApp, rect: Rect, point: (f64, f64), way: (f64, f64), along: f64) -> Option<(Coord, f64)> {
        let ground = |x: f64, y: f64| screen_to_lonlat(app, rect, rect.min + vec2(x as f32, y as f32));
        let mut at = ground(point.0, point.1)?;
        let mut ahead = ground(point.0 + way.0, point.1 + way.1).unwrap_or(at);
        // (The globe gives both within ±180, wherever the line has them.)
        if let Some(turn) = rustgis_engine::render::turn_to_line(&self.parts, at) {
            at.x += turn;
            ahead.x += 360.0 * ((at.x - ahead.x) / 360.0).round();
        }
        // (At a projection's edge, rounding can put it on the map's other side: then it is just short of the edge.)
        if matches!(app.session.map().projection, Projection::Custom(_)) {
            let there = |d: f64| {
                let (x, y) = (point.0 + d * way.0, point.1 + d * way.1);
                let c = ground(x, y)?;
                let c = Coord::new(c.x + rustgis_engine::render::turn_to_line(&self.parts, c).unwrap_or(0.0), c.y);
                let drawn = lonlat_to_screen(app, rect, c)? - rect.min;
                ((drawn - vec2(x as f32, y as f32)).length() < 1.0).then_some(c)
            };
            at = [0.0, -0.01, 0.01].into_iter().find_map(there).unwrap_or(at);
        }
        let seen: rustgis_engine::render::Seen<'_> = &|part| part_on_screen(app, rect, part);
        let share = rustgis_engine::render::share_on_ground(&self.parts, at, ahead, along, uneven(app).then_some(seen));
        Some((at, share.unwrap_or(along)))
    }

    /// Its runs as the map shows them ([`part_on_screen`]).
    fn on_screen(&self, app: &RustGisApp, rect: Rect) -> Vec<Vec<(f64, f64)>> {
        self.parts.iter().flat_map(|part| part_on_screen(app, rect, part)).collect()
    }
}

/// Whether the map, by the way it is viewed, shows some of a line's length and not the rest, or some of it
/// longer: a globe or a tilted map. (A projection may do so too: that isn't counted, nor as labels are drawn.)
fn uneven(app: &RustGisApp) -> bool {
    let map = app.session.map();
    map.projection == Projection::Globe || map.camera.pitch > 0.0
}

/// The runs of a line's part as the map shows them (from the view's corner), cut where they go out of sight:
/// over the globe's edge, behind a tilted view's camera, or at a projection's edge.
fn part_on_screen(app: &RustGisApp, rect: Rect, part: &[Coord]) -> Vec<Vec<(f64, f64)>> {
    if let Some(g) = &globe(app, rect) {
        return rustgis_engine::render::globe_line_on_screen(g, part);
    }
    let map = app.session.map();
    let (w, h) = (f64::from(rect.width()), f64::from(rect.height()));
    let see = |c: Coord| map.camera.try_to_screen(c, w, h).filter(|(x, y)| x.is_finite() && y.is_finite());
    let mut runs = Vec::new();
    // (Cut as the map cuts what it draws; a place the projection can't show is NaN.)
    let Geometry::Line(pieces) = map.flat().project(&Geometry::Line(vec![part.to_vec()])) else { return runs };
    for run in pieces.iter().flat_map(|piece| piece.split(|c| c.x.is_nan())) {
        let (mut on, mut last): (Vec<(f64, f64)>, Option<(Coord, bool)>) = (Vec::new(), None);
        for c in run.iter().copied() {
            let at = see(c);
            match last {
                Some((was, false)) if at.is_some() => on.extend(last_in_sight(c, was, see)),
                Some((was, true)) if at.is_none() => {
                    on.extend(last_in_sight(was, c, see));
                    runs.push(std::mem::take(&mut on));
                }
                _ => {}
            }
            on.extend(at);
            last = Some((c, at.is_some()));
        }
        runs.push(on);
    }
    runs
}

/// Where the straight line from `near`, which `see` gives a place on the screen, to `far`, which it
/// doesn't, goes out of sight.
fn last_in_sight(near: Coord, far: Coord, see: impl Fn(Coord) -> Option<(f64, f64)>) -> Option<(f64, f64)> {
    let at = |t: f64| Coord::new(near.x + t * (far.x - near.x), near.y + t * (far.y - near.y));
    let (mut seen, mut unseen) = (0.0, 1.0);
    for _ in 0..40 {
        let t = (seen + unseen) / 2.0;
        if see(at(t)).is_some() { seen = t } else { unseen = t }
    }
    see(at(seen))
}

/// The arrow keys, in the order their owners are listed.
const ARROWS: [egui::Key; 4] = [egui::Key::ArrowLeft, egui::Key::ArrowRight, egui::Key::ArrowUp, egui::Key::ArrowDown];

/// Whether two ends of a line's parts on the screen meet, to within rounding.
fn ends_meet(a: (f64, f64), b: (f64, f64)) -> bool {
    (b.0 - a.0).hypot(b.1 - a.1) < 0.01
}

/// Whether an arrow's step from `here` to `on` is no jump: along one of the line's parts, or to one joined to it near
/// the label, straight or by other parts there, such as a spur where the two meet. `reach`: the longest step.
fn joined(parts: &[Vec<(f64, f64)>], here: &OnLine, on: &OnLine, reach: f64) -> bool {
    if on.part == here.part {
        return true;
    }
    let Some((from, to)) = parts.get(here.part).zip(parts.get(on.part)) else { return false };
    let apart = |a: (f64, f64), b: (f64, f64)| (b.0 - a.0).hypot(b.1 - a.1);
    let ends = |part: &Vec<(f64, f64)>| [part.first().copied(), part.last().copied()].into_iter().flatten();
    // The other parts' ends near the label, by squares as wide as ends that meet can be apart: a line may have
    // thousands there, zoomed far out.
    let square = |p: (f64, f64)| ((p.0 / 0.01).floor() as i64, (p.1 / 0.01).floor() as i64);
    let mut left: std::collections::HashMap<(i64, i64), Vec<((f64, f64), usize)>> = Default::default();
    for (i, part) in parts.iter().enumerate().filter(|(i, _)| *i != here.part && *i != on.part) {
        for end in ends(part).filter(|end| apart(here.point, *end) < 2.0 * reach + 0.01) {
            left.entry(square(end)).or_default().push((end, i));
        }
    }
    let close = apart(here.point, on.point) <= reach;
    let mut joints: Vec<(f64, f64)> = ends(from).collect();
    while let Some(joint) = joints.pop() {
        let near = apart(here.point, joint);
        if near > 2.0 * reach {
            continue;
        }
        if ends(to).any(|end| ends_meet(end, joint)) && (close || near.max(apart(joint, on.point)) <= reach) {
            return true;
        }
        // Each end met leads on to its part's ends, once.
        let (x, y) = square(joint);
        for at in (-1..=1).flat_map(|i| (-1..=1).map(move |j| (x.saturating_add(i), y.saturating_add(j)))) {
            let Some(there) = left.get_mut(&at) else { continue };
            there.retain(|&(end, i)| {
                let met = ends_meet(end, joint);
                if met {
                    joints.extend(parts.get(i).into_iter().flat_map(ends));
                }
                !met
            });
        }
    }
    false
}

/// The arrow keys, with the Move Label tool: the label last slid, while it is in view, moves a quarter
/// of its text's height along its line, the way of the arrow. Whether the arrows are its: the map
/// then stays. `owns` says which of `ARROWS` are the map's, as [`crate::inuse::held_in`] has them.
fn nudge_label(app: &mut RustGisApp, ui: &Ui, rect: Rect, owns: [bool; 4]) -> bool {
    let mine = |key| ARROWS.iter().zip(owns).any(|(k, own)| own && *k == key);
    if !ui.input(|i| i.modifiers.is_none() && ARROWS.iter().any(|k| mine(*k) && (i.key_down(*k) || i.key_pressed(*k)))) {
        return false;
    }
    let (Tool::MoveLabel, Some((on, layer, feature, class))) = (app.session.tool, app.map.slid_label.clone()) else { return false };
    if on != (app.session.opened, app.session.map().instance_id()) {
        return false;
    }
    let drawn = |(l, id, c)| (l, id) == (layer, feature) && label_class_name(app, l, c).is_some_and(|c| c == class);
    // (Drawn before the last change, the labels name their classes by the places those had then.)
    if app.map.key.is_some_and(|key| key.rev == app.session.revision) {
        let Some(l) = app.map.labels.iter().find(|l| l.collide.source.is_some_and(drawn)) else { return false };
        let shown = app.map.label_camera == app.session.map().camera && rect.contains(rect.min + vec2(l.x, l.y));
        (app.map.slid_size, app.map.slid_shown) = (l.size, shown);
    }
    let (size, shown) = (app.map.slid_size, app.map.slid_shown);
    let of = app.session.map().layer(layer).and_then(|l| l.labels.class(&class)).filter(|c| c.slide && c.placement.along_line());
    let Some((kept, line)) = of.and_then(|c| c.moved_label(feature)).and_then(|m| Some((*m, m.line?))) else { return false };
    // (Off its line, it may be in view where its place on that isn't.)
    if lonlat_to_screen(app, rect, Coord::new(kept.at[0], kept.at[1])).is_none_or(|p| !shown && !rect.contains(p)) {
        return false;
    }
    let pressed = |key| mine(key) && ui.input(|i| i.key_pressed(key));
    let way = |less, more| f64::from(i8::from(pressed(more)) - i8::from(pressed(less)));
    let (dx, dy) = (way(egui::Key::ArrowLeft, egui::Key::ArrowRight), way(egui::Key::ArrowUp, egui::Key::ArrowDown));
    if (dx, dy) == (0.0, 0.0) {
        return true;
    }
    // (Its row is looked for only as a key goes down or repeats, not on every frame one is held.)
    let Some(labelled) = labelled_line(app, layer, feature, &class) else { return false };
    let parts = labelled.on_screen(app, rect);
    let length: f64 = parts.iter().flat_map(|p| p.iter().zip(p.iter().skip(1))).map(|(a, b)| (b.0 - a.0).hypot(b.1 - a.1)).sum();
    let step = f64::from(size) * 1.33 / 4.0;
    // Round a loop's start; any other line's label stops at its ends.
    let looped = matches!(parts.as_slice(), [part] if part.first().zip(part.last()).is_some_and(|(a, b)| ends_meet(*a, *b)));
    let there = |share: f64| share_on_line(&parts, if looped && !(0.0..=1.0).contains(&share) { share.rem_euclid(1.0) } else { share });
    let Some(here) = labelled.place_of(app, rect, &parts, &kept) else { return true };
    // How far the arrow's way each step takes it: none over a gap between the line's parts.
    let gain = |on: OnLine| {
        let (east, south) = (on.point.0 - here.point.0, on.point.1 - here.point.1);
        joined(&parts, &here, &on, step * 1.01).then_some((east * dx + south * dy, on))
    };
    let steps = [-step, step].into_iter().filter_map(|d| gain(there(here.share + d / length)?));
    // An arrow square to the line, or past where it turns back, moves it neither way.
    let Some((_, on)) = steps.filter(|s| s.0 > 1e-3 * step).max_by(|a, b| a.0.total_cmp(&b.0)) else { return true };
    if let Some((to, along)) = labelled.on_ground(app, rect, on.point, on.way, on.share) {
        let p = json!({"layer": layer, "class": class, "feature": feature, "to": [to.x, to.y], "along": along, "side": line.side});
        // (Held, one step to undo, as a layout's elements are nudged.)
        let key = app.layout.nudge_key(app.session.map().instance_id(), layer, ui.input(|i| i.time));
        app.session.merge_undo(format!("{key} label {feature} {class}"));
        let _ = app.run_said("labels.move", p);
    }
    true
}

/// The layer's label drawn at a point of the map view (relative to it as `rect` is), topmost first:
/// what the Move Label tool grabs, as it is drawn now. Labels not of a layer's features aren't;
/// nor any while a moving globe or tilted map draws them from where they were placed.
fn label_at(app: &RustGisApp, rect: Rect, p: Pos2) -> Option<PlacedLabel> {
    label_at_where(app, rect, p, |_| true)
}

/// The topmost moved label under the pointer, even beneath one never moved (Show all labels).
fn pinned_label_at(app: &RustGisApp, rect: Rect, p: Pos2) -> Option<PlacedLabel> {
    label_at_where(app, rect, p, |l| l.collide.pinned)
}

/// The topmost label under the pointer that `keep` accepts.
fn label_at_where(app: &RustGisApp, rect: Rect, p: Pos2, keep: impl Fn(&PlacedLabel) -> bool) -> Option<PlacedLabel> {
    if app.map.key.is_none_or(|key| key.rev != app.session.revision || key.sources != rustgis_engine::map::source::generation()) {
        return None;
    }
    label_at_displayed(app, rect, p, keep)
}

/// The topmost displayed label under the pointer that `keep` accepts, regardless of whether a
/// newer revision is currently settling on a worker.
fn label_at_displayed(app: &RustGisApp, rect: Rect, p: Pos2, keep: impl Fn(&PlacedLabel) -> bool) -> Option<PlacedLabel> {
    let cam = app.session.map().camera;
    let placed = app.map.label_camera;
    // A flat map moving draws the labels placed last with its frame: shifted, and spread apart
    // or closed up as it zooms (as `main_view` does).
    let (shift, s) = if placed == cam {
        (app.map.tex_rect.min - rect.min, 1.0)
    } else if app.session.map().projection != Projection::Globe && placed.pitch == 0.0 && cam.pitch == 0.0 && placed.bearing == cam.bearing
    {
        (app.map.tex_rect.min - rect.min, (app.map.tex_camera.res / cam.res) as f32)
    } else {
        return None;
    };
    if !(s.is_finite() && s > 0.0) {
        return None;
    }
    let at = p - rect.min;
    app.map.labels.iter().rev().filter(|l| l.collide.source.is_some() && !l.text.is_empty() && keep(l)).find_map(|l| {
        let mut l = l.clone();
        // Where it is drawn now: its text at its own size, its callout's feature where it is.
        (l.x, l.y) = (shift.x + l.x * s, shift.y + l.y * s);
        l.collide.callout_anchor = l.collide.callout_anchor.map(|[ax, ay]| [ax * s, ay * s]);
        l.collide.callout = l.collide.callout.map(|[x0, y0, x1, y1]| [x0 * s, y0 * s, x1, y1]);
        let e = rustgis_engine::render::label_extent(&l)?;
        let r = Rect::from_min_max(pos2(e[0], e[1]), pos2(e[2], e[3])).expand(3.0);
        r.contains(pos2(at.x, at.y)).then_some(l)
    })
}

/// A label drawn at `at` while the map moves, its callout's line starting at its feature where
/// that now is (none: as it was placed).
fn callout_from(l: &PlacedLabel, at: Pos2, feature: Option<Pos2>) -> std::borrow::Cow<'_, PlacedLabel> {
    match (l.collide.callout, feature) {
        (Some([_, _, x1, y1]), Some(f)) => {
            let mut l = l.clone();
            l.collide.callout = Some([f.x - at.x, f.y - at.y, x1, y1]);
            std::borrow::Cow::Owned(l)
        }
        _ => std::borrow::Cow::Borrowed(l),
    }
}

/// A label moved by `d` (points): its text there, its feature where it was, and its callout's line
/// from the feature to the text when its class has callouts, with its underline.
fn moved_label(l: &PlacedLabel, d: egui::Vec2) -> PlacedLabel {
    let mut m = l.clone();
    m.x += d.x;
    m.y += d.y;
    m.collide.callout_anchor = l.collide.callout_anchor.map(|[ax, ay]| [ax - d.x, ay - d.y]);
    [m.collide.callout, m.collide.underline] = rustgis_engine::render::callout_to(&m);
    m
}

/// The name of a layer's label class by its place in the labeling order.
fn label_class_name(app: &RustGisApp, layer: u32, class: u32) -> Option<String> {
    app.session.map().layer(layer)?.labels.in_order().nth(class as usize).map(|c| c.name.clone())
}

/// Paints labels, each at its place: every callout's line first, so none is drawn over another
/// label's text (#4528).
fn draw_labels<'a>(p: &egui::Painter, labels: impl Iterator<Item = (&'a PlacedLabel, Pos2)> + Clone) {
    labels.clone().for_each(|(l, at)| draw_callout(p, l, at));
    labels.for_each(|(l, at)| draw_label_text(p, l, at));
}

/// Paints a label (a moved one's preview), keeping its callout below its text.
fn draw_label(p: &egui::Painter, l: &PlacedLabel, at: Pos2) {
    draw_callout(p, l, at);
    draw_label_text(p, l, at);
}

/// Paints a label's callout's line, from its feature to the text, with the dot it starts at on a
/// polygon's and its name's underline (their halo under them, so they show over the map).
fn draw_callout(p: &egui::Painter, l: &PlacedLabel, at: Pos2) {
    if let Some([x0, y0, x1, y1]) = l.collide.callout {
        let ends = [at + vec2(x0, y0), at + vec2(x1, y1)];
        let under = l.collide.underline.map(|[x0, y0, x1, y1]| [at + vec2(x0, y0), at + vec2(x1, y1)]);
        let inks = l.halo.map(|h| (h, 1.0)).into_iter().chain([(l.color, 0.0)]);
        for (c, round) in inks {
            let c = crate::theme::c32(c);
            for line in std::iter::once(ends).chain(under) {
                p.line_segment(line, Stroke::new(rustgis_engine::render::CALLOUT_WIDTH + 2.0 * round, c));
            }
            if l.collide.callout_dot {
                p.circle_filled(ends[0], rustgis_engine::render::CALLOUT_DOT + round, c);
            }
        }
    }
}

/// Paints a label but for its callout's line, curved glyph halos below ink.
fn draw_label_text(p: &egui::Painter, l: &PlacedLabel, at: Pos2) {
    // Curved along a line: each character turned into its place, every character's halo first,
    // so none covers the letter before it.
    if !l.glyphs.is_empty() {
        let inks: &[(bool, bool)] = if l.halo.is_some() { &[(true, false), (false, true)] } else { &[(false, true)] };
        // (The label without its characters, copied for each: not the characters each time.)
        let base = PlacedLabel { text: String::new(), align: 0.0, glyphs: Vec::new(), ..l.clone() };
        for &(halo, text) in inks {
            for g in &l.glyphs {
                let one = PlacedLabel { text: g.text.clone(), angle: Some(g.angle), ..base.clone() };
                draw_label_ink(p, &one, at + vec2(g.dx, g.dy), halo, text);
            }
        }
        return;
    }
    draw_label_ink(p, l, at, true, true);
}

/// The UI draws in its interface font until a named face is actually installed in egui. This
/// decision uses only readiness, never font-file reads or the renderer's parsed face cache.
fn fallback_bold_width(bold: bool, named_ready: bool, px: f32) -> f32 {
    use rustgis_engine::render::fonts;
    if bold && !named_ready && fonts::bold_is_synthetic() { fonts::bold_thickening(px) } else { 0.0 }
}

/// Draws a label (not a curved one) at `at`: its halo when `halo`, its text when `text`.
fn draw_label_ink(p: &egui::Painter, l: &PlacedLabel, at: Pos2, halo: bool, text: bool) {
    let family = crate::labelfonts::family(p.ctx(), l.font, l.bold, l.italic);
    // Bold with no heavier face to draw it in: drawn again a little to its right, as exports do.
    // (In the interface fonts: those of a named family not loaded yet too.)
    let thick = fallback_bold_width(l.bold, family.is_some(), l.size * 1.33);
    let angle = l.angle.filter(|a| a.is_finite() && a.abs() > 1e-3);
    let shift = angle.map_or(vec2(thick, 0.0), |a| vec2(thick * a.cos(), thick * a.sin()));
    let strikes = std::iter::once(egui::Vec2::ZERO).chain((thick > 0.0).then_some(shift));
    let galley = p.layout_job(label_job(&l.text, l.size, l.bold, l.italic, l.spacing, l.line_align, family));
    // Text set beside an icon is lined up by its edge, with egui's own measure of its width.
    let anchor = if l.align < -0.25 {
        Align2::LEFT_CENTER
    } else if l.align > 0.25 {
        Align2::RIGHT_CENTER
    } else {
        Align2::CENTER_CENTER
    };
    // A label turned with the map (along a street): turned about its centre, at `at`.
    if let Some(angle) = angle {
        let (pos, r) = place_galley(Align2::CENTER_CENTER, at, &galley);
        if halo {
            draw_background(p, l, r, angle);
        }
        let shape = |offset: egui::Vec2, color: Color32| {
            egui::epaint::TextShape::new(pos + offset, galley.clone(), color)
                .with_override_text_color(color)
                .with_angle_and_anchor(angle, Align2::CENTER_CENTER)
        };
        if let Some(h) = l.halo.filter(|h| halo && h.a() > 0) {
            let (offsets, hc) = halo_coats(l, h);
            for offset in offsets {
                for s in strikes.clone() {
                    p.add(shape(offset + s, hc));
                }
            }
        }
        if text {
            for s in strikes {
                p.add(shape(s, c32(l.color)));
            }
        }
        return;
    }
    let (pos, r) = place_galley(anchor, at, &galley);
    if halo {
        draw_background(p, l, r, 0.0);
    }
    // A selected text graphic: framed as laid out, under the text.
    if l.framed {
        let cyan = c32(rustgis_engine::render::SELECTION);
        p.rect(r.expand(3.0), 0.0, cyan.gamma_multiply(40.0 / 255.0), Stroke::new(2.0, cyan), egui::StrokeKind::Outside);
    }
    if let Some(h) = l.halo.filter(|h| halo && h.a() > 0) {
        let (offsets, hc) = halo_coats(l, h);
        for offset in offsets {
            for s in strikes.clone() {
                p.galley_with_override_text_color(pos + offset + s, galley.clone(), hc);
            }
        }
    }
    if text {
        for s in strikes {
            p.galley_with_override_text_color(pos + s, galley.clone(), c32(l.color));
        }
    }
}

/// Draws a label's background behind its text laid out in `text` (points), turned by `angle`
/// (radians, clockwise) about the text's centre: the rectangle grown by its padding, its corners
/// rounded, filled and outlined.
fn draw_background(p: &egui::Painter, l: &PlacedLabel, text: Rect, angle: f32) {
    if !l.glyphs.is_empty() {
        return;
    }
    let Some(b) = l.background.as_ref().filter(|b| b.draws()) else { return };
    let r = text.expand2(vec2(b.padding[0], b.padding[1]) * 1.33);
    let points = background_outline(r, b.radius * 1.33, angle);
    if points.len() < 3 {
        return;
    }
    let fill = b.fill.map_or(Color32::TRANSPARENT, c32);
    let stroke = match b.stroke {
        Some(c) if b.stroke_width > 0.0 => Stroke::new(b.stroke_width * 1.33, c32(c)),
        _ => Stroke::NONE,
    };
    p.add(egui::Shape::convex_polygon(points, fill, stroke));
}

/// A rectangle's outline with its corners rounded by `radius` (at most half its shorter side),
/// turned by `angle` about its centre: the corners as a few points each.
fn background_outline(r: Rect, radius: f32, angle: f32) -> Vec<Pos2> {
    if !(r.is_finite() && r.width() > 0.0 && r.height() > 0.0) {
        return Vec::new();
    }
    let radius = if radius.is_finite() { radius.clamp(0.0, r.width().min(r.height()) / 2.0) } else { 0.0 };
    let steps = if radius > 0.0 { 4 } else { 0 };
    // Each corner's centre and the angle its arc starts at, clockwise from the top left.
    let corners = [
        (pos2(r.min.x + radius, r.min.y + radius), std::f32::consts::PI),
        (pos2(r.max.x - radius, r.min.y + radius), -std::f32::consts::FRAC_PI_2),
        (pos2(r.max.x - radius, r.max.y - radius), 0.0),
        (pos2(r.min.x + radius, r.max.y - radius), std::f32::consts::FRAC_PI_2),
    ];
    let (sin, cos) = angle.sin_cos();
    let c = r.center();
    let turn = |q: Pos2| {
        let d = q - c;
        pos2(c.x + d.x * cos - d.y * sin, c.y + d.x * sin + d.y * cos)
    };
    let mut out = Vec::with_capacity(4 * (steps + 1));
    for (centre, start) in corners {
        for i in 0..=steps {
            let a = start + std::f32::consts::FRAC_PI_2 * i as f32 / steps.max(1) as f32;
            out.push(turn(centre + vec2(a.cos(), a.sin()) * radius));
        }
    }
    out
}

/// The most copies of a label's text a halo of its own width is drawn with.
const MAX_HALO_COATS: usize = 64;

/// Where a label's halo of colour `h` is drawn round its text (points), and in what colour each
/// copy: a thin ring, or for a halo of its own width rings about 1.5 points apart out to that
/// width (1.33 × in screen points, as the text's size), copies about a point apart round each
/// (at most [`MAX_HALO_COATS`] in all, shared among the rings by their length), in a see-through
/// colour shared among the rings. A halo of a few points (QGIS's usual buffer) is solid with few
/// copies; a very wide one is approximated, and a see-through one is about one coat (copies
/// overlap near the letters, so it is a little darker there): an export draws both exactly.
fn halo_coats(l: &PlacedLabel, h: rustgis_engine::map::Rgba) -> (Vec<egui::Vec2>, Color32) {
    let Some(width) = l.halo_width else {
        let ring = [(-1.0, 0.0), (1.0, 0.0), (0.0, -1.0), (0.0, 1.0), (-0.8, -0.8), (0.8, 0.8), (-0.8, 0.8), (0.8, -0.8)];
        return (ring.into_iter().map(|(x, y)| vec2(x, y)).collect(), c32(h));
    };
    let reach = rustgis_engine::render::halo_reach(width) * 1.33;
    // No width, or one that isn't a number: no halo.
    if reach.is_nan() || reach <= 0.0 {
        return (Vec::new(), c32(h));
    }
    let rings = ((reach / 1.5).ceil() as usize).clamp(1, 6);
    let step = reach / rings as f32;
    // Ring i (outermost first) has radius reach - i·step; copies go to each by its length.
    let radii: Vec<f32> = (0..rings).map(|i| reach - i as f32 * step).collect();
    let total: f32 = radii.iter().sum();
    let mut out = Vec::new();
    for r in radii {
        // A copy about a point apart round the ring, within its share of the budget (rounded down,
        // so the copies stay within it; the innermost of at most six rings still gets three).
        let share = ((MAX_HALO_COATS as f32 * r / total).floor() as usize).max(3);
        let n = ((std::f32::consts::TAU * r).ceil() as usize).clamp(3, share);
        out.extend((0..n).map(|k| {
            let (sin, cos) = (std::f32::consts::TAU * k as f32 / n as f32).sin_cos();
            vec2(r * cos, r * sin)
        }));
    }
    // About one copy of each ring covers a pixel of the halo.
    let a = f32::from(h.a()) / 255.0;
    let each = if a < 1.0 { 1.0 - (1.0 - a).powf(1.0 / rings as f32) } else { 1.0 };
    (out, c32(h.with_alpha((each * 255.0).round() as u8)))
}

/// The globe as seen in this view, when the map is a globe.
fn globe(app: &RustGisApp, rect: Rect) -> Option<Globe> {
    let m = app.session.map();
    (m.projection == Projection::Globe).then(|| Globe::new(&m.camera, rect.width() as f64, rect.height() as f64))
}

/// The longitude/latitude under a screen point (`None` off the globe).
pub(crate) fn screen_to_lonlat(app: &RustGisApp, rect: Rect, p: Pos2) -> Option<Coord> {
    let (w, h) = (rect.width() as f64, rect.height() as f64);
    let (x, y) = ((p.x - rect.min.x) as f64, (p.y - rect.min.y) as f64);
    match globe(app, rect) {
        Some(g) => g.inverse(x, y),
        // Nothing under the sky of a tilted map.
        None => app.session.map().to_lonlat(app.session.map().camera.try_to_map(x, y, w, h)?),
    }
}

/// The screen point of a longitude/latitude (`None` behind the globe).
pub(crate) fn lonlat_to_screen(app: &RustGisApp, rect: Rect, c: Coord) -> Option<Pos2> {
    let (w, h) = (rect.width() as f64, rect.height() as f64);
    let (x, y) = match globe(app, rect) {
        Some(g) => g.forward(c)?,
        None => app.session.map().camera.try_to_screen(app.session.map().to_map(c)?, w, h)?,
    };
    Some(pos2(rect.min.x + x as f32, rect.min.y + y as f32))
}

/// The parts of a graphic's shape as the map shows them on the screen, each its points and whether
/// it closes: the rings of a polygon, the parts of a line, the places of a point. A place the map
/// doesn't show (behind the globe) is left out; a shape with a place that can't be given in
/// longitude/latitude is left out whole (not grabbed, no preview), as the move would be refused;
/// so is one across the edge of a world a projection draws once.
///
/// A line or a ring with a place the map doesn't show (behind the globe) is cut there into the runs
/// of places that are shown, each its own open line: no edge is made across what is hidden, and a ring
/// with a place hidden isn't closed (its inside isn't grabbed). On the globe the places of any shape
/// are joined by straight edges between its vertices, where the map bends a long edge along the globe,
/// so the grab and the preview have a chord there. A picture is the upright rectangle between two
/// opposite corners of its extent, as the map draws it, whatever the map's turn.
fn shape_on_screen(
    app: &RustGisApp,
    rect: Rect,
    ds: &rustgis_engine::data::Dataset,
    row: usize,
    g: &rustgis_engine::data::Geometry,
) -> Vec<(Vec<Pos2>, bool)> {
    use rustgis_engine::data::{Dataset, Geometry};
    // In longitude/latitude as the map shows it (the layer may hold another system), as for a text.
    let Some(g) = ds.shown_conversion().ok().and_then(|to| Dataset::converted_to_lonlat(&to, g)) else {
        return Vec::new();
    };
    // On a projection that draws the world once the map draws a shape across its edge in two pieces; as
    // one ring it would be grabbed and previewed in a band across the world, and the engine refuses
    // any move of it: left out whole.
    if let rustgis_engine::map::projection::Flat::Custom(p) = app.session.map().flat()
        && let Some(edge) = p.edge()
    {
        let lo = edge.lon - 360.0;
        let outside = |cs: &[Coord]| cs.iter().any(|c| !(-1e-13..=1.0 + 1e-13).contains(&((c.x - lo) / 360.0)));
        let crosses = match &*g {
            Geometry::Point(c) => outside(std::slice::from_ref(c)),
            Geometry::MultiPoint(v) => outside(v),
            Geometry::Line(parts) => parts.iter().any(|p| outside(p)),
            Geometry::Polygon(polygons) => polygons.iter().flatten().any(|ring| outside(ring)),
        };
        if crosses {
            return Vec::new();
        }
    }
    let at = |c: &Coord| lonlat_to_screen(app, rect, *c);
    if rustgis_engine::map::graphics::kind(ds, row) == "picture" {
        // The two corners the renderer draws between (`render_frame`): the upright rectangle of a picture.
        let e = g.extent();
        let (Some(a), Some(b)) = (at(&Coord::new(e.min_x, e.max_y)), at(&Coord::new(e.max_x, e.min_y))) else {
            return Vec::new();
        };
        return vec![(vec![a, pos2(b.x, a.y), b, pos2(a.x, b.y)], true)];
    }
    match &*g {
        Geometry::Point(c) => vec![(at(c).into_iter().collect(), false)],
        Geometry::MultiPoint(v) => v.iter().map(|c| (at(c).into_iter().collect(), false)).collect(),
        Geometry::Line(parts) => parts.iter().flat_map(|p| visible_runs(p, false, at)).collect(),
        Geometry::Polygon(polygons) => polygons.iter().flatten().flat_map(|ring| visible_runs(ring, true, at)).collect(),
    }
}

/// The places of a line or ring that `at` gives a screen point for, cut into runs where one isn't
/// shown: a ring with every place shown is one closed run; with one hidden, open runs, the last
/// joined to the first when the ring's closing edge is between two shown places.
fn visible_runs(cs: &[Coord], closed: bool, at: impl Fn(&Coord) -> Option<Pos2>) -> Vec<(Vec<Pos2>, bool)> {
    let shown: Vec<Option<Pos2>> = cs.iter().map(&at).collect();
    if shown.iter().all(Option::is_some) {
        return vec![(shown.into_iter().flatten().collect(), closed)];
    }
    let mut runs: Vec<Vec<Pos2>> = vec![Vec::new()];
    for p in &shown {
        match p {
            Some(p) => {
                if let Some(run) = runs.last_mut() {
                    run.push(*p);
                }
            }
            None if runs.last().is_some_and(|r| !r.is_empty()) => runs.push(Vec::new()),
            None => {}
        }
    }
    if runs.last().is_some_and(Vec::is_empty) {
        runs.pop();
    }
    if closed && runs.len() > 1 && shown.first().is_some_and(Option::is_some) && shown.last().is_some_and(Option::is_some) {
        let last = runs.pop().unwrap_or_default();
        if let Some(first) = runs.first_mut() {
            first.splice(0..0, last);
        }
    }
    runs.into_iter().map(|r| (r, false)).collect()
}

/// How far the point `p` is from the segment `a`-`b`.
fn distance_to_segment(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let len2 = ab.length_sq();
    let t = if len2 > 0.0 { ((p - a).dot(ab) / len2).clamp(0.0, 1.0) } else { 0.0 };
    (p - (a + ab * t)).length()
}

/// Whether `p` is inside the ring, by the even-odd rule.
fn ring_contains(ring: &[Pos2], p: Pos2) -> bool {
    let mut inside = false;
    for (a, b) in ring.iter().zip(ring.iter().cycle().skip(1)) {
        if (a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x {
            inside = !inside;
        }
    }
    inside
}

/// The one row selected on the map, as (layer id, row): `None` with none selected or more than one.
/// Every layer counts, hidden or not a graphics layer too: a selection kept there is still a
/// selection, and the guide says «with nothing else selected on the map».
/// The shape grab and the check on release read the selection through this, so they agree.
fn only_selected(map: &rustgis_engine::map::Map) -> Option<(u32, usize)> {
    let mut rows = map.layers.iter().flat_map(|l| l.selection.iter().map(move |r| (l.id, *r)));
    let one = rows.next()?;
    rows.next().is_none().then_some(one)
}

/// The layer of the graphic at (`id`, `row`) when it is one the map lets be grabbed and moved: a
/// graphic of any shape but a text, on a layer that is selectable, that the map draws as it draws
/// it (not hidden, not at no opacity, not in a row a filter or the time hides, not beyond the view
/// clipping distance), as for a text.
fn grabbable_shape(app: &RustGisApp, id: u32, row: usize) -> Option<&rustgis_engine::map::Layer> {
    use rustgis_engine::map::graphics;
    let (map, scale) = (app.session.map(), app.session.scale());
    let l = map.layer(id)?;
    if !l.graphics || !l.selectable || graphics::kind(&l.dataset, row) == "text" {
        return None;
    }
    (map.draws_at(l, scale) && map.layer_opacity(l) > 0.0 && drawn_rows_in_view(map, l, scale).get(row) == Some(&true)).then_some(l)
}

/// The selected graphic of any shape but a text under the screen point `p`, as (layer id, row),
/// when it is the only row selected on the map and `grabbable_shape`: inside it (a closed shape
/// only), or within a few pixels of its outline or place.
fn shape_graphic_at(app: &RustGisApp, rect: Rect, p: Pos2) -> Option<(u32, usize)> {
    let (id, row) = only_selected(app.session.map())?;
    let l = grabbable_shape(app, id, row)?;
    let shape = l.dataset.features.geometry(row)?;
    let g: &rustgis_engine::data::Geometry = &shape;
    let parts = shape_on_screen(app, rect, &l.dataset, row, g);
    // A point has the wider reach; a line left with one place on the screen has the reach of a line.
    let (near, point_extra) = (
        6.0,
        if matches!(g, rustgis_engine::data::Geometry::Point(_) | rustgis_engine::data::Geometry::MultiPoint(_)) { 4.0 } else { 0.0 },
    );
    let on_outline = parts.iter().any(|(pts, closed)| match pts.as_slice() {
        [] => false,
        [only] => (*only - p).length() <= near + point_extra,
        _ => {
            pts.windows(2).any(|w| w.first().zip(w.get(1)).is_some_and(|(a, b)| distance_to_segment(p, *a, *b) <= near))
                || (*closed && pts.first().zip(pts.last()).is_some_and(|(a, b)| distance_to_segment(p, *b, *a) <= near))
        }
    });
    // Inside a polygon: an odd number of its rings (a hole takes it out again).
    let inside = parts.iter().filter(|(pts, closed)| *closed && ring_contains(pts, p)).count() % 2 == 1;
    (on_outline || inside).then_some((l.id, row))
}

/// The text graphic drawn on top under the screen point `p`, as (layer id, row): one whose text,
/// with its dynamic values filled in as drawn, covers the point. A layer that isn't selectable
/// (`layer.selectable`) is passed over: its texts can't be picked, so can't be edited either.
pub(crate) fn text_graphic_at(app: &RustGisApp, ctx: &egui::Context, rect: Rect, p: Pos2) -> Option<(u32, usize)> {
    use rustgis_engine::map::graphics;
    let (map, scale) = (app.session.map(), app.session.scale());
    let tokens = graphics::TokenValues::of(map, scale);
    // Only what is drawn, as render_frame draws it: the first layer on top, and in a layer the
    // last row. Fully transparent layers and rows beyond the view clipping distance are not drawn.
    map.layers.iter().filter(|l| l.graphics && l.selectable && map.draws_at(l, scale) && map.layer_opacity(l) > 0.0).find_map(|l| {
        let drawn = drawn_rows_in_view(map, l, scale);
        (0..l.dataset.features.len()).rev().filter(|r| drawn.get(*r) == Some(&true)).find_map(|row| {
            let (at, job) = text_shown(app, rect, &tokens, l, row)?;
            let size = ctx.fonts_mut(|f| f.layout_job(job).size());
            Rect::from_center_size(at, size).expand(3.0).contains(p).then_some((l.id, row))
        })
    })
}

/// The rows of a layer the map draws at `scale`: those its filter and the time keep, less those
/// entirely beyond the view clipping distance, by the renderer's own test. None of a layer whose
/// coordinates can't be given in longitude/latitude, as `Layer::projected_in` draws none.
fn drawn_rows_in_view(map: &rustgis_engine::map::Map, l: &rustgis_engine::map::Layer, scale: f64) -> Vec<bool> {
    let mut rows = l.drawn_rows(scale);
    if l.dataset.drawn_conversion().is_err() {
        rows.fill(false);
        return rows;
    }
    if let Some(d) = map.view.clip_distance
        && let Some(centre) = map.to_lonlat(map.camera.center)
    {
        rustgis_engine::map::within_view_distance(&mut rows, &l.dataset, centre, d);
    }
    rows
}

/// A text graphic and its geographic anchor, even when the view no longer shows it.
fn anchored_text(l: &rustgis_engine::map::Layer, row: usize) -> Option<(&str, Coord)> {
    let ds = &l.dataset;
    let text = rustgis_engine::map::graphics::label(ds, row)?;
    // Its place in longitude/latitude, from the layer's own coordinates, as the map shows them.
    let place = ds.features.geometry(row)?.label_point()?;
    let to_lonlat = ds.shown_conversion().ok()?;
    let place = if to_lonlat.is_identity() { place } else { to_lonlat.point(place)? };
    place.is_finite().then_some((text, place))
}

/// The destination of a released text, reporting a hidden anchor or an unmappable destination.
fn text_drop_destination(app: &mut RustGisApp, rect: Rect, anchor: Option<Coord>, origin: Pos2, end: Option<Pos2>) -> Option<Coord> {
    let (anchor, end) = anchor.zip(end)?;
    let Some(at) = lonlat_to_screen(app, rect, anchor) else {
        app.session.notify(tl!("The place grabbed went off the map; the graphic stays where it was."), true);
        return None;
    };
    // The text lands at its translated anchor, which can be across the globe's edge from the pointer.
    let to = screen_to_lonlat(app, rect, at + (end - origin));
    if to.is_none() {
        app.session.notify(tl!("No place there to move the graphic to; it stays where it was."), true);
    }
    to
}

/// A text graphic as the map shows it: the screen point its block is centred on, and its text
/// (the dynamic values filled in) laid out as [`draw_label`] lays it out, style and all.
fn text_shown(
    app: &RustGisApp,
    rect: Rect,
    tokens: &rustgis_engine::map::graphics::TokenValues,
    l: &rustgis_engine::map::Layer,
    row: usize,
) -> Option<(Pos2, egui::text::LayoutJob)> {
    use rustgis_engine::map::graphics;
    let ds = &l.dataset;
    let (label, place) = anchored_text(l, row)?;
    let text = graphics::expand(label, tokens);
    let at = lonlat_to_screen(app, rect, place)?;
    let job = label_job(
        &text,
        graphics::font_size(ds, row),
        graphics::bold(ds, row),
        graphics::italic(ds, row),
        graphics::letter_spacing(ds, row),
        graphics::align(ds, row),
        None,
    );
    Some((at, job))
}

/// Centres the map on a place as it moves along (a simulated drive), keeping the zoom; the map
/// treats it like a pan, shifting its last frame between redraws.
pub(crate) fn follow(app: &mut RustGisApp, c: Coord, time: f64) {
    let m = app.session.map_mut();
    if let Some(at) = m.to_map(c) {
        m.camera.center = at;
        app.map.last_interaction = time;
    }
}

/// Pans the flat map, or turns the globe, by a screen offset.
fn pan(app: &mut RustGisApp, dx: f64, dy: f64, w: f64, h: f64) {
    let m = app.session.map_mut();
    if m.projection == Projection::Globe {
        Globe::drag(&mut m.camera, dx, dy, w, h);
    } else {
        m.camera.pan_px(dx, dy);
    }
}

/// The same drag pans while annotating and changes the viewing angle otherwise.
fn navigation_drag(app: &mut RustGisApp, delta: egui::Vec2, w: f64, h: f64) {
    if crate::annotation::planar_navigation(app) {
        pan(app, f64::from(delta.x), f64::from(delta.y), w, h);
    } else {
        turn_by(app, f64::from(delta.x) * 0.8);
        tilt_by(app, -f64::from(delta.y) * 0.5);
    }
}

/// Turns the map or the globe by `degrees` about the view's centre.
fn turn_by(app: &mut RustGisApp, degrees: f64) {
    let cam = &mut app.session.map_mut().camera;
    let bearing = cam.bearing + degrees;
    cam.set_bearing(bearing);
}

/// Tilts the map or the globe by `degrees`.
fn tilt_by(app: &mut RustGisApp, degrees: f64) {
    if degrees != 0.0 {
        let cam = &mut app.session.map_mut().camera;
        let pitch = cam.pitch + degrees;
        cam.set_pitch(pitch);
    }
}

/// Zooms by `factor` about a screen point.
fn zoom(app: &mut RustGisApp, factor: f64, x: f64, y: f64, w: f64, h: f64) {
    let m = app.session.map_mut();
    if m.projection == Projection::Globe {
        Globe::zoom_at(&mut m.camera, factor, x, y, w, h);
    } else {
        m.camera.zoom_at(factor, x, y, w, h);
    }
}

fn selection_tool(tool: Tool) -> bool {
    matches!(tool, Tool::SelectPolygon | Tool::SelectLasso | Tool::SelectRadius)
}

fn cancel_changed_selection(app: &mut RustGisApp, rect: Rect) {
    if app.map.selection_gesture.as_ref().is_some_and(|g| {
        let map = app.session.map();
        // Polygon vertices are lon/lat and remain valid when the view moves between clicks.
        let view_bound = g.tool != Tool::SelectPolygon;
        g.tool != app.session.tool
            || g.map != app.session.project.active_map
            || g.projection != map.projection
            || (view_bound && (g.camera != map.camera || g.rect != rect))
    }) {
        app.map.cancel_sketch();
    }
}

fn begin_selection(app: &mut RustGisApp, rect: Rect) {
    if app.map.selection_gesture.is_none() {
        let map = app.session.map();
        app.map.selection_gesture = Some(SelectionGesture {
            tool: app.session.tool,
            map: app.session.project.active_map,
            camera: map.camera,
            projection: map.projection.clone(),
            rect,
        });
    }
}

fn selection_error(app: &mut RustGisApp, error: String) {
    app.map.cancel_sketch();
    app.session.notify(error, true);
}

fn invalid_selection() -> String {
    tl!("Selection outline is outside the supported map surface; draw a smaller area.").to_string()
}

fn selection_limit() -> String {
    tl!("Selection outline is too complex; draw a simpler area.").to_string()
}

fn selection_coord(app: &RustGisApp, rect: Rect, point: Pos2, flat: &Flat) -> Result<Coord, String> {
    if !rect.contains(point) {
        return Err(invalid_selection());
    }
    let coord = screen_to_lonlat(app, rect, point).ok_or_else(invalid_selection)?;
    flat.validate_selection_path(&[coord]).map_err(|_| invalid_selection())?;
    Ok(coord)
}

/// A globe's screen edges must be sampled before converting to the command's planar space.
fn append_selection_point(app: &RustGisApp, rect: Rect, points: &mut Vec<Coord>, end: Pos2) -> Result<(), String> {
    let flat = Flat::of(&app.session.map().projection);
    let start = points.last().and_then(|c| lonlat_to_screen(app, rect, *c));
    let samples = if app.session.map().projection == Projection::Globe {
        start.map_or(1, |p| ((end - p).length() / 3.0).ceil().max(1.0) as usize)
    } else {
        1
    };
    if samples > MAX_POINTS.saturating_sub(points.len()) {
        return Err(selection_limit());
    }
    for i in 1..=samples {
        let at = start.map_or(end, |p| p.lerp(end, i as f32 / samples as f32));
        let coord = selection_coord(app, rect, at, &flat)?;
        if let Some(last) = points.last() {
            flat.validate_selection_path(&[*last, coord]).map_err(|_| invalid_selection())?;
        }
        if let Some(first) = points.first() {
            flat.validate_selection_path(&[coord, *first]).map_err(|_| invalid_selection())?;
        }
        if points.last() != Some(&coord) {
            points.push(coord);
        }
    }
    Ok(())
}

fn add_selection_point(app: &mut RustGisApp, rect: Rect, point: Pos2, force: bool) -> Result<(), String> {
    let near = app.map.sketch.last().and_then(|c| lonlat_to_screen(app, rect, *c)).is_some_and(|p| (p - point).length() < 3.0);
    if near && !force {
        return selection_coord(app, rect, point, &Flat::of(&app.session.map().projection)).map(|_| ());
    }
    let mut points = std::mem::take(&mut app.map.sketch);
    let result = append_selection_point(app, rect, &mut points, point);
    app.map.sketch = points;
    result
}

fn selection_mode(ui: &Ui) -> &'static str {
    ui.input(|i| {
        if i.modifiers.shift {
            "add"
        } else if i.modifiers.ctrl || i.modifiers.command {
            "remove"
        } else {
            "new"
        }
    })
}

fn finish_area_selection(app: &mut RustGisApp, ui: &Ui, rect: Rect) {
    let mut points = std::mem::take(&mut app.map.sketch);
    let mark = app.session.notice_mark();
    let result = (|| {
        if let Some(first) = points.first().and_then(|c| lonlat_to_screen(app, rect, *c)) {
            append_selection_point(app, rect, &mut points, first)?;
        }
        Flat::of(&app.session.map().projection).validate_selection_path(&points).map_err(|_| invalid_selection())?;
        let coords: Vec<[f64; 2]> = points.iter().map(|c| [c.x, c.y]).collect();
        app.run("select.byPolygon", json!({"points": coords, "mode": selection_mode(ui)})).map(|_| ())
    })();
    app.map.cancel_sketch();
    // A failure the command said is kept with what it left; the shape's own check is said here.
    if let Err(error) = result {
        app.command_failed("select.byPolygon", &error, mark);
    }
}

/// Preserves the entered physical distance on unit changes, even while the editor is hidden.
fn sync_radius_units(app: &mut RustGisApp) {
    let imperial = app.ui.measurement_imperial;
    if imperial != app.map.radius_imperial {
        if app.map.radius_text.trim().parse::<f64>().is_ok()
            && let Ok(Some(m)) = crate::measure_units::parse_distance(&app.map.radius_text, app.map.radius_imperial)
        {
            app.map.radius_text = format!("{m} m");
        }
        app.map.radius_imperial = imperial;
    }
}

/// Keeps radius entry clear of the map's navigation controls and below dialogs.
fn radius_panel(app: &mut RustGisApp, ui: &Ui, rect: Rect) {
    let imperial = app.ui.measurement_imperial;
    egui::Area::new(egui::Id::unique("select_radius_entry"))
        .fixed_pos(pos2((rect.max.x - 260.0).max(rect.min.x + 70.0), rect.min.y + 12.0))
        .constrain_to(rect)
        .order(egui::Order::Middle)
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.horizontal(|ui| {
                    let label = ui.label(tl!("Radius"));
                    ui.add(egui::TextEdit::singleline(&mut app.map.radius_text).desired_width(120.0).hint_text(if imperial {
                        tl!("ft / mi")
                    } else {
                        tl!("m / km")
                    }))
                    .labelled_by(label.id);
                });
                ui.small(tl!("Approximate · click centre or drag"));
                if let Err(error) = crate::measure_units::parse_distance(&app.map.radius_text, imperial) {
                    ui.colored_label(crate::theme::Tokens::get(ui.ctx()).red, error);
                }
            });
        });
}

/// Handles polygon/lasso gestures and typed or dragged radius selection.
/// Clicks on the radius entry belong to its own area.
fn selection_interact(app: &mut RustGisApp, ui: &Ui, resp: &egui::Response, rect: Rect) {
    let tool = app.session.tool;
    // While a shortcut is being captured, Escape cancels the capture, not the sketch. In a text box
    // it is the box's (#5376), unless a drag is under way, which would otherwise select on release.
    let dragging = app.map.drag.is_some_and(|(_, kind)| matches!(kind, DragKind::SelectLasso | DragKind::SelectRadius));
    if !app.ui.shortcut_editor.capturing()
        && (dragging || !crate::widgets::text_box_has_escape(ui.ctx()))
        && ui.input(|i| i.key_pressed(egui::Key::Escape))
    {
        app.map.cancel_sketch();
        return;
    }
    if tool == Tool::SelectPolygon {
        if (resp.clicked() || resp.double_clicked())
            && let Some(point) = resp.interact_pointer_pos()
        {
            begin_selection(app, rect);
            let closes = app.map.sketch.len() >= 3
                && app.map.sketch.first().and_then(|c| lonlat_to_screen(app, rect, *c)).is_some_and(|first| (first - point).length() < 3.0);
            if closes {
                finish_area_selection(app, ui, rect);
            } else if let Err(error) = add_selection_point(app, rect, point, false) {
                selection_error(app, error);
            } else if resp.double_clicked() {
                finish_area_selection(app, ui, rect);
            }
        }
        return;
    }
    // A double-click's second click selects again only when its mode changed (egui's double-click
    // doesn't look at the modifiers); with the same mode it would add a second, identical step.
    // Only a radius click within the double-click delay counts, so a mode kept from an older click
    // (another tool, a refused radius) never skips one.
    let mode = selection_mode(ui);
    let now = ui.input(|i| i.time);
    // egui times a double-click from the first release to the second press; twice its delay
    // covers the second click's own length.
    let window = 2.0 * ui.ctx().options(|o| o.input_options.max_double_click_delay);
    let repeated = resp.double_clicked() && app.map.radius_click.is_some_and(|(was, at)| was == mode && now - at <= window);
    if tool == Tool::SelectRadius && resp.clicked() && !repeated && !app.map.radius_text.trim().is_empty() {
        // Kept only once the selection is sent below: a refused radius leaves none.
        app.map.radius_click = None;
        let result = (|| {
            let radius = crate::measure_units::parse_distance(&app.map.radius_text, app.ui.measurement_imperial)?;
            let Some(radius) = radius else {
                return Ok(());
            };
            if radius > 5_000_000.0 {
                return Err(tl!("Radius must be at most 5,000 km (approximate).").to_string());
            }
            let point = resp.interact_pointer_pos().ok_or_else(invalid_selection)?;
            let center = selection_coord(app, rect, point, &Flat::of(&app.session.map().projection))?;
            radius_outline(app, rect, center, radius)?;
            // The app dispatcher reports command failures; only pre-dispatch errors escape here.
            let _ = app.run("select.byRadius", json!({"lon":center.x,"lat":center.y,"radius":radius,"mode":mode}));
            app.map.radius_click = Some((mode, now));
            Ok(())
        })();
        app.map.cancel_sketch();
        if let Err(error) = result {
            app.session.notify(error, true);
        }
        return;
    }
    // The mode kept is only ever the last click's that selected by radius.
    if resp.clicked() {
        app.map.radius_click = None;
    }
    // Both drag tools consume ordinary clicks and double-clicks without identifying or zooming.
    if resp.double_clicked() {
        app.map.cancel_sketch();
        return;
    }
    if resp.drag_started_by(egui::PointerButton::Primary) {
        let origin = ui.input(|i| i.pointer.press_origin());
        app.map.cancel_sketch();
        if let Some(origin) = origin {
            begin_selection(app, rect);
            if let Err(error) = add_selection_point(app, rect, origin, true) {
                selection_error(app, error);
                return;
            }
            let kind = if tool == Tool::SelectLasso { DragKind::SelectLasso } else { DragKind::SelectRadius };
            app.map.drag = Some((origin, kind));
        }
    }
    if !app.map.drag.is_some_and(|(_, k)| matches!(k, DragKind::SelectLasso | DragKind::SelectRadius)) {
        return;
    }
    let end = resp.interact_pointer_pos().or_else(|| ui.input(|i| i.pointer.latest_pos()));
    if let Some(end) = end {
        let result = if tool == Tool::SelectLasso {
            add_selection_point(app, rect, end, resp.drag_stopped())
        } else {
            selection_coord(app, rect, end, &Flat::of(&app.session.map().projection)).map(|coord| {
                app.map.sketch.truncate(1);
                app.map.sketch.push(coord);
            })
        };
        if let Err(error) = result {
            selection_error(app, error);
            return;
        }
    }
    if resp.drag_stopped() {
        if tool == Tool::SelectLasso {
            finish_area_selection(app, ui, rect);
        } else {
            let ends = app.map.sketch.first().copied().zip(app.map.sketch.get(1).copied());
            if let Some((center, end)) = ends
                && let Some(radius) = radius_distance_m(center, end).filter(|r| *r > 0.0)
            {
                let valid = match &app.map.radius_preview {
                    Some((at, r, outline)) if *at == center && *r == radius => !outline.is_empty(),
                    _ => radius_outline(app, rect, center, radius).is_ok(),
                };
                if valid {
                    app.map.radius_text = if app.ui.measurement_imperial {
                        format!("{} ft", radius / rustgis_engine::geom::METRES_PER_FOOT)
                    } else {
                        format!("{radius} m")
                    };
                    let _ =
                        app.run("select.byRadius", json!({"lon": center.x, "lat": center.y, "radius": radius, "mode": selection_mode(ui)}));
                } else {
                    app.session.notify(invalid_selection(), true);
                }
            }
            if let Some((center, end)) = ends
                && center != end
                && radius_distance_m(center, end).is_none()
            {
                app.session.notify(invalid_selection(), true);
            }
            app.map.cancel_sketch();
        }
    }
}

fn validate_radius(app: &RustGisApp, center: Coord, radius: f64) -> Result<(), String> {
    if !radius.is_finite() || radius <= 0.0 || radius > 5_000_000.0 {
        return Err(invalid_selection());
    }
    let mut extrema = [center; 4];
    for (i, point) in extrema.iter_mut().enumerate() {
        *point = radius_boundary_point(center, radius, i as f64 * std::f64::consts::FRAC_PI_2).ok_or_else(invalid_selection)?;
    }
    Flat::of(&app.session.map().projection).validate_selection_path(&extrema).map_err(|_| invalid_selection())
}

/// Subdivision is bounded to 64 * 2^8 intervals, independently of zoom or hostile input.
fn radius_outline(app: &RustGisApp, rect: Rect, center: Coord, radius: f64) -> Result<Vec<Option<Pos2>>, String> {
    validate_radius(app, center, radius)?;
    let flat = Flat::of(&app.session.map().projection);
    let point = |angle| -> Result<(Coord, Option<Pos2>), String> {
        let coord = radius_boundary_point(center, radius, angle).ok_or_else(invalid_selection)?;
        flat.validate_selection_path(&[coord]).map_err(|_| invalid_selection())?;
        let screen = lonlat_to_screen(app, rect, coord).filter(|p| p.x.is_finite() && p.y.is_finite() && rect.contains(*p));
        Ok((coord, screen))
    };
    fn interval(
        point: &impl Fn(f64) -> Result<(Coord, Option<Pos2>), String>,
        flat: &Flat,
        a: f64,
        b: f64,
        ends: [(Coord, Option<Pos2>); 2],
        depth: u8,
        out: &mut Vec<Option<Pos2>>,
    ) -> Result<(), String> {
        let mid = point((a + b) / 2.0)?;
        let refine = match (ends[0].1, mid.1, ends[1].1) {
            (Some(p), Some(m), Some(q)) => (m - p.lerp(q, 0.5)).length() > 0.75,
            (None, None, None) => false,
            _ => true,
        };
        if refine && depth < 8 {
            interval(point, flat, a, (a + b) / 2.0, [ends[0], mid], depth + 1, out)?;
            interval(point, flat, (a + b) / 2.0, b, [mid, ends[1]], depth + 1, out)?;
        } else {
            flat.validate_selection_path(&[ends[0].0, mid.0, ends[1].0]).map_err(|_| invalid_selection())?;
            if out.len() >= MAX_POINTS {
                return Err(selection_limit());
            }
            // Never bridge an unresolved horizon/viewport break at the subdivision limit.
            out.push(if mid.1.is_some() { ends[1].1 } else { None });
        }
        Ok(())
    }
    let mut out = Vec::with_capacity(65);
    let mut start = point(0.0)?;
    out.push(start.1);
    for i in 0..64 {
        let a = i as f64 * std::f64::consts::TAU / 64.0;
        let b = (i + 1) as f64 * std::f64::consts::TAU / 64.0;
        let end = point(b)?;
        interval(&point, &flat, a, b, [start, end], 0, &mut out)?;
        start = end;
    }
    Ok(out)
}

fn selection_readout(p: &egui::Painter, rect: Rect, t: &Tokens, text: String) {
    let galley = p.layout_no_wrap(text, semibold(12.5), t.text);
    let bg = Rect::from_center_size(pos2(rect.center().x, rect.min.y + 22.0), galley.size() + vec2(24.0, 12.0));
    p.rect_filled(bg, CornerRadius::same(14), t.menu);
    p.rect_stroke(bg, CornerRadius::same(14), Stroke::new(1.0, t.border_strong), egui::StrokeKind::Inside);
    p.galley(bg.center() - galley.size() / 2.0, galley, t.text);
}

fn selection_preview(app: &mut RustGisApp, p: &egui::Painter, rect: Rect, t: &Tokens) {
    let stroke = Stroke::new(2.0, t.accent);
    if app.session.tool == Tool::SelectRadius {
        if let Some((center, end)) = app.map.sketch.first().copied().zip(app.map.sketch.get(1).copied()) {
            if let Some(radius) = radius_distance_m(center, end).filter(|r| *r > 0.0) {
                if app.map.radius_preview.as_ref().is_none_or(|(at, r, _)| *at != center || *r != radius) {
                    let outline = radius_outline(app, rect, center, radius).unwrap_or_default();
                    app.map.radius_preview = Some((center, radius, outline));
                }
                if let Some((_, _, outline)) = &app.map.radius_preview {
                    for run in outline.split(|p| p.is_none()) {
                        let run: Vec<Pos2> = run.iter().flatten().copied().collect();
                        if run.len() >= 2 {
                            p.add(egui::Shape::line(run, stroke));
                        }
                    }
                    let text = if outline.is_empty() {
                        tl!("Invalid selection outline · draw a smaller radius").to_string()
                    } else {
                        crate::i18n::fmt(
                            "Radius {distance} (approximate)",
                            &[("distance", &crate::measure_units::distance(radius, app.ui.measurement_imperial))],
                        )
                    };
                    selection_readout(p, rect, t, text);
                }
            } else if center != end {
                selection_readout(p, rect, t, tl!("Invalid selection outline · draw a smaller radius").to_string());
            }
            if let (Some(a), Some(b)) = (lonlat_to_screen(app, rect, center), lonlat_to_screen(app, rect, end)) {
                p.line_segment([a, b], stroke);
                p.circle_filled(a, 3.5, t.accent);
            }
        }
        return;
    }
    // Only polygon has a live endpoint. The lasso already retained the pointer this frame,
    // so adding it again would create a duplicate release-to-first segment.
    let live =
        (app.session.tool == Tool::SelectPolygon).then_some(app.map.pointer_lonlat).flatten().filter(|c| app.map.sketch.last() != Some(c));
    let flat = Flat::of(&app.session.map().projection);
    let last = live.or_else(|| app.map.sketch.last().copied());
    let mut valid = true;
    if let (Some(first), Some(last)) = (app.map.sketch.first(), last) {
        valid = flat.validate_selection_path(&[last, *first]).is_ok();
        if let Some(live) = live {
            valid &= app.map.sketch.last().is_none_or(|last| flat.validate_selection_path(&[*last, live]).is_ok());
        }
        // The closing screen edge (and polygon's live edge) obey the same globe guard as commit.
        if app.session.map().projection == Projection::Globe {
            for (a, b) in app.map.sketch.last().copied().zip(live).into_iter().chain(Some((last, *first))) {
                let mut edge = vec![a];
                valid &= lonlat_to_screen(app, rect, b).is_some_and(|end| {
                    append_selection_point(app, rect, &mut edge, end).is_ok()
                        && edge.len().saturating_sub(1) <= MAX_POINTS.saturating_sub(app.map.sketch.len())
                });
            }
        }
    }
    let placed = app.map.sketch.iter().copied().chain(live).map(|c| lonlat_to_screen(app, rect, c).filter(|p| rect.contains(*p)));
    let mut first = None;
    let mut previous = None;
    for at in placed {
        if let Some(at) = at {
            if first.is_none() {
                first = Some(at);
            }
            if let Some(previous) = previous {
                p.line_segment([previous, at], stroke);
            }
            if app.session.tool == Tool::SelectPolygon {
                p.circle_filled(at, 3.5, Color32::WHITE);
                p.circle_stroke(at, 3.5, stroke);
            }
        }
        previous = at;
    }
    if valid {
        if let (Some(first), Some(last)) = (first, previous) {
            p.line_segment([last, first], stroke);
        }
    } else {
        selection_readout(p, rect, t, tl!("Invalid selection outline · draw a smaller area").to_string());
    }
}

fn interact(app: &mut RustGisApp, ui: &mut Ui, resp: &egui::Response, rect: Rect) {
    let (w, h) = (rect.width() as f64, rect.height() as f64);
    let time = now(ui);
    let hover = resp.hover_pos();
    app.map.pointer_lonlat = hover.and_then(|p| screen_to_lonlat(app, rect, p));
    if let Some(c) = app.map.pointer_lonlat.filter(|c| c.is_finite()) {
        app.map.kept_lonlat = Some((c, app.session.map().instance_id(), app.session.opened));
    }
    let tool = app.session.tool;
    // A radius click's mode is for the next click of a typed-radius double-click only: any other
    // tool ends it (a click the radius branch doesn't take ends it there).
    if tool != Tool::SelectRadius {
        app.map.radius_click = None;
    }
    if resp.secondary_clicked()
        && let Some(c) = resp.interact_pointer_pos().and_then(|p| screen_to_lonlat(app, rect, p))
    {
        crate::shapeconvert::pick(app, c, ui.input(|i| i.modifiers.alt));
    }
    crate::boxedit::cancel_stale(app);
    crate::circleedit::cancel_stale(app);
    if tool == Tool::RotatedBox {
        if resp.secondary_clicked() {
            app.map.dismiss_popup();
        }
        resp.context_menu(|ui| crate::boxedit::context_menu(app, ui));
    }
    if tool == Tool::Circle {
        if resp.secondary_clicked() {
            app.map.dismiss_popup();
        }
        resp.context_menu(|ui| crate::circleedit::context_menu(app, ui));
    }
    // Selection-area tools return early below; their right-click must still open the menu.
    if resp.secondary_clicked() && !matches!(tool, Tool::RotatedBox | Tool::Circle) {
        app.map.menu_lonlat = app.map.pointer_lonlat;
        app.map.menu_text = resp.interact_pointer_pos().and_then(|p| text_graphic_at(app, ui.ctx(), rect, p));
    }
    // No menu off the Earth (a globe's corners): there is no place for it to act on.
    if !matches!(tool, Tool::RotatedBox | Tool::Circle)
        && let Some(c) = app.map.menu_lonlat
    {
        resp.context_menu(|ui| crate::mapmenu::show(app, ui, c));
    }
    cancel_changed_selection(app, rect);

    // A map tool aims with a crosshair, only over the map: the ribbon and panes keep their cursor.
    // A finished measurement keeps its points on show but waits for a new one.
    if hover.is_some() && tool != Tool::Explore && (app.map.sketch_len() == 0 || app.map.sketch_done) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
    }
    // A place for Directions waits for a click.
    if hover.is_some() && app.ui.nav.picking.is_some() && app.ui.right == Some(crate::RightPane::Directions) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
    }
    // So does a point for the NLDI.
    if hover.is_some() && crate::nldiui::wants_click(app) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
    }
    // Wheel zoom about the pointer.
    if let Some(p) = hover {
        let scroll = ui.input(|i| i.smooth_scroll_delta.y + i.zoom_delta().ln() * 300.0);
        if scroll.abs() > 0.1 {
            let f = (scroll as f64 * 0.0028).exp();
            zoom(app, f, (p.x - rect.min.x) as f64, (p.y - rect.min.y) as f64, w, h);
            app.map.last_interaction = time;
            app.map.camera_moved = true;
            app.map.dismiss_popup();
        }
    }
    // First-person navigation: W A S D walk, Q and E fly up and down.
    if app.session.map().view.first_person && !app.ui.shortcut_editor.capturing() && !ui.ctx().egui_wants_keyboard_input() {
        let (mut fw, mut rt, mut up) = (0.0, 0.0, 0.0);
        // The keys are the map's only where they went down on it: with the layout, the table or the
        // Layers pane in use, they do what they do without first-person view.
        let now = crate::inuse::pane(app);
        let on_map = |key: egui::Key| crate::inuse::held_in(app, key).unwrap_or(now) == crate::inuse::Pane::View;
        ui.input(|i| {
            // Shortcuts (Ctrl+S, Ctrl+E…) aren't steps.
            if !i.modifiers.is_none() {
                return;
            }
            // Nine steps a second, whatever the frame rate.
            let step = (f64::from(i.stable_dt) * 9.0).clamp(0.0, 1.0);
            let down = |key: egui::Key| i.key_down(key) && on_map(key);
            if down(egui::Key::W) {
                fw += step;
            }
            if down(egui::Key::S) {
                fw -= step;
            }
            if down(egui::Key::D) {
                rt += step;
            }
            if down(egui::Key::A) {
                rt -= step;
            }
            if down(egui::Key::E) {
                up += step;
            }
            if down(egui::Key::Q) {
                up -= step;
            }
        });
        if fw != 0.0 || rt != 0.0 || up != 0.0 {
            let _ = app.session.run("map.walk", &json!({"forward": fw, "right": rt, "up": up}));
            app.map.last_interaction = time;
            app.map.camera_moved = true;
            ui.ctx().request_repaint();
        }
    }
    let planar_navigation = crate::annotation::planar_navigation(app);
    // Arrow keys pan; Shift+Left and Shift+Right turn the map, Shift+Up and Shift+Down tilt it
    // (as in MapLibre). With Alt or Mod held the arrows are shortcuts (Alt+Shift+arrows move the
    // active layer in the Layers pane's outline, #836), not map moves. With the attribute table
    // in use they move its current cell, and with a layout's window in use (in the browser) its
    // element, and the map stays: held keys are read here, so the table or the layout taking the
    // key presses wouldn't stop them. Each arrow is the pane's it went down in, as it is held.
    let now = crate::inuse::pane(app);
    let map_owns =
        ARROWS.map(|key| !matches!(crate::inuse::held_in(app, key).unwrap_or(now), crate::inuse::Pane::Table | crate::inuse::Pane::Layout));
    if tool != Tool::MoveLabel {
        app.map.slid_label = None;
    }
    let keys = !ui.ctx().egui_wants_keyboard_input() && map_owns.contains(&true);
    if keys && !nudge_label(app, ui, rect, map_owns) {
        let (mut dx, mut dy, mut turn, mut tilt) = (0.0, 0.0, 0.0, 0.0);
        ui.input(|i| {
            // An arrow held down that is the map's.
            let down = |key: egui::Key| {
                let n = match key {
                    egui::Key::ArrowLeft => 0,
                    egui::Key::ArrowRight => 1,
                    egui::Key::ArrowUp => 2,
                    _ => 3,
                };
                i.key_down(key) && map_owns.get(n).copied().unwrap_or(false)
            };
            if i.modifiers.alt || i.modifiers.command {
                return;
            }
            // Ninety degrees a second, whatever the frame rate.
            let step = (f64::from(i.stable_dt) * 90.0).clamp(0.0, 15.0);
            if i.modifiers.shift && !planar_navigation {
                if down(egui::Key::ArrowLeft) {
                    turn -= step;
                }
                if down(egui::Key::ArrowRight) {
                    turn += step;
                }
                if down(egui::Key::ArrowUp) {
                    tilt += step / 2.0;
                }
                if down(egui::Key::ArrowDown) {
                    tilt -= step / 2.0;
                }
                return;
            }
            if down(egui::Key::ArrowLeft) {
                dx += 12.0;
            }
            if down(egui::Key::ArrowRight) {
                dx -= 12.0;
            }
            if down(egui::Key::ArrowUp) {
                dy += 12.0;
            }
            if down(egui::Key::ArrowDown) {
                dy -= 12.0;
            }
        });
        if dx != 0.0 || dy != 0.0 {
            pan(app, dx, dy, w, h);
            app.map.last_interaction = time;
            app.map.camera_moved = true;
        }
        if turn != 0.0 || tilt != 0.0 {
            turn_by(app, turn);
            tilt_by(app, tilt);
            app.map.last_interaction = time;
            app.map.camera_moved = true;
            ui.ctx().request_repaint();
        }
    }

    let shift = ui.input(|i| i.modifiers.shift);
    let annotation_click = app.ui.right == Some(crate::RightPane::Annotation)
        && matches!(tool, Tool::Explore | Tool::Select | Tool::CreatePoint | Tool::CreatePolygon);
    let middle = ui.input(|i| {
        i.pointer.middle_down() || ((matches!(tool, Tool::RotatedBox | Tool::Circle) || annotation_click) && i.key_down(egui::Key::Space))
    });
    let ctrl = ui.input(|i| i.modifiers.ctrl || i.modifiers.command);
    // Dragging with the right button turns the map or the globe (to the right turns it
    // clockwise) and tilts it (up tilts it further), as in MapLibre.
    if resp.dragged_by(egui::PointerButton::Secondary) {
        let d = resp.drag_delta();
        if d != egui::Vec2::ZERO {
            navigation_drag(app, d, w, h);
            app.map.camera_moved = true;
            app.map.last_interaction = time;
        }
        // The view moves under the pointer: no mark is hovered (#5794).
        if crate::analysispane::georef_set_hover(app, None) {
            ui.ctx().request_repaint();
        }
        cancel_changed_selection(app, rect);
        return;
    }
    cancel_changed_selection(app, rect);
    // Move Scan ends with what it needs (#5876); its drag ends with the button (below), Esc, egui no longer holding it, or another
    // scan's pixels (an Undo, another layer).
    crate::analysispane::georef_move_settle(app);
    if let Some((_, DragKind::MoveScan { target, layer, view, .. })) = app.map.drag
        && (ui.input(|i| i.key_pressed(egui::Key::Escape))
            || view != (app.session.map().camera, rect)
            || !(resp.dragged() || resp.drag_started() || resp.drag_stopped())
            || target != crate::analysispane::georef_drag_target(app)
            || crate::analysispane::georef_move_active(app).is_none_or(|(id, _)| id != layer))
    {
        app.map.drag = None;
    }
    // A mark's drag ends with the button (below). Esc, or egui no longer holding the drag (another tool took it), drops it.
    if let Some((_, DragKind::GeorefMark { target, .. })) = app.map.drag
        && (ui.input(|i| i.key_pressed(egui::Key::Escape))
            || !(resp.dragged() || resp.drag_started() || resp.drag_stopped())
            || target != crate::analysispane::georef_drag_target(app))
    {
        app.map.drag = None;
    }
    // The mark under the pointer is the row the Georeference table shows hovered (#5794); none while anything is dragged.
    let over = if app.map.drag.is_none() { resp.hover_pos() } else { None };
    let hit = over.and_then(|at| crate::analysispane::georef_mark_at(app, at, |c| lonlat_to_screen(app, rect, c)));
    if crate::analysispane::georef_set_hover(app, hit) {
        // The table drew before the map this frame: one more frame shows the row.
        ui.ctx().request_repaint();
    }
    if matches!(app.map.drag, Some((_, DragKind::MoveScan { .. }))) {
        ui.ctx().request_repaint();
    }
    // The pointer over the scan Move Scan is on for shows what a press would grab (#5876).
    if app.map.drag.is_none()
        && let Some(at) = resp.hover_pos()
        && let Some((_, grab, ..)) = scan_grab(app, rect, at)
    {
        ui.ctx().set_cursor_icon(match grab {
            crate::georefscan::Grab::Body => egui::CursorIcon::Grab,
            crate::georefscan::Grab::Turn => egui::CursorIcon::Crosshair,
            crate::georefscan::Grab::Corner(0 | 2) => egui::CursorIcon::ResizeNeSw,
            crate::georefscan::Grab::Corner(_) => egui::CursorIcon::ResizeNwSe,
        });
    }
    if selection_tool(tool) && !middle && !app.map.drag.is_some_and(|(_, k)| matches!(k, DragKind::Pan | DragKind::Turn)) {
        selection_interact(app, ui, resp, rect);
        return;
    }
    // Drag start.
    if resp.drag_started()
        && !ui.input(|i| i.pointer.secondary_down())
        && let Some(p) = resp.interact_pointer_pos()
    {
        let origin = ui.input(|i| i.pointer.press_origin()).unwrap_or(p);
        // The selected text, grabbed by its text, moves (#516); any other drag is as before.
        let plain_grab = matches!(tool, Tool::Explore | Tool::Select) && !middle && !shift && !ctrl;
        // A touch has no other button to pan with: a shape covering the view would hold every drag.
        let touch = ui.input(|i| i.any_touches());
        let grabbed = plain_grab
            .then(|| text_graphic_at(app, ui.ctx(), rect, origin))
            .flatten()
            .filter(|hit| crate::graphicformat::selected(app) == Some(*hit));
        // With the Move Label tool, a layer's label grabbed by its text moves; elsewhere the map pans.
        // While a flat restyle frame is settling on the worker, a pointer press on a still-displayed
        // movable label drops the drag rather than turning it into a pan; drags on empty map or
        // source-less labels still pan immediately.
        let label_pending = cfg!(not(target_arch = "wasm32"))
            && tool == Tool::MoveLabel
            && !middle
            && app.map.tilt_settle.busy()
            && app.map.key.is_some_and(|k| k.rev != app.session.revision)
            && label_at_displayed(app, rect, origin, |l| l.collide.source.is_some()).is_some();
        let label = (tool == Tool::MoveLabel && !middle && !label_pending).then(|| label_at(app, rect, origin)).flatten();
        // The selected shape, grabbed on it, moves (a text keeps its own grab above); any other drag is as before.
        // A plugin waiting for a box keeps the drag (a text is grabbed all the same).
        let shape = (grabbed.is_none() && plain_grab && !touch && !crate::pluginpanel::picks_box(app))
            .then(|| shape_graphic_at(app, rect, origin))
            .flatten()
            .and_then(|(layer, row)| Some((layer, row, screen_to_lonlat(app, rect, origin)?)));
        let kind = if let Some((layer, row)) = grabbed {
            DragKind::Text { layer, row, origin }
        } else if let Some((layer, row, from)) = shape {
            DragKind::Shape { layer, row, from, scene: (app.session.opened, app.session.map().instance_id()) }
        } else if let Some(l) = label
            && let Some((layer, feature, class)) = l.collide.source
            && let Some(class) = label_class_name(app, layer, class)
            && let Some(layer_ref) = app.session.map().layer(layer)
        {
            let (project, map) = (app.session.opened, app.session.project.active_map);
            let layer_instance = layer_ref.instance_id();
            let replacement = layer_ref.replacement_revision();
            let rows = layer_ref.dataset.features.allocation_key();
            let of = layer_ref.labels.class(&class).filter(|c| c.slide);
            // Put short or spread to fit its line, it is in full once moved.
            let mut l = l;
            if let Some(of) = of.filter(|c| c.fit == rustgis_engine::map::symbology::LabelFit::Auto && !l.glyphs.is_empty())
                && let Some(row) = layer_ref.dataset.features.rows().position(|f| f.id() == feature)
                && let Some(text) = rustgis_engine::cmd::labels::label_text(&layer_ref.dataset, of, row, app.session.map().scale())
            {
                l.text = text;
            }
            let along = of.and_then(|_| labelled_line(app, layer, feature, &class));
            // Its place as the map shows its line now, by which the drag keeps to its leg.
            let place = of.and_then(|c| c.moved_label(feature)).zip(along.as_ref()).and_then(|(m, line)| {
                let on = line.place_of(app, rect, &line.on_screen(app, rect), m)?;
                Some(LinePlace { along: on.share, side: m.line?.side })
            });
            app.map.moving_label = Some(MovingLabel {
                along,
                slides: false,
                place,
                alt: false,
                alt_off: f64::NEG_INFINITY,
                label: l,
                layer,
                feature,
                class,
                project,
                map,
                layer_instance,
                replacement,
                rows,
            });
            DragKind::Label { origin }
        // A mark under the pointer is grabbed (a plugin waiting for a box keeps the drag, as for a shape above).
        } else if let Some((row, map)) = (plain_grab && !touch && !crate::pluginpanel::picks_box(app))
            .then(|| crate::analysispane::georef_mark_at(app, origin, |c| lonlat_to_screen(app, rect, c)))
            .flatten()
        {
            DragKind::GeorefMark { row, map, target: crate::analysispane::georef_drag_target(app) }
        // The scan Move Scan is on for, pressed on (a mark above is grabbed first), is moved or scaled: with the primary button
        // only, as another button's drag (Back, Forward) lays nothing.
        } else if let Some((layer, grab, start, turn, quad)) = (matches!(tool, Tool::Explore | Tool::Select)
            && !middle
            && !ctrl
            && resp.drag_started_by(egui::PointerButton::Primary)
            && !touch
            && !crate::pluginpanel::picks_box(app))
        .then(|| scan_grab(app, rect, origin))
        .flatten()
        // Shift held before the press is for the handle (it snaps the angle); on the scan's body it is a zoom box as before.
        .filter(|(_, grab, ..)| !shift || *grab == crate::georefscan::Grab::Turn)
        {
            DragKind::MoveScan {
                grab,
                start,
                quad,
                turn,
                from: origin,
                view: (app.session.map().camera, rect),
                layer,
                target: crate::analysispane::georef_drag_target(app),
            }
        } else if middle {
            crate::boxedit::cancel(app);
            crate::circleedit::cancel(app);
            DragKind::Pan
        } else if tool == Tool::RotatedBox && crate::boxedit::drag_start(app, rect, origin, ctrl) {
            DragKind::BoxEdit
        } else if tool == Tool::Circle && crate::circleedit::drag_start(app, rect, origin, ctrl) {
            DragKind::CircleEdit
        } else if tool == Tool::EditVertices && crate::vertexedit::drag_start(app, rect, origin) {
            DragKind::Vertex
        } else {
            match tool {
                // A plugin's pick waiting for a box draws it.
                Tool::Explore if crate::pluginpanel::picks_box(app) => DragKind::Box,
                Tool::Explore if shift => DragKind::Box,
                // Ctrl+drag turns and tilts the map, as the right button does.
                Tool::Explore if ctrl && !planar_navigation => DragKind::Turn,
                Tool::Explore => DragKind::Pan,
                Tool::Select | Tool::ZoomIn => DragKind::Box,
                t if drag_shape(t).is_some() => DragKind::Sketch,
                _ => DragKind::Pan,
            }
        };
        if !label_pending {
            app.map.drag = Some((p, kind));
        }
        app.map.dismiss_popup();
        if kind == DragKind::Sketch {
            app.map.cancel_sketch();
            if let Some(c) = screen_to_lonlat(app, rect, p) {
                app.map.sketch.push(c);
            }
        }
    }
    // A dragged graphic follows the pointer: freehand shapes keep every point, the others their
    // two ends.
    if let (Some((_, DragKind::Sketch)), Some(p)) = (app.map.drag, resp.interact_pointer_pos())
        && let Some(c) = screen_to_lonlat(app, rect, p)
    {
        let freehand = matches!(tool, Tool::Graphic("freehand" | "lasso"));
        let far = app.map.sketch.last().and_then(|l| lonlat_to_screen(app, rect, *l)).is_none_or(|s| (s - p).length() > 3.0);
        if freehand {
            // Capped well below what a graphic may hold, so a very long drag still draws.
            if far && app.map.sketch.len() < 20_000 {
                app.map.sketch.push(c);
            }
        } else {
            app.map.sketch.truncate(1);
            app.map.sketch.push(c);
        }
    }
    // A label being moved shows where it will land, its callout's line following it; it is kept
    // there, as one undo step, on release.
    // Esc, another tool, or another map or project shown drops it where it was.
    if let Some((_, DragKind::Label { origin })) = app.map.drag {
        let same = app.map.moving_label.as_ref().is_some_and(|m| {
            m.project == app.session.opened
                && m.map == app.session.project.active_map
                && app.session.tool == Tool::MoveLabel
                && app.session.map().layer(m.layer).is_some_and(|l| {
                    l.instance_id() == m.layer_instance
                        && l.replacement_revision() == m.replacement
                        && l.dataset.features.allocation_key().ptr_eq(&m.rows)
                })
        });
        if !same || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            app.map.cancel_label_drag();
            return;
        }
        let end = resp.interact_pointer_pos().or_else(|| ui.input(|i| i.pointer.latest_pos()));
        // Along its line, or level off it while Alt is held.
        let alt = ui.input(|i| i.modifiers.alt);
        if let Some(m) = app.map.moving_label.as_mut() {
            if m.alt && !alt {
                m.alt_off = time;
            }
            m.alt = alt;
            let alt = alt || (resp.drag_stopped() && time - m.alt_off <= ALT_GRACE);
            m.slides = m.along.is_some() && !alt;
        }
        let mut moved = app.map.moving_label.as_ref().zip(end).map(|(m, end)| {
            let level = (m.along.is_some() && !m.slides).then(|| level_label(app, m));
            moved_label(level.as_ref().unwrap_or(&m.label), end - origin)
        });
        // Along its line: at the place on it nearest where the label would be.
        let mut slid = None;
        let mut held = app.map.moving_label.take();
        if let Some(line) = held.as_mut().filter(|m| m.slides).and_then(|m| m.along.as_mut()) {
            line.look(app, rect);
        }
        app.map.moving_label = held;
        if let Some(m) = app.map.moving_label.as_ref().filter(|m| m.slides) {
            slid = moved.as_ref().zip(m.along.as_ref()).and_then(|(l, line)| {
                rustgis_engine::render::slide_label(l, &line.runs, line.how, m.place, (f64::from(l.x), f64::from(l.y)))
            });
            // (With none of its line in sight, it is shown where it was, and stays there.)
            moved = moved.map(|_| slid.as_ref().map_or_else(|| m.label.clone(), |s| s.label.clone()));
        }
        let slides = app.map.moving_label.as_ref().is_some_and(|m| m.slides);
        // (Off its line it forgets its side: back on it, it takes the one it is then on. Not while its line is
        // only out of sight.)
        if let Some(m) = app.map.moving_label.as_mut().filter(|m| slid.is_some() || !m.slides) {
            m.place = slid.as_ref().map(|s| s.line);
        }
        if resp.drag_stopped() {
            app.map.drag = None;
            let at = slid
                .as_ref()
                .map(|s| vec2(s.point.0 as f32, s.point.1 as f32))
                .or(moved.as_ref().filter(|_| !slides).map(|l| vec2(l.x, l.y)));
            let mut to = at.and_then(|at| screen_to_lonlat(app, rect, rect.min + at));
            // On its line, that place's share of the line on the ground, not of what is in view.
            let held = app.map.moving_label.as_ref().and_then(|m| m.along.as_ref());
            if let Some((s, line)) = slid.as_mut().zip(held)
                && let Some((there, along)) = line.on_ground(app, rect, s.point, s.way, s.line.along)
            {
                (to, s.line.along) = (Some(there), along);
            }
            // Over a tilted map's sky or past the globe's edge there is no place to keep it at.
            if moved.is_some() && to.is_none() {
                app.session.notify(tl!("No place there to move the label to; it stays where it was."), true);
            }
            if let (Some(c), Some(m)) = (to, app.map.moving_label.take()) {
                app.map.slid_size = slid.as_ref().map_or(0.0, |s| s.label.size);
                app.map.slid_shown = slid.as_ref().is_some_and(|s| rect.contains(rect.min + vec2(s.label.x, s.label.y)));
                let line = slid.map(|s| s.line);
                let mut to = json!({"layer": m.layer, "class": m.class, "feature": m.feature, "to": [c.x, c.y]});
                if let Some(l) = line {
                    (to["along"], to["side"]) = (json!(l.along), json!(l.side));
                }
                let _ = app.run_said("labels.move", to);
                let map = app.session.map().instance_id();
                app.map.slid_label = line.map(|_| ((m.project, map), m.layer, m.feature, m.class));
            }
            app.map.moving_label = None;
            return;
        }
        if let Some(l) = moved {
            let t = Tokens::get(ui.ctx());
            let painter =
                ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, ui.scope_id().with("label_drag"))).with_clip_rect(rect);
            draw_label(&painter, &l, rect.min + vec2(l.x, l.y));
            // On the line beside a slid label's ends, a dot: filled where that end sits well.
            for ((x, y), even) in slid.iter().flat_map(|s| s.ends.iter().copied()) {
                let [fill, edge] = if even { [t.accent, Color32::WHITE] } else { [Color32::WHITE, t.accent] };
                painter.circle(rect.min + vec2(x as f32, y as f32), 3.5, fill, Stroke::new(1.5, edge));
            }
            if slid.is_none()
                && let Some(e) = rustgis_engine::render::label_extent(&l)
            {
                let r = Rect::from_min_max(rect.min + vec2(e[0], e[1]), rect.min + vec2(e[2], e[3]));
                painter.rect_stroke(r, 2.0, egui::Stroke::new(1.0, t.accent), egui::StrokeKind::Outside);
            }
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            ui.ctx().request_repaint();
        }
    }
    // A dragged text shows where it will land; it is placed there, as one undo step, on release.
    if let Some((_, DragKind::Text { layer, row, origin })) = app.map.drag {
        let end = resp.interact_pointer_pos().or_else(|| ui.input(|i| i.pointer.latest_pos()));
        let map = app.session.map();
        if resp.drag_stopped() {
            app.map.drag = None;
            let anchor = map.layer(layer).and_then(|l| anchored_text(l, row)).map(|(_, place)| place);
            let to = text_drop_destination(app, rect, anchor, origin, end);
            if let Some(c) = to {
                let _ = app.run("graphics.edit", json!({"layer": layer, "row": row, "points": [[c.x, c.y]]}));
            }
            return;
        }
        let tokens = rustgis_engine::map::graphics::TokenValues::of(map, app.session.scale());
        let shown = map.layer(layer).and_then(|l| text_shown(app, rect, &tokens, l, row));
        if let (Some((at, job)), Some(end)) = (shown, end) {
            let t = Tokens::get(ui.ctx());
            let painter =
                ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, ui.scope_id().with("text_drag"))).with_clip_rect(rect);
            // Laid out as the map draws it (its style too, #535), in the accent colour.
            let galley = painter.layout_job(job);
            let (pos, r) = place_galley(Align2::CENTER_CENTER, at + (end - origin), &galley);
            painter.galley_with_override_text_color(pos, galley, t.accent);
            painter.rect_stroke(r.expand(3.0), 2.0, egui::Stroke::new(1.0, t.accent), egui::StrokeKind::Outside);
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            ui.ctx().request_repaint();
        }
    }
    // A dragged shape shows where it will land, moved on the screen as the pointer moves; it is moved
    // there, as one undo step, on release. A move the engine refuses (a place the map doesn't show)
    // is said.
    if let Some((_, DragKind::Shape { layer, row, from, scene })) = app.map.drag {
        // Dropped where it was when what was grabbed is no longer what the map lets be grabbed:
        // another selection, map or project, a tool that doesn't grab it, a layer hidden or made
        // unselectable or a row no longer drawn (a filter, the time, the view clipping distance);
        // or when the gesture is over without a release of the primary button: Esc, the window
        // losing focus.
        if only_selected(app.session.map()) != Some((layer, row))
            || scene != (app.session.opened, app.session.map().instance_id())
            || !matches!(app.session.tool, Tool::Explore | Tool::Select)
            // A plugin that began waiting for a box meanwhile takes the drag, as at the press.
            || crate::pluginpanel::picks_box(app)
            || grabbable_shape(app, layer, row).is_none()
            || ui.input(|i| i.key_pressed(egui::Key::Escape) || !i.focused)
            // egui no longer has the drag (the map's widget changed, or the interact above returned for a
            // tool that took over): nothing will ever tell this one it ended.
            || !(resp.dragged() || resp.drag_stopped())
        {
            app.map.drag = None;
            return;
        }
        // Where the grab is now on the screen: the view may have moved under the drag (the arrow
        // keys), and the grab with it. Behind the globe, or out of a tilted view's reach, it is let go.
        let grab = lonlat_to_screen(app, rect, from);
        let Some(grab) = grab else {
            // The view turned it away (the globe's far side): a change the drag didn't ask for, so said.
            app.map.drag = None;
            app.session.notify(tl!("The place grabbed went off the map; the graphic stays where it was."), true);
            return;
        };
        let end = resp.interact_pointer_pos().or_else(|| ui.input(|i| i.pointer.latest_pos()));
        if resp.drag_stopped() {
            app.map.drag = None;
            // The drag also ends when another button is let go first: nothing is moved then.
            if !resp.drag_stopped_by(egui::PointerButton::Primary) {
                return;
            }
            let places = end.and_then(|end| screen_to_lonlat(app, rect, end)).map(|to| (from, to));
            // (With no pointer position at all, a release the window never saw, there is nothing to say.)
            if places.is_none() && end.is_some() {
                // Past the globe's edge or over a tilted map's sky there is no place to move it to.
                app.session.notify(tl!("No place there to move the graphic to; it stays where it was."), true);
            }
            if let Some((from, to)) = places
                && from != to
            {
                // (A refusal is said by the run itself.)
                let _ =
                    app.run("graphics.edit", json!({"layer": layer, "row": row, "move": {"from": [from.x, from.y], "to": [to.x, to.y]}}));
            }
            return;
        }
        if let Some(end) = end {
            let t = Tokens::get(ui.ctx());
            let parts = app
                .session
                .map()
                .layer(layer)
                .and_then(|l| l.dataset.features.geometry(row).map(|g| shape_on_screen(app, rect, &l.dataset, row, &g)))
                .unwrap_or_default();
            let by = end - grab;
            let painter =
                ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, ui.scope_id().with("shape_drag"))).with_clip_rect(rect);
            let stroke = Stroke::new(2.0, t.accent);
            for (pts, closed) in parts {
                let pts: Vec<Pos2> = pts.into_iter().map(|q| q + by).collect();
                match pts.as_slice() {
                    [] => {}
                    [one] => {
                        painter.circle_stroke(*one, 5.0, stroke);
                    }
                    _ => {
                        if closed && let Some((a, b)) = pts.first().zip(pts.last()) {
                            painter.line_segment([*b, *a], stroke);
                        }
                        painter.add(egui::Shape::line(pts, stroke));
                    }
                }
            }
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            ui.ctx().request_repaint();
        }
    }
    if let (Some((_, DragKind::BoxEdit)), Some(p)) = (app.map.drag, resp.interact_pointer_pos()) {
        crate::boxedit::drag_to(app, rect, p, shift);
        ui.ctx().request_repaint();
    }
    if resp.drag_stopped()
        && let Some((_, DragKind::BoxEdit)) = app.map.drag
    {
        app.map.drag = None;
        crate::boxedit::drag_stop(app);
        return;
    }
    if let (Some((_, DragKind::CircleEdit)), Some(p)) = (app.map.drag, resp.interact_pointer_pos()) {
        crate::circleedit::drag_to(app, rect, p);
        ui.ctx().request_repaint();
    }
    if resp.drag_stopped()
        && let Some((_, DragKind::CircleEdit)) = app.map.drag
    {
        app.map.drag = None;
        crate::circleedit::drag_stop(app);
        return;
    }
    if let (Some((_, DragKind::Vertex)), Some(p)) = (app.map.drag, resp.interact_pointer_pos()) {
        crate::vertexedit::drag_to(app, rect, p);
        ui.ctx().request_repaint();
    }
    if resp.drag_stopped()
        && let Some((_, DragKind::Vertex)) = app.map.drag
    {
        app.map.drag = None;
        crate::vertexedit::drag_stop(app);
        return;
    }
    if resp.drag_stopped()
        && let Some((_, DragKind::MoveScan { grab, start, quad, turn, from, layer, .. })) = app.map.drag
    {
        app.map.drag = None;
        let at = resp.interact_pointer_pos().or_else(|| ui.input(|i| i.pointer.latest_pos()));
        // egui ends a drag on Esc with the button still down: that is a cancel, not a drop.
        let released = resp.drag_stopped_by(egui::PointerButton::Primary) && !ui.input(|i| i.pointer.primary_down());
        let snap = ui.input(|i| i.modifiers.shift);
        if let Some(now) = at.filter(|_| released && crate::analysispane::georef_drag_base_holds(app, start, turn))
            && let Some((made, turn_now)) = crate::georefscan::dragged(grab, quad, turn, from, now, snap)
        {
            // The box is the one the corners make with the turn taken off.
            // A turn leaves the box where it is: it is not made again from the screen, which would shift it by rounding.
            let bbox = if grab == crate::georefscan::Grab::Turn {
                Some(start)
            } else {
                crate::georefscan::box_of(crate::georefscan::unturned(made, turn_now), |p| screen_to_lonlat(app, rect, p))
            };
            match bbox {
                Some(bbox) if !crate::georefscan::same_box(bbox, start) || turn_now != turn => {
                    crate::analysispane::georef_move_scan_to(app, layer, bbox, turn_now)
                }
                Some(_) => {}
                None => {
                    app.workflow.error =
                        Some(tl!("The scan can't be laid there: its box would be off the map or past its latitude limit").to_string())
                }
            }
        }
        return;
    }
    if resp.drag_stopped()
        && let Some((_, DragKind::GeorefMark { row, map, .. })) = app.map.drag
    {
        app.map.drag = None;
        let at = resp.interact_pointer_pos().or_else(|| ui.input(|i| i.pointer.latest_pos()));
        // egui ends a drag on Esc with the button still down: that is a cancel, not a drop.
        let released = !ui.input(|i| i.pointer.primary_down());
        if let Some(c) = at.filter(|_| released).and_then(|p| screen_to_lonlat(app, rect, p)) {
            if map {
                crate::analysispane::georef_move_map_mark(app, row, c);
            } else {
                crate::analysispane::georef_move_mark(app, row, c);
            }
        }
        return;
    }
    if let Some((_, DragKind::Turn)) = app.map.drag {
        let d = resp.drag_delta();
        if d != egui::Vec2::ZERO {
            navigation_drag(app, d, w, h);
            app.map.camera_moved = true;
            app.map.last_interaction = time;
        }
    }
    if let Some((_, DragKind::Pan)) = app.map.drag {
        let d = resp.drag_delta();
        if d != egui::Vec2::ZERO {
            match (globe(app, rect), resp.interact_pointer_pos()) {
                // The globe turns so the grabbed point stays under the pointer.
                (Some(_), Some(p)) => {
                    let (x, y) = ((p.x - rect.min.x) as f64, (p.y - rect.min.y) as f64);
                    let m = app.session.map_mut();
                    Globe::drag_point(&mut m.camera, (x - d.x as f64, y - d.y as f64), (x, y), w, h);
                }
                // A tilted map moves so the grabbed ground stays under the pointer.
                (None, Some(p)) => {
                    let (x, y) = ((p.x - rect.min.x) as f64, (p.y - rect.min.y) as f64);
                    app.session.map_mut().camera.drag_px((x - d.x as f64, y - d.y as f64), (x, y), w, h);
                }
                _ => pan(app, d.x as f64, d.y as f64, w, h),
            }
            app.map.camera_moved = true;
            app.map.last_interaction = time;
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        }
    }
    cancel_changed_selection(app, rect);
    if resp.drag_stopped()
        && let Some((_, DragKind::Sketch)) = app.map.drag
    {
        app.map.drag = None;
        if let Some(shape) = drag_shape(tool) {
            let pts = std::mem::take(&mut app.map.sketch);
            if shape == "picture" {
                app.ui.pending_picture = Some(pts);
                let _ = app.run("ui.addPicture", Value::Null);
            } else {
                finish_graphic(app, shape, pts);
            }
        }
        return;
    }
    if resp.drag_stopped() {
        if let (Some((start, DragKind::Box)), Some(end)) = (app.map.drag, resp.interact_pointer_pos()) {
            // The box's extent from a grid of points inside it, so a box reaching off the globe (even
            // one whose corners all miss it) uses the part that is on it.
            let r = Rect::from_two_pos(start, end);
            let mut e = Extent::EMPTY;
            let mut grid = Vec::new();
            let n = 12;
            for i in 0..=n {
                for j in 0..=n {
                    let q = pos2(r.min.x + r.width() * i as f32 / n as f32, r.min.y + r.height() * j as f32 / n as f32);
                    let c = screen_to_lonlat(app, rect, q);
                    if let Some(c) = c {
                        e.expand(c);
                    }
                    grid.push(c);
                }
            }
            // A pole inside a box on the globe: the box goes all the way round it.
            let pole = (app.session.map().projection == Projection::Globe)
                .then(|| {
                    [90.0, -90.0].into_iter().find(|&lat| lonlat_to_screen(app, rect, Coord::new(0.0, lat)).is_some_and(|p| r.contains(p)))
                })
                .flatten();
            if e.is_empty() {
                // Nothing on the globe.
            } else if (start - end).length() > 6.0 && crate::pluginpanel::box_picked(app, &grid, n + 1, pole) {
                // A plugin's pick took it.
            } else if tool == Tool::Select {
                let mode = ui.input(|i| {
                    if i.modifiers.shift {
                        "add"
                    } else if i.modifiers.command {
                        "remove"
                    } else {
                        "new"
                    }
                });
                let _ = app.run(
                    "select.byRect",
                    json!({"minLon": e.min_x, "minLat": e.min_y, "maxLon": e.max_x, "maxLat": e.max_y, "mode": mode}),
                );
            } else if (start - end).length() > 6.0 {
                app.session.zoom_to(&e);
                app.map.camera_moved = true;
            }
        }
        app.map.drag = None;
        app.map.last_interaction = time - 1.0;
    }

    // Space-click navigates without placing a point, adding a vertex or opening a popup.
    if annotation_click && middle && (resp.clicked() || resp.double_clicked()) {
        return;
    }
    // Clicks.
    if resp.double_clicked() {
        if matches!(tool, Tool::Measure | Tool::MeasureArea) || tool.draws_edit() || vertex_shape(tool) {
            finish_sketch(app);
        } else if matches!(tool, Tool::EditVertices | Tool::RotatedBox | Tool::Circle) {
            // Its two clicks chose a vertex or a feature; zooming would lose the place.
        } else if let Some(p) = resp.interact_pointer_pos() {
            // A double-click on a text graphic edits it in the Format pane; elsewhere it zooms in.
            if matches!(tool, Tool::Explore | Tool::Select)
                && let Some((layer, row)) = text_graphic_at(app, ui.ctx(), rect, p)
            {
                app.map.dismiss_popup();
                let _ = crate::graphicformat::edit(app, layer, row);
                return;
            }
            zoom(app, 2.0, (p.x - rect.min.x) as f64, (p.y - rect.min.y) as f64, w, h);
            app.map.last_interaction = time;
            app.map.camera_moved = true;
            app.map.dismiss_popup();
        }
        return;
    }
    if resp.clicked()
        && let Some(p) = resp.interact_pointer_pos()
    {
        let Some(c) = screen_to_lonlat(app, rect, p) else {
            // A click off the globe.
            app.map.dismiss_popup();
            return;
        };
        // A plugin's pick waiting for the map takes the click.
        if crate::pluginpanel::map_click(app, c) {
            return;
        }
        // Directions waiting for a place, or a click on another route, takes the click.
        let nav = &app.ui.nav;
        let other = (nav.routes.len() > 1 && app.ui.right == Some(crate::RightPane::Directions))
            .then(|| {
                (0..nav.routes.len())
                    .filter(|&k| k != nav.chosen)
                    .find(|&k| nav.routes.get(k).is_some_and(|r| crate::navui::near(r, p, |c| lonlat_to_screen(app, rect, c))))
            })
            .flatten();
        if crate::navui::click(app, c, other) {
            return;
        }
        // The NLDI pane waiting for a point traces its flowline.
        if crate::nldiui::click(app, c) {
            return;
        }
        // A workflow waiting for map points takes the click.
        if let Some(pick) = &mut app.workflow.pick
            && pick.points.len() < pick.needed
        {
            pick.points.push(c);
            return;
        }
        if app.map.split_mode {
            app.map.split_mode = false;
            let _ = app.run("edit.split", json!({"lon": c.x, "lat": c.y}));
            return;
        }
        // A click on a mark of the Georeference table's rows selects its row (#5794), as a drag of it moves it.
        if matches!(tool, Tool::Explore | Tool::Select) && !middle && !shift && !ctrl {
            let hit = crate::analysispane::georef_mark_at(app, p, |c| lonlat_to_screen(app, rect, c));
            if crate::analysispane::georef_click_mark(app, hit) {
                // The table drew before this click: one more frame shows the selected row.
                ui.ctx().request_repaint();
                return;
            }
        }
        // A click anywhere on a text graphic's text selects it, not only on its anchor; on the
        // one already selected, it brings back the Format pane closed over it (#516). Shift and
        // Ctrl (Cmd) clicks add to or take from the selection as usual.
        if matches!(tool, Tool::Explore | Tool::Select)
            && !ui.input(|i| i.modifiers.shift || i.modifiers.command)
            && let Some((layer, row)) = text_graphic_at(app, ui.ctx(), rect, p)
        {
            app.map.dismiss_popup();
            if crate::graphicformat::selected(app) == Some((layer, row)) {
                crate::graphicformat::open_text(app);
            } else {
                let _ = app.run("select.rows", json!({"layer": layer, "rows": [row]}));
            }
            return;
        }
        if crate::annotation::click(app, c, ui.input(|i| i.modifiers)) {
            return;
        }
        // Sketch vertices snap to features when snapping is on.
        let c = if tool.creates() || tool.draws_edit() || matches!(tool, Tool::Graphic(_) | Tool::Measure | Tool::MeasureArea) {
            snapped(app, c)
        } else {
            c
        };
        match tool {
            // Labels move by dragging them; Shift-clicking a moved one puts it back.
            Tool::MoveLabel => {
                if shift
                    && let Some((layer, feature, class)) = pinned_label_at(app, rect, p).and_then(|l| l.collide.source)
                    && let Some(name) = label_class_name(app, layer, class)
                {
                    let _ = app.run_said("labels.move", json!({"layer": layer, "class": name, "feature": feature, "to": null}));
                } else if !shift && label_at_displayed(app, rect, p, |_| true).is_none() {
                    // A click on the map lets go of the label the arrow keys move.
                    app.map.slid_label = None;
                }
            }
            Tool::Explore => {
                let params = json!({"lon": c.x, "lat": c.y, "tolerancePx": 5});
                match rustgis_engine::cmd::reads::read_ahead(&mut app.session, "identify", &params) {
                    Ok(ahead) => {
                        let info = ahead.identify_candidates().cloned().unwrap_or(Value::Null);
                        // A click owns the selection: it selects what it found and clears what
                        // it didn't.
                        install_identify(app, info, c, ahead, true);
                    }
                    Err(error) => {
                        // A failed click is a blank place, as it was before this change.
                        if !app.map.popup_pinned || app.map.popup.is_none() {
                            clear_selection_quietly(app);
                            app.map.popup = None;
                        }
                        app.map.clear_pending_identify();
                        app.session.notify(error, true);
                    }
                }
            }
            Tool::Select => {
                let mode = ui.input(|i| {
                    if i.modifiers.shift {
                        "add"
                    } else if i.modifiers.command {
                        "remove"
                    } else {
                        "new"
                    }
                });
                let _ = app.run("select.atPoint", json!({"lon": c.x, "lat": c.y, "tolerancePx": 5, "mode": mode}));
            }
            Tool::SelectPolygon | Tool::SelectLasso | Tool::SelectRadius => {}
            Tool::ZoomIn => {
                zoom(app, 2.0, (p.x - rect.min.x) as f64, (p.y - rect.min.y) as f64, w, h);
                app.map.last_interaction = time;
                app.map.camera_moved = true;
            }
            Tool::EditVertices => crate::vertexedit::click(app, rect, p, c, shift),
            Tool::RotatedBox => {
                if !middle {
                    let (command, alt) = ui.input(|i| (i.modifiers.command, i.modifiers.alt));
                    crate::boxedit::click(app, c, shift, command, alt);
                    if !ui.input(|i| i.modifiers.shift || i.modifiers.command) {
                        crate::annotation::selected_tool(app);
                    }
                }
            }
            Tool::Circle => {
                if !middle {
                    let (command, alt) = ui.input(|i| (i.modifiers.command, i.modifiers.alt));
                    crate::circleedit::click(app, c, shift, command, alt);
                    if !ui.input(|i| i.modifiers.shift || i.modifiers.command) {
                        crate::annotation::selected_tool(app);
                    }
                }
            }
            Tool::CreatePoint => {
                create_point(app, c);
            }
            Tool::Graphic("point") => finish_graphic(app, "point", vec![c]),
            // Placed, selected and open in the Format pane, as a layout's text (#516).
            Tool::Graphic("text") => {
                let text = app.ui.dynamic_text;
                let mark = app.session.notice_mark();
                if let Err(e) = crate::graphicformat::place(app, c.x, c.y, text) {
                    app.command_failed("graphics.add", &e, mark);
                }
            }
            // Dragged shapes ignore plain clicks.
            Tool::Graphic(s) if !vertex_shape(Tool::Graphic(s)) => {}
            Tool::Measure
            | Tool::MeasureArea
            | Tool::CreateLine
            | Tool::CreatePolygon
            | Tool::CutPolygon
            | Tool::Reshape
            | Tool::Graphic(_) => {
                if app.map.sketch_done {
                    app.map.cancel_sketch();
                }
                // A double-click arrives as two clicks first; ignore the duplicate vertex.
                let dup = app.map.sketch.last().and_then(|l| lonlat_to_screen(app, rect, *l)).is_some_and(|s| (s - p).length() < 3.0);
                if !dup {
                    add_vertex(app, tool, c);
                }
            }
        }
    }
    if tool == Tool::EditVertices
        && let Some(icon) = hover.and_then(|p| crate::vertexedit::cursor(app, rect, p))
    {
        ui.ctx().set_cursor_icon(icon);
    }
    if tool == Tool::RotatedBox
        && let Some(icon) = hover.and_then(|p| crate::boxedit::cursor(app, rect, p))
    {
        ui.ctx().set_cursor_icon(icon);
    }
    if tool == Tool::Circle
        && let Some(icon) = hover.and_then(|p| crate::circleedit::cursor(app, rect, p))
    {
        ui.ctx().set_cursor_icon(icon);
    }
    if hover.is_some() && (matches!(tool, Tool::Measure | Tool::MeasureArea) || tool.draws_edit()) && !app.map.sketch.is_empty() {
        ui.ctx().request_repaint();
    }
}

/// Finishes the sketch (a double-click): ends a measurement, adds the drawn feature, or runs Cut
/// Polygon or Reshape on the drawn line, then clears the sketch.
fn finish_sketch(app: &mut RustGisApp) {
    let tool = app.session.tool;
    let pts = app.map.sketch.clone();
    match tool {
        Tool::Measure | Tool::MeasureArea => app.map.sketch_done = true,
        Tool::CreateLine if pts.len() >= 2 => {
            let coords: Vec<[f64; 2]> = pts.iter().map(|c| [c.x, c.y]).collect();
            let _ = app.run("edit.addFeature", with_template(app, json!({"geometry": {"type": "LineString", "coordinates": coords}})));
            app.map.cancel_sketch();
        }
        Tool::CreatePolygon if pts.len() >= 3 => {
            let mut coords: Vec<[f64; 2]> = pts.iter().map(|c| [c.x, c.y]).collect();
            if let Some(f) = coords.first().copied() {
                coords.push(f);
            }
            let sketch = app.map.sketch_class.take();
            insert_annotation(app, json!({"type":"Polygon","coordinates":[coords]}), sketch);
            app.map.cancel_sketch();
        }
        Tool::CutPolygon | Tool::Reshape if pts.len() >= 2 => {
            let coords: Vec<[f64; 2]> = pts.iter().map(|c| [c.x, c.y]).collect();
            let id = if tool == Tool::CutPolygon { "edit.cutPolygon" } else { "edit.reshape" };
            let _ = app.run(id, json!({"line": {"type": "LineString", "coordinates": coords}}));
            app.map.cancel_sketch();
        }
        Tool::Graphic(shape) => {
            let min = if shape == "polygon" { 3 } else { 2 };
            if pts.len() >= min {
                finish_graphic(app, shape, pts);
            }
        }
        _ => {}
    }
}

/// Adds a clicked vertex to the sketch: along the edge from the last vertex when Trace finds one,
/// and never past the drawn-line limit of Cut Polygon and Reshape (a notice says so).
fn add_vertex(app: &mut RustGisApp, tool: Tool, c: Coord) {
    if tool == Tool::CreatePolygon && app.map.sketch.is_empty() && app.ui.right == Some(crate::RightPane::Annotation) {
        match crate::annotation_classes::SketchClass::capture(app) {
            Ok(captured) => app.map.sketch_class = Some(captured),
            Err(error) => {
                app.session.notify(error, true);
                return;
            }
        }
    }
    let limit = rustgis_engine::cmd::design::MAX_LINE;
    let capped = matches!(tool, Tool::CutPolygon | Tool::Reshape);
    if capped && app.map.sketch.len() >= limit {
        // Said once per sketch: further clicks on a full sketch add nothing, quietly.
        if !app.map.sketch_full_said {
            app.map.sketch_full_said = true;
            app.session.notify(tl!("Not added: a drawn line holds at most 10,000 points"), false);
        }
        return;
    }
    let last = app.map.sketch.last().copied().filter(|_| app.map.trace_edges && tool.draws_edit());
    match last.and_then(|from| traced(app, from, c)) {
        // The path starts where the last vertex meets the edge: it replaces it.
        Some(path) if !capped || app.map.sketch.len() - 1 + path.len() <= limit => {
            app.map.sketch.pop();
            app.map.sketch.extend(path);
        }
        Some(_) => {
            // Said once per sketch, like a full sketch.
            if !app.map.sketch_full_said {
                app.map.sketch_full_said = true;
                app.session.notify(tl!("Not traced: a drawn line holds at most 10,000 points"), false);
            }
            app.map.sketch.push(c);
        }
        None => app.map.sketch.push(c),
    }
}

/// The path along the edge under both the last sketch vertex and a new click (Trace), when there
/// is one: from where the last vertex meets the edge to the click. A click with no edge under
/// both points is an ordinary vertex: Trace only follows edges.
fn traced(app: &mut RustGisApp, from: Coord, to: Coord) -> Option<Vec<Coord>> {
    // Asked directly, not as a command: a click away from an edge isn't a failed command.
    let path = rustgis_engine::cmd::design::trace_between(&mut app.session, from, to)?;
    // Both clicks on the same point of the edge trace nothing: the click is an ordinary vertex.
    let apart = path.first().zip(path.last()).is_some_and(|(a, b)| a != b);
    (path.len() >= 2 && apart).then_some(path)
}

/// A point snapped to nearby features (when snapping is on).
fn snapped(app: &mut RustGisApp, c: Coord) -> Coord {
    if !app.session.map().editing.snapping.enabled {
        return c;
    }
    match app.session.run("edit.snap", &json!({"lon": c.x, "lat": c.y})) {
        Ok(v) => Coord::new(v["lon"].as_f64().unwrap_or(c.x), v["lat"].as_f64().unwrap_or(c.y)),
        Err(_) => c,
    }
}

pub(crate) fn cancel_stale_annotation(app: &mut RustGisApp) {
    if let Some(reason) = app.map.sketch_class.as_ref().and_then(|sketch| sketch.check_target(app).err()) {
        app.map.cancel_sketch();
        app.session.notify(reason, false);
    }
}

fn create_point(app: &mut RustGisApp, c: Coord) {
    let sketch = if app.ui.right == Some(crate::RightPane::Annotation) {
        match crate::annotation_classes::SketchClass::capture(app) {
            Ok(captured) => Some(captured),
            Err(error) => {
                app.session.notify(error, true);
                return;
            }
        }
    } else {
        None
    };
    insert_annotation(app, json!({"type":"Point","coordinates":[c.x,c.y]}), sketch);
}

fn insert_annotation(app: &mut RustGisApp, geometry: Value, sketch: Option<crate::annotation_classes::SketchClass>) {
    let started_in_edit = sketch.is_none() && app.ui.right == Some(crate::RightPane::Annotation) && app.session.tool == Tool::CreatePolygon;
    let params = if let Some(sketch) = sketch {
        match sketch.attributes(app) {
            Ok(attributes) => json!({"geometry":geometry,"attributes":attributes}),
            Err(error) => {
                app.session.notify(error, true);
                return;
            }
        }
    } else {
        json!({"geometry":geometry})
    };
    if app.run("edit.addFeature", with_template(app, params)).is_ok() && started_in_edit {
        app.session
            .notify(tl!("This polygon was started in Edit. To apply the active class, choose Assign to selected annotation."), false);
    }
}

/// Feature creation parameters with the Editing pane's chosen template, if it belongs to the layer.
fn with_template(app: &RustGisApp, mut p: Value) -> Value {
    let t = &app.forms.template;
    let has = app
        .session
        .active_layer
        .and_then(|id| app.session.map().layer(id))
        .is_some_and(|l| l.design.templates.iter().any(|x| x.name == *t));
    if has {
        p["template"] = json!(t);
    }
    p
}

/// Adds a graphic drawn with a tool, then returns to Explore unless the tool is kept.
pub fn finish_graphic(app: &mut RustGisApp, shape: &str, pts: Vec<Coord>) {
    // While the STAC search area is being drawn, the shape goes to it, not to a graphics layer.
    if let Some(taken) = crate::stacui::take_drawn(app, shape, &pts) {
        app.map.cancel_sketch();
        if taken && !app.session.keep_tool {
            app.session.tool = Tool::Explore;
        }
        return;
    }
    let coords: Vec<[f64; 2]> = pts.iter().map(|c| [c.x, c.y]).collect();
    // Built as the view faces, as the drag previewed it.
    let ok = app.run("graphics.add", json!({"shape": shape, "points": coords, "frame": "view"})).is_ok();
    app.map.cancel_sketch();
    // A failed graphic (a click without a drag) keeps the tool; the error is in the notices.
    if ok && !app.session.keep_tool {
        app.session.tool = Tool::Explore;
    }
}

/// The credit in the map's corner: Natural Earth's where the built-in world outline is drawn, then
/// the sources drawn.
fn attribution(map: &rustgis_engine::map::Map, sources: &[String]) -> String {
    map.draws_world_outline()
        .then_some("Natural Earth")
        .into_iter()
        .chain(sources.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join(" | ")
}

/// Paints map decorations and interactive readouts, including measurements on the map's body.
fn overlays(app: &mut RustGisApp, ui: &mut Ui, p: &egui::Painter, rect: Rect, t: &Tokens) {
    let accent = t.accent;
    // Box drag.
    if let (Some((start, DragKind::Box)), Some(cur)) = (app.map.drag, ui.input(|i| i.pointer.latest_pos())) {
        let r = Rect::from_two_pos(start, cur);
        p.rect_filled(r, 0.0, accent.gamma_multiply(0.12));
        p.rect_stroke(r, 0.0, Stroke::new(1.5, accent), egui::StrokeKind::Middle);
    }
    // The STAC search area, while that pane is open.
    crate::stacui::paint_area(app, p, rect, accent);
    // Vertices of the selected features while editing.
    let editing = &app.session.map().editing;
    if editing.settings.enabled
        && editing.settings.show_vertices
        && !matches!(app.session.tool, Tool::EditVertices | Tool::RotatedBox | Tool::Circle)
        && (app.session.tool.creates() || app.session.tool.draws_edit() || app.ui.right == Some(crate::RightPane::Editing))
    {
        let mut verts: Vec<Coord> = Vec::new();
        for l in app.session.map().layers.iter().filter(|l| !l.selection.is_empty() && !l.is_raster() && !l.graphics) {
            for r in &l.selection {
                // In longitude/latitude, from the layer's own coordinates, as they are drawn.
                if let Some(g) = l.dataset.features.geometry(*r)
                    && let Ok(g) = l.dataset.geometry_to_lonlat(&g)
                {
                    g.for_each_coord(|c| {
                        if verts.len() < 4000 {
                            verts.push(c);
                        }
                    });
                }
            }
        }
        for v in verts {
            if let Some(sp) = lonlat_to_screen(app, rect, v) {
                let r = Rect::from_center_size(sp, vec2(6.0, 6.0));
                p.rect_filled(r, 0.0, Color32::WHITE);
                p.rect_stroke(r, 0.0, Stroke::new(1.2, Color32::from_rgb(0x16, 0x9A, 0x5A)), egui::StrokeKind::Middle);
            }
        }
    }
    // The Edit Vertices tool's handles.
    if app.session.tool == Tool::EditVertices {
        crate::vertexedit::draw(app, p, rect, accent);
    }
    if app.session.tool == Tool::RotatedBox {
        crate::boxedit::draw(app, p, rect, accent);
    }
    if app.session.tool == Tool::Circle {
        crate::circleedit::draw(app, p, rect, accent);
    }
    crate::shapeconvert::draw(app, p, rect);
    // The navigator: a compass, zoom buttons and a pan pad in the top-left corner.
    if app.session.map().view.navigator {
        navigator(app, ui, p, rect, t);
    }
    // First-person crosshair.
    if app.session.map().view.first_person {
        let c = rect.center();
        for (a, b) in [
            (vec2(-12.0, 0.0), vec2(-4.0, 0.0)),
            (vec2(4.0, 0.0), vec2(12.0, 0.0)),
            (vec2(0.0, -12.0), vec2(0.0, -4.0)),
            (vec2(0.0, 4.0), vec2(0.0, 12.0)),
        ] {
            p.line_segment([c + a, c + b], Stroke::new(2.0, Color32::from_black_alpha(160)));
        }
    }
    // The magnifier: twice the map under the pointer, in a lens beside it. It samples the CPU
    // texture, which GPU frames don't update — hide the lens while the GPU backend is drawing.
    if app.map.magnifier
        && app.map.gpu_frame.is_none()
        && let (Some(tex), Some(ptr)) = (&app.map.texture, ui.input(|i| i.pointer.hover_pos()).filter(|p| rect.contains(*p)))
    {
        let r = 70.0;
        let centre = pos2((ptr.x + r + 24.0).min(rect.max.x - r - 4.0), (ptr.y - r - 24.0).max(rect.min.y + r + 4.0));
        let tr = if app.map.tex_rect.is_positive() { app.map.tex_rect } else { rect };
        let uv_c = vec2((ptr.x - tr.min.x) / tr.width(), (ptr.y - tr.min.y) / tr.height());
        let half = vec2(r / 2.0 / tr.width(), r / 2.0 / tr.height());
        let mut mesh = egui::Mesh::with_texture(tex.id());
        let n = 48;
        let centre_uv = pos2(uv_c.x, uv_c.y);
        mesh.vertices.push(egui::epaint::Vertex { pos: centre, uv: centre_uv, color: Color32::WHITE });
        for k in 0..=n {
            let a = k as f32 / n as f32 * std::f32::consts::TAU;
            let (cs, sn) = (a.cos(), a.sin());
            mesh.vertices.push(egui::epaint::Vertex {
                pos: centre + vec2(cs, sn) * r,
                uv: pos2(uv_c.x + cs * half.x, uv_c.y + sn * half.y),
                color: Color32::WHITE,
            });
        }
        for k in 1..=n as u32 {
            mesh.indices.extend_from_slice(&[0, k, k + 1]);
        }
        p.add(egui::Shape::mesh(mesh));
        p.circle_stroke(centre, r, Stroke::new(2.5, t.accent));
        p.circle_stroke(ptr, 6.0, Stroke::new(1.5, t.accent));
    }
    // Directions: the routes, places and a simulated drive, while its pane is open (Save as
    // Layer keeps a route).
    if app.ui.right == Some(crate::RightPane::Directions) {
        crate::navui::paint(&app.ui.nav, p, rect, t, |c| lonlat_to_screen(app, rect, c));
    }
    // The NLDI's point, while its pane is open.
    crate::nldiui::paint(app, p, rect, t, |c| lonlat_to_screen(app, rect, c));
    // The places a plugin's panel holds.
    crate::pluginpanel::paint(app, p, t, |c| lonlat_to_screen(app, rect, c));
    // The spectral profile's points, while its section shows.
    crate::spectralui::paint(app, p, t, |c| lonlat_to_screen(app, rect, c));
    // The place of the profile sample the pointer is over on the Profile pane's chart.
    crate::workspacepanes::paint_cursor(app, p, t, |c| lonlat_to_screen(app, rect, c));
    // The Georeference table's rows, each under its own number.
    crate::georefmarks::paint(app, p, |c| lonlat_to_screen(app, rect, c));
    // The scan Move Scan is on for: the box it lies over, and the one a drag of it makes while the button is down (#5876).
    if let Some((_, bbox)) = crate::analysispane::georef_move_active(app) {
        let made = match (app.map.drag, p.ctx().input(|i| i.pointer.latest_pos())) {
            (Some((_, DragKind::MoveScan { grab, quad, turn, from, .. })), Some(at)) => {
                let snap = p.ctx().input(|i| i.modifiers.shift);
                crate::georefscan::dragged(grab, quad, turn, from, at, snap).map(|(quad, _)| quad)
            }
            _ => None,
        };
        let turn = crate::analysispane::georef_scan_turn(app);
        if let Some(quad) = made.or_else(|| scan_quad(app, rect, bbox).map(|q| crate::georefscan::turned(q, turn))) {
            crate::georefscan::paint(p, quad, made.is_some());
        }
    }
    // The point being dragged follows the pointer, in its own color.
    if let (Some((_, DragKind::GeorefMark { map, .. })), Some(at)) = (app.map.drag, p.ctx().input(|i| i.pointer.latest_pos())) {
        p.circle_stroke(at, 8.0, Stroke::new(2.0, if map { crate::georefmarks::MAP } else { crate::georefmarks::IMAGE }));
    }
    // Points picked for a workflow.
    if let Some(pick) = &app.workflow.pick {
        let pts = pick.points.clone();
        // A Georeference pick's two clicks make the table's next row.
        let georef = pick.purpose == crate::analysispane::GCP_PURPOSE;
        for (i, c) in pts.iter().enumerate() {
            if let Some(sp) = lonlat_to_screen(app, rect, *c) {
                let n = if georef { app.workflow.georef.len() + 1 } else { i + 1 };
                // The second click of a Georeference pick is the map point: a square, as the table's rows draw it.
                let color = if georef && i == 1 { crate::georefmarks::MAP } else { crate::georefmarks::IMAGE };
                if georef && i == 1 {
                    crate::georefmarks::square(p, sp, color, Color32::WHITE);
                } else {
                    p.circle_filled(sp, 6.0, color);
                    p.circle_stroke(sp, 6.0, Stroke::new(1.5, Color32::WHITE));
                }
                p.text(sp + vec2(9.0, -9.0), Align2::LEFT_BOTTOM, n.to_string(), semibold(11.0), color);
            }
        }
    }
    // Where a click would snap to.
    if app.session.map().editing.snapping.enabled
        && (app.session.tool.creates()
            || app.session.tool.draws_edit()
            || matches!(app.session.tool, Tool::Graphic(_) | Tool::Measure | Tool::MeasureArea)
            || app.map.vertex_drag.is_some())
        && let Some(c) = app.map.pointer_lonlat
        && let Some(at) = {
            let cam = app.session.map().camera;
            let key = [c.x, c.y, cam.center.x + cam.center.y * 1e-3, cam.res, app.session.revision as f64];
            match (&app.map.vertex_drag, &app.map.snap) {
                // A dragged vertex has snapped already (leaving its own feature out), in view
                // coordinates.
                (Some(d), _) => d.snapped_lonlat,
                (None, Some((k, at))) if *k == key => *at,
                _ => {
                    // Asked directly, not as a command: commands mark the map changed.
                    let at = rustgis_engine::cmd::design::snap_at(&mut app.session, c).map(|(at, _)| at);
                    app.map.snap = Some((key, at));
                    at
                }
            }
        }
        && let Some(sp) = lonlat_to_screen(app, rect, at)
    {
        let magenta = Color32::from_rgb(0xD0, 0x2A, 0xB0);
        p.circle_stroke(sp, 7.0, Stroke::new(2.0, magenta));
        p.circle_filled(sp, 2.5, magenta);
    }
    // A dragged rectangle, circle or ellipse previews as its outline.
    let tool = app.session.tool;
    let mut previewed = false;
    if selection_tool(tool) && !app.map.sketch.is_empty() {
        selection_preview(app, p, rect, t);
        previewed = true;
    }
    if !app.map.sketch.is_empty()
        && let Some(shape) = drag_shape(tool).filter(|s| !matches!(*s, "freehand" | "lasso"))
    {
        // Rectangles, circles, ellipses and pictures preview as the outline they are added with
        // (`"frame": "view"`): on a map in another projection, or turned, that is what was dragged.
        let green = Color32::from_rgb(0x16, 0x9A, 0x5A);
        let stroke = Stroke::new(2.0, green);
        let outline = rustgis_engine::cmd::graphics::dragged_outline(&app.session, shape, &app.map.sketch);
        let pts: Vec<Pos2> = outline.iter().flatten().filter_map(|c| lonlat_to_screen(app, rect, *c)).collect();
        // A picture is drawn upright on screen between its box's north-west and south-east
        // corners (render's picture graphics), so it previews as that, turned map or not.
        let picture = outline
            .as_deref()
            .filter(|_| shape == "picture")
            .map(|cs| {
                cs.iter().fold(Extent::EMPTY, |mut e, c| {
                    e.expand(*c);
                    e
                })
            })
            .filter(|e| !e.is_empty())
            .and_then(|e| {
                Some((
                    lonlat_to_screen(app, rect, Coord::new(e.min_x, e.max_y))?,
                    lonlat_to_screen(app, rect, Coord::new(e.max_x, e.min_y))?,
                ))
            });
        if let Some((a, b)) = picture {
            p.rect_stroke(Rect::from_two_pos(a, b), 0.0, stroke, egui::StrokeKind::Middle);
        } else if shape != "picture" && pts.len() == outline.as_ref().map_or(0, Vec::len) && pts.len() >= 3 {
            p.add(egui::Shape::closed_line(pts, stroke));
        } else if let (Some(a), Some(b)) = (
            app.map.sketch.first().and_then(|c| lonlat_to_screen(app, rect, *c)),
            app.map.sketch.last().and_then(|c| lonlat_to_screen(app, rect, *c)),
        ) {
            // Not a shape yet (a click without a drag), or partly off the map: the drag itself.
            p.rect_stroke(Rect::from_two_pos(a, b), 0.0, stroke, egui::StrokeKind::Middle);
        }
        previewed = true;
    }
    // Sketch.
    if !app.map.sketch.is_empty() && !previewed {
        let mut pts: Vec<Coord> = app.map.sketch.clone();
        if !app.map.sketch_done
            && let Some(c) = app.map.pointer_lonlat
        {
            pts.push(c);
        }
        let closed = matches!(tool, Tool::MeasureArea | Tool::CreatePolygon | Tool::Graphic("polygon" | "lasso"));
        let placed: Vec<Option<Pos2>> = pts.iter().map(|c| lonlat_to_screen(app, rect, *c)).collect();
        let screen: Vec<Pos2> = placed.iter().flatten().copied().collect();
        let color =
            if tool.creates() || tool.draws_edit() { Color32::from_rgb(0x16, 0x9A, 0x5A) } else { Color32::from_rgb(0xE5, 0x6A, 0x1A) };
        let all_visible = screen.len() == placed.len();
        if closed && all_visible && screen.len() >= 3 {
            p.add(egui::Shape::closed_line(screen.clone(), Stroke::new(2.0, color)));
        } else {
            // On the globe a vertex behind the horizon breaks the outline rather than joining its
            // neighbours across the disc.
            for run in placed.split(|s| s.is_none()) {
                let run: Vec<Pos2> = run.iter().flatten().copied().collect();
                if run.len() >= 2 {
                    p.add(egui::Shape::line(run, Stroke::new(2.0, color)));
                }
            }
        }
        for s in &screen {
            p.circle_filled(*s, 3.5, Color32::WHITE);
            p.circle_stroke(*s, 3.5, Stroke::new(1.5, color));
        }
        if matches!(tool, Tool::Measure | Tool::MeasureArea) && pts.len() >= 2 {
            // On the map's body: the Earth measures on the WGS 84 ellipsoid, so the panel agrees
            // with the geoprocessing tools (#939); another body measures on its sphere and scales.
            let body = app.session.map().body();
            // A local engineering drawing (#1971) measures on its own plane, in its metres: Web
            // Mercator's, which it is laid on.
            let engineering = app.session.map().projection == rustgis_engine::map::Projection::Engineering;
            let on_plane = |pts: &[Coord]| pts.iter().map(|c| rustgis_engine::geom::lonlat_to_merc_unclamped(*c)).collect::<Vec<_>>();
            #[expect(clippy::disallowed_methods, reason = "another body measures on its sphere, scaled by `Body`")]
            let measure_length = |pts: &[Coord]| {
                if engineering {
                    rustgis_engine::data::Geometry::Line(vec![on_plane(pts)])
                        .planar_measure(rustgis_engine::data::Measure::Length)
                        .unwrap_or(0.0)
                } else if body.is_earth() {
                    wgs84_length_m(pts)
                } else {
                    body.length(geodesic_length_m(pts))
                }
            };
            // Perimeter and area in the map body's measurement model.
            #[expect(clippy::disallowed_methods, reason = "another body measures on its sphere, scaled by `Body`")]
            let measure_ring = |ring: &[Coord]| {
                if engineering {
                    let g = rustgis_engine::data::Geometry::Polygon(vec![vec![on_plane(ring)]]);
                    let measure = |m| g.planar_measure(m).unwrap_or(0.0);
                    (measure(rustgis_engine::data::Measure::Perimeter), measure(rustgis_engine::data::Measure::Area))
                } else if body.is_earth() {
                    wgs84_ring_perimeter_area_m2(ring)
                } else {
                    (body.length(geodesic_ring_perimeter_m(ring)), body.area(geodesic_ring_area_m2(ring)))
                }
            };
            let text = if tool == Tool::Measure {
                let seg = pts.len().checked_sub(2).and_then(|i| pts.get(i..)).map(measure_length).unwrap_or(0.0);
                crate::i18n::fmt(
                    "Total {total}   ·   Segment {segment}",
                    &[
                        ("total", &crate::measure_units::distance(measure_length(&pts), app.ui.measurement_imperial)),
                        ("segment", &crate::measure_units::distance(seg, app.ui.measurement_imperial)),
                    ],
                )
            } else {
                let mut ring = pts.clone();
                if let Some(f) = ring.first().copied() {
                    ring.push(f);
                }
                let (perimeter, area) = measure_ring(&ring);
                if !engineering && rustgis_engine::geom::ring_area_is_ambiguous(&ring) {
                    crate::i18n::fmt(
                        "Area cannot be measured: ring winds beyond one whole surface · Perimeter {perimeter}",
                        &[("perimeter", &crate::measure_units::distance(perimeter, app.ui.measurement_imperial))],
                    )
                } else if !engineering && body.is_earth() && rustgis_engine::geom::ring_loop_is_refused(&ring) {
                    crate::i18n::fmt(
                        "Area cannot be measured: the ring goes around a pole with two sides each about half the Earth, or winds around it more than 16 times · Perimeter {perimeter}",
                        &[("perimeter", &crate::measure_units::distance(perimeter, app.ui.measurement_imperial))],
                    )
                } else if !area.is_finite() {
                    crate::i18n::fmt(
                        "Area cannot be measured from these coordinates · Perimeter {perimeter}",
                        &[("perimeter", &crate::measure_units::distance(perimeter, app.ui.measurement_imperial))],
                    )
                } else {
                    crate::i18n::fmt(
                        "Area {area}   ·   Perimeter {perimeter}",
                        &[
                            ("area", &crate::measure_units::area(area, app.ui.measurement_imperial)),
                            ("perimeter", &crate::measure_units::distance(perimeter, app.ui.measurement_imperial)),
                        ],
                    )
                }
            };
            let anchor = pos2(rect.center().x, rect.min.y + 22.0);
            let galley = p.layout_no_wrap(text, semibold(12.5), t.text);
            let bg = Rect::from_center_size(anchor, galley.size() + vec2(24.0, 12.0));
            p.rect_filled(bg, CornerRadius::same(14), t.menu);
            p.rect_stroke(bg, CornerRadius::same(14), Stroke::new(1.0, t.border_strong), egui::StrokeKind::Inside);
            p.galley(bg.center() - galley.size() / 2.0, galley, t.text);
        }
    }
    // Hint for the active tool.
    let hint = match app.session.tool {
        Tool::Measure => Some("Click to add points · double-click to finish · Esc to stop"),
        Tool::MeasureArea => Some("Click the corners of the area · double-click to finish"),
        Tool::CreatePoint => Some("Click the map to add a point"),
        Tool::CreateLine => Some("Click to add vertices · double-click to finish the line"),
        Tool::CreatePolygon => Some("Click to add vertices · double-click to close the polygon"),
        Tool::CutPolygon => Some("Draw a line across the selected polygons · double-click to cut them"),
        Tool::Reshape => Some("Draw a line across the selected feature's edge · double-click to reshape it"),
        Tool::Select => Some("Click or drag a box · Shift adds · Ctrl removes"),
        Tool::SelectPolygon => {
            Some("Click vertices · click the start or double-click to select · Shift adds · Ctrl/Cmd removes · Esc cancels")
        }
        Tool::SelectLasso => Some("Drag an area · release to select · Shift adds · Ctrl/Cmd removes · Esc cancels"),
        Tool::SelectRadius => Some("Type a radius and click the centre, or drag · Shift adds · Ctrl/Cmd removes · Esc cancels"),
        Tool::EditVertices if app.map.vertex.is_some() => {
            Some("Drag a vertex to move it · click an edge to add one · Delete removes the chosen vertex")
        }
        Tool::EditVertices => Some("Click a feature, then drag its vertices · click an edge to add one"),
        Tool::Circle => Some("Drag centre to edge · radius handle resizes · Space or middle-drag pans · Alt-click cycles overlaps"),
        Tool::RotatedBox => Some("Drag a box · paddle rotates · Shift snaps · Space or middle-drag pans · Alt-click cycles overlaps"),
        Tool::ZoomIn => Some("Drag a box or click to zoom in"),
        Tool::MoveLabel => Some(match app.map.moving_label.as_ref().filter(|m| m.along.is_some()) {
            Some(m) if m.slides => "Sliding along the line · hold Alt to move it anywhere",
            Some(_) => "Moving freely · let go of Alt to slide it along its line",
            None => "Drag a label to where it should be · drag the map to pan · Esc to stop",
        }),
        Tool::Graphic("point") => Some("Click the map to place a point"),
        Tool::Graphic("text") => Some("Click the map to place text"),
        Tool::Graphic("line" | "curve") => Some("Click to add vertices · double-click to finish"),
        Tool::Graphic("polygon") => Some("Click to add vertices · double-click to close"),
        Tool::Graphic("freehand" | "lasso") => Some("Drag to draw"),
        Tool::Graphic("circle") => Some("Drag from the centre out"),
        Tool::Graphic(_) => Some("Drag a box"),
        Tool::Explore => None,
    };
    let measuring = !app.map.sketch.is_empty() && matches!(app.session.tool, Tool::Measure | Tool::MeasureArea);
    // A plugin's pick waiting for the map says what it waits for instead.
    let hint = crate::pluginpanel::pick_hint(app).or_else(|| hint.filter(|_| !measuring).map(|h| tl!(h).to_string()));
    if let Some(h) = hint {
        // Clear of the scale bar at the bottom left: between it and the same room on the right,
        // wrapped to fit; on a map too narrow for that, above it.
        let room = rect.width() - 2.0 * SCALE_BAR_ROOM;
        let (wrap, bottom) = if room >= 160.0 { (room - 22.0, rect.max.y - 13.5) } else { (rect.width() - 62.0, rect.max.y - 48.0) };
        let g = p.layout(h, regular(12.0), Color32::WHITE, wrap.max(60.0));
        let size = g.size() + vec2(22.0, 10.0);
        let bg = Rect::from_min_size(pos2(rect.center().x - size.x / 2.0, bottom - size.y), size);
        p.rect_filled(bg, CornerRadius::same(12), Color32::from_black_alpha(160));
        p.galley(bg.center() - g.size() / 2.0, g, Color32::WHITE);
    }
    // The place or coordinate the search box went to.
    if let Some((c, name)) = &app.ui.search.marker
        && let Some(sp) = lonlat_to_screen(app, rect, *c)
        && rect.contains(sp)
    {
        crate::searchbox::paint_marker(p, sp, name, t);
    }
    scale_bar(app, p, rect, t);
    // The arrow points north, leaning back with the map's tilt; on a turned or tilted map clicking
    // it faces north and looks straight down again.
    let cam = app.session.map().camera;
    let (bearing, pitch) = (cam.bearing, cam.pitch);
    // Facing north the corner stays the map's (identify, select and sketch clicks land there).
    if bearing != 0.0 || pitch != 0.0 {
        let hit = ui
            .interact(north_arrow_rect(rect), egui::Id::unique("map_north_arrow"), Sense::click())
            .on_hover_text(tl!("Reset north"))
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if hit.clicked() {
            let _ = app.run("map.resetNorth", json!({}));
        }
    }
    north_arrow(p, rect, t, bearing, pitch);
    // Attribution.
    let att = attribution(app.session.map(), &app.map.attribution);
    if !att.is_empty() {
        let g = p.layout(att, regular(10.5), t.text_dim, (rect.width() - 240.0).max(120.0));
        let r = Rect::from_min_size(pos2(rect.max.x - g.size().x - 14.0, rect.max.y - g.size().y - 6.0), g.size() + vec2(10.0, 4.0));
        p.rect_filled(r, CornerRadius::same(3), t.ribbon.gamma_multiply(0.75));
        p.galley(r.min + vec2(5.0, 2.0), g, t.text_dim);
    }
    // Navigation buttons (zoom in/out/full) in the top-right corner. A shell with its own
    // interface has none: a finger pinches to zoom, and the shell offers Full Extent.
    if app.chrome.is_none() {
        navigation(app, ui, p, rect, t);
    }
}

/// The navigation buttons' top below the map's, their size and the step from one to the next.
const NAVIGATION_TOP: f32 = 12.0;
const NAVIGATION_SIZE: f32 = 32.0;
const NAVIGATION_STEP: f32 = 38.0;
/// How far below the map's top the three navigation buttons reach.
const NAVIGATION_BOTTOM: f32 = NAVIGATION_TOP + 2.0 * NAVIGATION_STEP + NAVIGATION_SIZE;

/// The map's Zoom In, Zoom Out and Full Extent buttons, in the top-right corner of `rect`.
fn navigation(app: &mut RustGisApp, ui: &mut Ui, p: &egui::Painter, rect: Rect, t: &Tokens) {
    let mut y = rect.min.y + NAVIGATION_TOP;
    for (icon, id, tip) in
        [("zoom_in", "map.zoomIn", "Zoom in"), ("zoom_out", "map.zoomOut", "Zoom out"), ("zoom_full", "map.zoomFull", "Full extent")]
    {
        let r = Rect::from_min_size(pos2(rect.max.x - NAVIGATION_TOP - NAVIGATION_SIZE, y), vec2(NAVIGATION_SIZE, NAVIGATION_SIZE));
        let resp = ui.interact(r, egui::Id::unique(("nav", id)), Sense::click());
        p.rect_filled(r, CornerRadius::same(8), if resp.hovered() { t.hover } else { t.ribbon });
        p.rect_stroke(r, CornerRadius::same(8), Stroke::new(1.0, t.border_strong), egui::StrokeKind::Inside);
        icons::paint(p, r.shrink(7.0), icon, t.icon, t.accent);
        if resp.on_hover_text(tl!(tip)).clicked() {
            let _ = app.run(id, Value::Null);
            app.map.dismiss_popup();
        }
        y += NAVIGATION_STEP;
    }
}

fn scale_bar(app: &RustGisApp, p: &egui::Painter, rect: Rect, t: &Tokens) {
    // A map too short for both, such as the strip above a phone's full-height sheet, keeps the
    // north arrow: the bar would sit on it.
    if rect.height() < SCALE_BAR_MIN_HEIGHT {
        return;
    }
    let m_per_pt = app.session.map().ground_res();
    let d = crate::measure_units::scale_distance(m_per_pt * 130.0, app.ui.measurement_imperial);
    if d <= 0.0 {
        return;
    }
    let len = (d / m_per_pt) as f32;
    let x0 = rect.min.x + 18.0;
    let y0 = rect.max.y - 22.0;
    let bg = Rect::from_min_max(pos2(x0 - 8.0, y0 - 20.0), pos2(x0 + len + 10.0, y0 + 10.0));
    p.rect_filled(bg, CornerRadius::same(5), t.ribbon.gamma_multiply(0.85));
    for i in 0..4 {
        let seg = Rect::from_min_size(pos2(x0 + len * i as f32 / 4.0, y0), vec2(len / 4.0, 5.0));
        p.rect_filled(seg, 0.0, if i % 2 == 0 { t.text } else { t.ribbon });
    }
    p.rect_stroke(Rect::from_min_size(pos2(x0, y0), vec2(len, 5.0)), 0.0, Stroke::new(1.0, t.text), egui::StrokeKind::Middle);
    p.text(pos2(x0, y0 - 3.0), Align2::LEFT_BOTTOM, "0", regular(10.5), t.text);
    p.text(
        pos2(x0 + len, y0 - 3.0),
        Align2::RIGHT_BOTTOM,
        crate::measure_units::distance(d, app.ui.measurement_imperial),
        regular(10.5),
        t.text,
    );
}

/// How far from the map's left edge the scale bar reaches at most, with a gap: its bar is up to 130
/// points long, from 18 in, on a background 10 wider.
const SCALE_BAR_ROOM: f32 = 168.0;

/// The shortest map with room for the north arrow (top left, to 51 points down) and the scale
/// bar (its 42 points at the bottom left) apart.
const SCALE_BAR_MIN_HEIGHT: f32 = 100.0;

fn north_arrow_rect(rect: Rect) -> Rect {
    Rect::from_center_size(pos2(rect.min.x + 30.0, rect.min.y + 34.0), vec2(34.0, 34.0))
}

/// The north arrow, turned to point north on a map facing `bearing` and foreshortened by its
/// `pitch`.
fn north_arrow(p: &egui::Painter, rect: Rect, t: &Tokens, bearing: f64, pitch: f64) {
    let c = north_arrow_rect(rect).center();
    let (sn, cs) = (-bearing.to_radians() as f32).sin_cos();
    let k = (pitch.to_radians().cos() as f32).max(0.3);
    let at = |x: f32, y: f32| {
        let (x, y) = (x * cs - y * sn, x * sn + y * cs);
        c + vec2(x, y * k)
    };
    p.circle_filled(c, 17.0, t.ribbon.gamma_multiply(0.85));
    p.circle_stroke(c, 17.0, Stroke::new(1.0, t.border_strong));
    p.add(egui::Shape::convex_polygon(vec![at(0.0, -12.0), at(6.0, 6.0), at(0.0, 2.5)], t.text, Stroke::NONE));
    p.add(egui::Shape::convex_polygon(vec![at(0.0, -12.0), at(0.0, 2.5), at(-6.0, 6.0)], t.text.gamma_multiply(0.4), Stroke::NONE));
    p.text(at(0.0, 11.5), Align2::CENTER_CENTER, "N", semibold(8.5), t.text);
}

/// Where a popup result's feature lives.
enum Home<'a> {
    /// Nothing to check it against (no layer id).
    NoLayer,
    /// Its layer has been removed.
    LayerGone,
    Layer(&'a rustgis_engine::map::Layer),
}

/// Keeps the popup to features still on the map (#465): the ones deleted, undone away or in a
/// removed layer leave its list, and it closes when the one it shows is gone or another map is in
/// view. Checked once per change of the session.
fn follow_popup(app: &mut RustGisApp) {
    // Fallback for callers that construct a Popup directly without calling `capture_layers`.
    if let Some(pp) = &mut app.map.popup
        && pp.layer_stamps.is_none()
        && pp.map == app.session.project.active_map
    {
        pp.capture_layers(app.session.map());
    }
    // Check owner-layer stamps before the revision-only return so a streamed read that replaces a
    // layer's features via `sync_source_with` (without bumping `session.revision`) refreshes the
    // popup immediately, while unrelated background `source::wake()` calls leave it open (#2643).
    let stamps_changed = app.map.popup.as_ref().is_some_and(|pp| {
        if pp.map != app.session.project.active_map || pp.opened != app.session.opened {
            return true;
        }
        let map = app.session.map();
        pp.layer_stamps.as_ref().is_some_and(|stamps| {
            stamps.iter().any(|s| {
                map.layer(s.id).is_none_or(|l| {
                    l.instance_id() != s.instance
                        || l.replacement_revision() != s.replacement
                        || !l.dataset.features.allocation_key().ptr_eq(&s.rows)
                })
            })
        })
    });
    if app.map.popup_rev == app.session.revision && !stamps_changed {
        return;
    }
    app.map.popup_rev = app.session.revision;
    let active = app.session.project.active_map;
    let map = app.session.map();
    let Some(pp) = &mut app.map.popup else { return };
    // Another map in view, or another project.
    if pp.map != active || pp.opened != app.session.opened {
        app.map.popup = None;
        return;
    }
    let mut changed_layers = std::collections::HashSet::new();
    let mut reloaded_windowed = std::collections::HashSet::new();
    let mut replaced_instances = std::collections::HashSet::new();
    if let Some(stamps) = &pp.layer_stamps {
        for s in stamps {
            if let Some(l) = map.layer(s.id) {
                if l.instance_id() != s.instance {
                    replaced_instances.insert(s.id);
                    continue;
                }
                let replaced = l.replacement_revision() != s.replacement;
                let rows_changed = replaced || !l.dataset.features.allocation_key().ptr_eq(&s.rows);
                if replaced && l.dataset.windowed {
                    reloaded_windowed.insert(s.id);
                } else if rows_changed {
                    changed_layers.insert(s.id);
                }
            }
        }
    }
    let has_results_array = pp.info.get("results").and_then(Value::as_array).is_some();
    let mut results = pp.info["results"].as_array().cloned().unwrap_or_else(|| vec![pp.info.clone()]);
    let home = |r: &Value| match r.get("layerId").and_then(Value::as_u64) {
        None => Home::NoLayer,
        Some(id) => u32::try_from(id)
            .ok()
            .filter(|id| !replaced_instances.contains(id))
            .and_then(|id| map.layer(id))
            .map_or(Home::LayerGone, Home::Layer),
    };
    // The feature ids sought in each layer, found in one pass over it.
    let mut sought: std::collections::HashMap<u32, std::collections::HashSet<u64>> = Default::default();
    for r in &results {
        if let (Home::Layer(l), Some(fid)) = (home(r), r["fid"].as_u64()) {
            sought.entry(l.id).or_default().insert(fid);
        }
    }
    let mut found = std::collections::HashSet::new();
    let mut refreshed: std::collections::HashMap<(u32, u64), (usize, serde_json::Map<String, Value>)> = Default::default();
    for (id, fids) in &sought {
        if let Some(layer) = map.layer(*id) {
            let refresh = changed_layers.contains(id);
            for (row, f) in layer.dataset.features.rows().enumerate() {
                if !fids.contains(&f.id()) {
                    continue;
                }
                found.insert((*id, f.id()));
                if refresh {
                    let mut attrs = serde_json::Map::new();
                    for (i, field) in layer.dataset.fields.iter().enumerate() {
                        attrs.insert(field.name.clone(), json!(layer.dataset.value(row, i).to_string()));
                    }
                    refreshed.insert((*id, f.id()), (row, attrs));
                }
            }
        }
    }
    let mut attributes_updated = false;
    if !changed_layers.is_empty() {
        for r in &mut results {
            if let (Some(id), Some(fid)) = (r.get("layerId").and_then(Value::as_u64).and_then(|v| u32::try_from(v).ok()), r["fid"].as_u64())
                && let Some((row, attrs)) = refreshed.get(&(id, fid))
                && let Some(obj) = r.as_object_mut()
            {
                obj.insert("row".into(), json!(*row));
                obj.insert("attributes".into(), Value::Object(attrs.clone()));
                attributes_updated = true;
            }
        }
    }
    let here: Vec<bool> = results
        .iter()
        .map(|r| match home(r) {
            // A tile layer's answer, while the layer draws (as `with_answers` keeps them).
            Home::NoLayer => r["tileLayer"].as_str().is_none_or(|name| map.tiles.iter().any(|t| t.name == name && t.draws())),
            Home::LayerGone => false,
            // A streamed layer holds a window of its features: one outside it isn't gone, unless
            // the layer itself was reloaded and its old window cleared (#2643).
            Home::Layer(l) => {
                if reloaded_windowed.contains(&l.id) {
                    false
                } else {
                    r["fid"].as_u64().is_none_or(|fid| l.dataset.windowed || found.contains(&(l.id, fid)))
                }
            }
        })
        .collect();
    let index = pp.index.min(results.len().saturating_sub(1));
    if here.get(index) != Some(&true) {
        app.map.popup = None;
        return;
    }
    if here.iter().all(|h| *h) {
        if attributes_updated {
            let mut info = results.first().cloned().unwrap_or_else(|| pp.info.clone());
            if has_results_array && let Value::Object(o) = &mut info {
                o.insert("results".into(), Value::Array(results));
            }
            pp.info = info;
        }
        pp.capture_layers(map);
        return;
    }
    let kept: Vec<Value> = results.iter().zip(here).filter(|(_, h)| *h).map(|(r, _)| r.clone()).collect();
    let Some(mut info) = kept.first().cloned() else { return };
    pp.index = index_after(&results, index, &kept);
    if let Value::Object(o) = &mut info {
        o.insert("results".into(), Value::Array(kept));
    }
    pp.info = info;
    pp.capture_layers(map);
}

/// Advances one pop-up's landed WMS answers: tells failures, runs the follow-up asks a
/// capabilities answer names, and returns the features the answers found and the asks still to
/// wait for. Shared by the shown pop-up and a pinned pop-up's hidden candidate.
fn process_answers(
    app: &mut RustGisApp,
    lon: f64,
    lat: f64,
    landed: Vec<(String, Vec<String>, bool, Option<String>, Result<(Vec<u8>, Reach), String>)>,
) -> (Vec<Value>, Vec<Ask>) {
    let mut found = Vec::new();
    let mut next = Vec::new();
    // Only answers from layers drawn are shown: one hidden while its answer came would otherwise
    // take the pop-up from a feature in view.
    let exists = |app: &RustGisApp, layer: &str| app.session.map().tiles.iter().any(|t| t.name == layer && t.draws());
    for (layer, also, capabilities, request, r) in landed {
        // Layers removed, renamed or hidden while the answer came: nothing to show, nothing to
        // tell. The first of a service's layers still there takes the capabilities for the rest;
        // capabilities go only to layers still of the service they were asked of (not another
        // layer since given the same name).
        let of_service = |app: &RustGisApp, l: &str| {
            !capabilities
                || app
                    .session
                    .map()
                    .tiles
                    .iter()
                    .find(|t| t.name == l)
                    .and_then(|t| rustgis_engine::data::ogc::wms_layer_of(&t.url))
                    .map(|(c, _)| c)
                    == request
        };
        let mut group = std::iter::once(layer).chain(also).filter(|l| exists(app, l) && of_service(app, l));
        let Some(layer) = group.next() else { continue };
        let also: Vec<String> = group.collect();
        // The fetch's failure, or an answer that isn't text, is told here; the command tells its
        // own errors (naming the layer).
        let text = match r.and_then(|(bytes, reach)| {
            // Capabilities read from the internet hold the requests they name there, as identify's
            // own read does (the layer then lists them with `"public"`).
            if capabilities
                && reach == Reach::Public
                && let Some(caps) = &request
            {
                cache::restrict_to_public(caps);
            }
            rustgis_engine::data::ogc::answer_text(&bytes).map(std::borrow::Cow::into_owned)
        }) {
            Ok(text) => text,
            Err(e) => {
                app.session.notify(crate::i18n::fmt("{layer}: {e}", &[("layer", &layer), ("e", &e)]), true);
                continue;
            }
        };
        let mut replies = Vec::new();
        if capabilities {
            let p = json!({"layer": layer, "lon": lon, "lat": lat, "capabilities": text, "request": true});
            replies.push((layer, app.session.run("identify.featureInfo", &p)));
            // The service's other layers learned their requests from the same capabilities: each is
            // asked whatever became of the first's (one refused, for reaching past its layer, is
            // said by its own command; capabilities that couldn't be read leave the others nothing
            // to ask).
            for other in also {
                let p = json!({"layer": other, "lon": lon, "lat": lat, "request": true});
                let r = app.session.run("identify.featureInfo", &p);
                replies.push((other, r));
            }
        } else {
            // With the request and the point: the service's error in one answer format asks again
            // in the next.
            let p = json!({"layer": layer, "text": text, "url": request, "lon": lon, "lat": lat});
            replies.push((layer.clone(), app.session.run("identify.featureInfo", &p)));
        }
        for (layer, r) in replies {
            // A failure (a request refused because it reaches past the layer, too) was told by the
            // command, as every command's error is.
            let Ok(v) = r else { continue };
            if let Some(url) = v["url"].as_str() {
                let slot = ask_within(&v, url);
                next.push(Ask { layer, also: Vec::new(), capabilities: false, request: Some(url.to_string()), slot });
            }
            found.extend(v["results"].as_array().cloned().unwrap_or_default());
        }
    }
    (found, next)
}

/// Takes the answers that landed out of `asks`: each ask whose slot holds one is removed and
/// its answer returned, with the layer and request it needs to be told apart.
fn take_landed(asks: &mut Vec<Ask>) -> Vec<(String, Vec<String>, bool, Option<String>, Result<(Vec<u8>, Reach), String>)> {
    let mut landed = Vec::new();
    asks.retain_mut(|a| match a.slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
        Some(r) => {
            landed.push((a.layer.clone(), std::mem::take(&mut a.also), a.capabilities, a.request.take(), r));
            false
        }
        None => true,
    });
    landed
}

/// Advances the WMS asks that are still to answer: the shown pop-up's, and — behind a pinned
/// pop-up — a blank click's hidden candidate ([`MapView::pending_identify`]). The candidate is
/// advanced the same way but never disturbs the shown pop-up: a feature among its answers
/// promotes it over the pop-up (the pin re-anchoring to the new feature), asks that come up
/// empty are dropped and leave the pinned pop-up, its selection and its own pixel read as they
/// were.
fn follow_asks(app: &mut RustGisApp, ctx: &egui::Context) {
    let (active, opened) = (app.session.project.active_map, app.session.opened);
    let mut repaint = false;
    let mut drop_candidate = false;
    let mut promote = false;
    'shown: {
        let Some(pp) = &mut app.map.popup else { break 'shown };
        if pp.asks.is_empty() {
            break 'shown;
        }
        // Another map in view, or another project: the answers belong to layers no longer shown, and
        // a layer of the same name there must not take them.
        if pp.map != active || pp.opened != opened {
            app.map.popup = None;
            break 'shown;
        }
        repaint = true;
        let (lon, lat) = (pp.at.x, pp.at.y);
        let landed = take_landed(&mut pp.asks);
        if landed.is_empty() {
            break 'shown;
        }
        let (found, next) = process_answers(app, lon, lat, landed);
        let Some(pp) = &mut app.map.popup else { break 'shown };
        pp.asks.extend(next);
        // Answers that land while the pop-up waits for them: it shows nothing yet, so it opens on the
        // top result, and selects its feature.
        let waited = pp.since.elapsed() < ASK_WAIT;
        if !found.is_empty()
            && let Some(info) = with_answers(app.session.map(), &pp.info, found)
        {
            if waited {
                pp.index = 0;
            } else {
                // The result shown stays shown, wherever the answers went; the first when it was left
                // out (a layer drawn higher answered, with topmost).
                let before = results_of(&pp.info);
                // As the pop-up shows it: an index past the end is the last result.
                let index = pp.index.min(before.len().saturating_sub(1));
                pp.index = index_after(&before, index, info["results"].as_array().map(Vec::as_slice).unwrap_or_default());
            }
            pp.info = info;
            // A popup command's pop-up leaves the selection alone, whichever answer lands.
            if waited && pp.select_owned {
                select_shown(app);
            }
        }
        let Some(pp) = &mut app.map.popup else { break 'shown };
        if pp.asks.is_empty() && !is_found(&pp.info) {
            if app.map.popup_pinned {
                // The user pinned this pop-up while it asked: an empty answer doesn't close it —
                // it says so, instead of asking forever.
                pp.info = json!({"attributes": {tl!("No features found"): ""}});
            } else {
                app.map.popup = None;
            }
        }
    }
    'candidate: {
        // The candidate only lives beside the pinned pop-up it was started beside: whatever
        // closed that pop-up (stale data, a deleted map, the ×) takes the candidate with it.
        if app.map.popup.is_none() {
            drop_candidate = true;
            break 'candidate;
        }
        let Some(probe) = app.map.pending_identify.as_mut() else { break 'candidate };
        // The candidate dies with the map or project it was asked of, as the pop-up does.
        if probe.map != active || probe.opened != opened {
            drop_candidate = true;
            break 'candidate;
        }
        // By its live instance as well: a map removed from under this index leaves another (a
        // duplicate) in its place, and the candidate belongs to the map it was asked of, not to
        // whoever sits at the index now. Renaming keeps the instance; a candidate built without
        // one (a test's) passes as before.
        let same_map = app
            .session
            .project
            .maps
            .get(active)
            .is_some_and(|m| probe.map_instance.as_ref().is_none_or(|instance| m.instance_id() == *instance));
        if !same_map {
            drop_candidate = true;
            break 'candidate;
        }
        let (lon, lat) = (probe.at.x, probe.at.y);
        if !probe.asks.is_empty() {
            repaint = true;
            let landed = take_landed(&mut probe.asks);
            if landed.is_empty() {
                break 'candidate;
            }
            let (found, next) = process_answers(app, lon, lat, landed);
            let Some(probe) = app.map.pending_identify.as_mut() else { break 'candidate };
            probe.asks.extend(next);
            if !found.is_empty()
                && let Some(info) = with_answers(app.session.map(), &probe.info, found)
            {
                probe.info = info;
            }
            // A feature among its answers takes it over as the pop-up; asks that are done and
            // found nothing leave the pinned pop-up exactly as it is.
            if has_results(&probe.info) {
                promote = true;
            } else if probe.asks.is_empty() {
                drop_candidate = true;
            }
            break 'candidate;
        }
        // Its asks are all answered: a feature among them takes it over, or it never will.
        if has_results(&probe.info) {
            promote = true;
        } else {
            drop_candidate = true;
        }
    }
    if drop_candidate {
        app.map.pending_identify = None;
    }
    if promote && let Some(mut probe) = app.map.pending_identify.take() {
        // The pin re-anchors to the feature the candidate found, and stays on. Only an Identify
        // that owns the selection selects what it found; a command's candidate leaves the
        // selection as it is.
        let select_owned = probe.select_owned;
        probe.pin_pos = None;
        probe.capture_layers(app.session.map());
        app.map.popup = Some(probe);
        if select_owned {
            select_shown(app);
        }
    }
    if repaint {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
}

/// The remembered popup size before the corner grip is used: width, height.
const POPUP_LIMIT_DEFAULT: egui::Vec2 = egui::Vec2::new(310.0, 360.0);
/// The smallest size the corner grip can set.
const POPUP_LIMIT_MIN: egui::Vec2 = egui::Vec2::new(240.0, 120.0);
/// Upward travel on frames moving mostly upward that starts shortening a fitting popup, so a tremor doesn't.
const POPUP_GRIP_SHRINK_SLOP: f32 = 2.0;

/// One drag of the popup's corner grip, kept in egui's temp data so the height follows the
/// pointer's travel from where the drag started, not the previous frame's cap.
#[derive(Clone, Copy)]
struct PopupGripDrag {
    /// The height cap the drag follows while active: the remembered cap when it started on
    /// overflowing rows, or the full content height once a fitting popup starts shrinking.
    anchor: f32,
    /// The remembered limit when the drag began, kept so dragging back down restores it.
    original_limit: f32,
    /// The pointer's y relative to the press where the followed travel starts: the drag's first
    /// frame when overflowing, or the start of the buffered upward travel when a fitting popup
    /// starts shrinking.
    start_y: f32,
    /// Upward travel on mostly upward frames, before the slop is passed.
    up: f32,
    /// Whether vertical travel currently drives the height.
    active: bool,
}

fn popup(app: &mut RustGisApp, ui: &mut Ui, rect: Rect) {
    follow_asks(app, ui.ctx());
    follow_popup(app);
    let Some(pp) = &app.map.popup else { return };
    let t = Tokens::get(ui.ctx());
    let at = pp.at;
    let pinned = app.map.popup_pinned;
    // A pinned pop-up stays on screen where it was pinned even when its feature leaves the view;
    // unpinned, it is drawn only while its anchor is in view.
    let anchor_visible = lonlat_to_screen(app, rect, pp.at).filter(|a| rect.contains(*a));
    if !pinned && anchor_visible.is_none() {
        return;
    }
    let mut pin_pos = pp.pin_pos;
    // Waiting for the WMS layers' answers, it shows none of the results yet.
    let asking = pp.asking();
    #[cfg(not(target_arch = "wasm32"))]
    let pixel_control = pp.pixel_read.is_some().then(|| pp.pixel_control.clone());
    let results = if asking { 0 } else { pp.info["results"].as_array().map_or(0, Vec::len) };
    let index = pp.index.min(results.saturating_sub(1));
    let info = if asking {
        Value::Null
    } else if results > 1 {
        pp.info["results"][index].clone()
    } else {
        pp.info.clone()
    };
    let mut step: Option<usize> = None;
    let mut zoom = false;
    // A pixel of a raster of two bands or more: its layer, for the spectral profile.
    let spectral = crate::spectralui::offered(app, &info);
    let mut profile = false;
    // The feature shown, as its layer id and feature id (a raster pixel has no feature id).
    let shown = info["layerId"].as_u64().and_then(|id| u32::try_from(id).ok()).zip(info["fid"].as_u64());
    // Only WMS layers being asked so far, or still waited for: their names.
    let waiting = !is_found(&info);
    let layer = if waiting {
        pp.asks.iter().map(|a| a.layer.as_str()).collect::<Vec<_>>().join(", ")
    } else {
        info["layer"].as_str().unwrap_or("").to_string()
    };
    let mut attrs = info["attributes"].as_object().cloned().unwrap_or_default();
    match info["pixelState"].as_str() {
        Some("pending") if info["overviewPending"] == true => {
            attrs.insert(tl!("Status").into(), json!(tl!("The raster overview is still being read. Identify again when it finishes.")));
        }
        Some("pending") => {
            attrs.insert(tl!("Status").into(), json!(tl!("Reading full-resolution pixel…")));
        }
        Some("failed") => {
            attrs.insert(tl!("Read failed").into(), json!(info["pixelError"].as_str().unwrap_or(tl!("The pixel could not be read"))));
        }
        Some("cancelled") => {
            attrs.insert(tl!("Status").into(), json!(tl!("Pixel read cancelled")));
        }
        Some("no-data") => {
            attrs.insert(tl!("Status").into(), json!(tl!("NoData at full resolution")));
        }
        _ => {}
    }
    if info["rounded"].as_u64().unwrap_or(0) > 0 {
        attrs.insert(tl!("Precision").into(), json!(tl!("Values rounded to f32")));
    }
    // A picture value (a photo's thumbnail) shows as the picture, not as its text.
    let picture_key = attrs.iter().find(|(_, v)| v.as_str().is_some_and(is_picture)).map(|(k, _)| k.clone());
    let picture = picture_key.and_then(|k| attrs.remove(&k)).and_then(|v| v.as_str().map(|s| picture_texture(app, ui.ctx(), s)));
    let picture_is_data = picture.is_some();
    // Without one, a picture from a web address in the values (`image_url`, a `.jpg` address…):
    // fetched as the pop-up opens only from RustGIS's own asset server, from anywhere else only
    // once the user asks; kept for the session. Its address stays in the rows as a link.
    let web_picture = if picture.is_none() {
        crate::popupmedia::picture_link(attrs.iter().filter_map(|(k, v)| Some((k.as_str(), v.as_str()?)))).map(str::to_string)
    } else {
        None
    };
    let picture = match (picture, &web_picture) {
        (Some(Ok(tex)), _) => Some(crate::popupmedia::Shown::Ready(tex)),
        (Some(Err(e)), _) => Some(crate::popupmedia::Shown::Failed(crate::popupmedia::Failure::Fetch(e))),
        (None, Some(url)) => Some(app.map.pictures.show(ui.ctx(), url, crate::popupmedia::fetch)),
        (None, None) => None,
    };
    let mut load_picture = false;
    let title = if waiting {
        tl!("Asking the map service…").to_string()
    } else if info["raster"].as_bool() == Some(true) {
        tl!("Pixel").to_string()
    } else {
        {
            // A field called "name" first, then any name-like one (adm0name, NAME_EN…).
            let named = |exact: bool| {
                attrs.iter().find(|(k, _)| if exact { k.eq_ignore_ascii_case("name") } else { k.to_lowercase().contains("name") })
            };
            named(true).or_else(|| named(false)).and_then(|(_, v)| v.as_str()).unwrap_or(tl!("Feature")).to_string()
        }
    };
    let p = ui.painter();
    if let Some(anchor) = anchor_visible {
        p.circle_filled(anchor, 6.0, Color32::from_rgb(0x00, 0xE5, 0xFF).gamma_multiply(0.5));
        p.circle_stroke(anchor, 6.0, Stroke::new(2.0, Color32::from_rgb(0x00, 0xA8, 0xC0)));
    }
    // The popup is as tall as its rows, up to a limit; the corner grip sets the width and that
    // limit, and both are remembered for the next popup.
    let limit_id = egui::Id::unique("identify_popup_limit");
    let shown_id = egui::Id::unique("identify_popup_shown");
    let space = vec2((rect.width() - 24.0).max(240.0), (rect.height() - 24.0).max(140.0));
    let remembered = ui.ctx().data(|d| d.get_temp::<egui::Vec2>(limit_id)).unwrap_or(POPUP_LIMIT_DEFAULT);
    let limit = remembered.min(space);
    let last_h = ui.ctx().data(|d| d.get_temp::<f32>(shown_id)).unwrap_or(limit.y);
    // As wide as the longest name with room for the values beside it, or wider if remembered so.
    // The values wrap, so a long one (a web address) doesn't widen it. Rows wider than this would
    // widen the frame past the header, whose controls would then stop short of the right edge.
    let value_min_w = 80.0;
    // The rows' margins, the gap between the columns and the solid scroll bar's gutter.
    let beside_w = 26.0 + 12.0 + 10.0;
    let longest_w = attrs.keys().map(|k| crate::widgets::text_w(ui, k, regular(11.5))).fold(0.0_f32, f32::max).ceil();
    let content_w = (longest_w + beside_w + value_min_w).max(limit.x).min(space.x);
    // On a map too narrow for the longest name, the names wrap and the values keep their room.
    let name_w = longest_w.min(content_w - beside_w - value_min_w).max(0.0);
    let clamp_pos = |p: Pos2| {
        pos2(
            p.x.clamp(rect.min.x + 8.0, (rect.max.x - content_w - 12.0).max(rect.min.x + 8.0)),
            p.y.clamp(rect.min.y + 8.0, (rect.max.y - last_h - 12.0).max(rect.min.y + 8.0)),
        )
    };
    let anchored_pos = || {
        let a = anchor_visible.unwrap_or(rect.center());
        clamp_pos(pos2(a.x + 14.0, a.y - 40.0))
    };
    let pos = if pinned {
        let p = clamp_pos(pin_pos.unwrap_or_else(anchored_pos));
        pin_pos = Some(p);
        p
    } else {
        anchored_pos()
    };
    let mut close = false;
    let mut pin_toggle = false;
    let mut new_limit = None;
    let mut height_limited = false;
    // The height the header, picture and rows need at their full content, below the border and
    // gaps: a fitting popup's drawn height, and where the rows stop overflowing.
    let mut content_h = limit.y;
    // Keyed by the feature: egui remembers an area's (and a scroll area's and grid's) size, and
    // the next popup mustn't start from the last one's.
    let key = (&layer, &title, attrs.len());
    let mut drawn = None;
    // In the windows' layer, not above it, so a dialog covers it, whichever opened first (#5850).
    let area = egui::Id::unique(("identify_popup", key));
    let last = app.map.popup.as_mut().and_then(|p| p.area.replace(area));
    if let Some(which) = app.dialogs.open {
        let layer = |id| egui::LayerId::new(egui::Order::Middle, id);
        // A new area goes on top of egui's windows. The dialog is raised over it unless it takes
        // the place of one the user had brought over the dialog.
        let new = !ui.ctx().memory(|m| m.areas().visible_last_frame(&layer(area)));
        let was_over = last.filter(|last| *last != area).is_some_and(|last| {
            let dialog = crate::dialogs::window_layer(which);
            ui.ctx().memory(|m| {
                let at = |l| m.layer_ids().position(|x| x == l);
                at(layer(last)) > at(dialog)
            })
        });
        if new && !was_over {
            app.dialogs.raise_in = 2;
        }
    }
    egui::Area::new(area).fixed_pos(pos).order(egui::Order::Middle).show(ui.ctx(), |ui| {
        // An Area's ui is bounded by last frame's rect, which would keep a popup shortened by the
        // grip from growing again. Bound it by the map view instead: the popup never outgrows the
        // view, so the rows keep their 40px floor even when the header and a picture fill up a
        // small cap, and a shrunk popup can grow back to the full content height.
        ui.set_max_height(rect.height());
        let frame = egui::Frame::NONE
            .fill(t.menu)
            .stroke(Stroke::new(1.0, t.border_strong))
            .corner_radius(CornerRadius::same(10))
            .shadow(egui::Shadow { offset: [0, 6], blur: 20, spread: 0, color: t.shadow })
            .show(ui, |ui| {
                ui.set_width(content_w);
                let header = egui::Frame::NONE
                    .fill(t.pane_header)
                    .corner_radius(CornerRadius { nw: 10, ne: 10, sw: 0, se: 0 })
                    .inner_margin(egui::Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        // Lay out controls first; the title and layer share only the width left.
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                            if ui.add(egui::Button::new(tl!("×")).frame(false)).clicked() {
                                close = true;
                            }
                            #[cfg(not(target_arch = "wasm32"))]
                            if let Some(control) = &pixel_control
                                && ui.button(tl!("Cancel")).clicked()
                            {
                                control.cancel();
                            }
                            // A pixel of several bands: add it to the spectral profile.
                            if spectral.is_some() {
                                let (r, resp) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::click());
                                let ink = if resp.hovered() { t.text } else { t.icon };
                                crate::icons::paint(ui.painter(), r, "chart", ink, t.accent);
                                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tl!("Spectral Profile")));
                                if resp.on_hover_text(tl!("Spectral Profile: chart every band here, and compare points")).clicked() {
                                    profile = true;
                                }
                            }
                            // A feature (not a raster pixel): zoom to it.
                            if shown.is_some() {
                                let (r, resp) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::click());
                                let ink = if resp.hovered() { t.text } else { t.icon };
                                crate::icons::paint(ui.painter(), r, "zoom_sel", ink, t.accent);
                                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tl!("Zoom To")));
                                if resp.on_hover_text(tl!("Zoom To")).clicked() {
                                    zoom = true;
                                }
                            }
                            // Pin the pop-up: it then stays open at this screen position while
                            // the map moves or an empty place is clicked, until pressed again
                            // (or closed with ×). Left of Zoom To in the right-to-left row.
                            {
                                let (r, resp) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::click());
                                if pinned {
                                    ui.painter().rect_filled(r, CornerRadius::same(4), t.accent.gamma_multiply(0.18));
                                    ui.painter().rect_stroke(
                                        r,
                                        CornerRadius::same(4),
                                        Stroke::new(1.0, t.accent.gamma_multiply(0.55)),
                                        egui::StrokeKind::Inside,
                                    );
                                }
                                // Monochrome ink like × and the other header glyphs; the tinted chip and
                                // border (drawn above) show the pinned state instead of recolouring it.
                                let ink = if resp.hovered() { t.text } else { t.icon };
                                crate::icons::paint(ui.painter(), r, "pin", ink, ink);
                                let tip = if pinned { tl!("Unpin Popup") } else { tl!("Pin Popup") };
                                resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, pinned, tip.to_string()));
                                if resp.on_hover_text(tip).clicked() {
                                    pin_toggle = true;
                                }
                            }
                            // Several features identified: step through them.
                            if results > 1 {
                                if ui.add_enabled(index + 1 < results, egui::Button::new("›").frame(false)).clicked() {
                                    step = Some(index + 1);
                                }
                                let n = (index + 1).to_string();
                                let total = results.to_string();
                                ui.label(
                                    egui::RichText::new(crate::i18n::fmt("{n} of {total}", &[("n", &n), ("total", &total)]))
                                        .size(11.0)
                                        .color(t.text_dim),
                                );
                                if ui.add_enabled(index > 0, egui::Button::new("‹").frame(false)).clicked() {
                                    step = Some(index.saturating_sub(1));
                                }
                            }
                            ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                                ui.add(egui::Label::new(egui::RichText::new(&title).font(semibold(14.0))).truncate()).on_hover_text(&title);
                                ui.add(
                                    egui::Label::new(egui::RichText::new(crate::i18n::shaped(&layer)).size(11.0).color(t.text_dim))
                                        .truncate(),
                                )
                                .on_hover_text(crate::i18n::shaped(&layer));
                            });
                        });
                    });
                let mut picture_h = 0.0;
                // What the height limit takes off the picture.
                let mut picture_cut = 0.0;
                if let Some(picture) = &picture {
                    let shown =
                        egui::Frame::NONE.inner_margin(egui::Margin { left: 12, right: 12, top: 8, bottom: 0 }).show(
                            ui,
                            |ui| match picture {
                                crate::popupmedia::Shown::Ready(tex) => {
                                    // As wide as the pop-up, up to half again its own size, and no taller
                                    // than a thumbnail shown that way; one from the web leaves room for
                                    // a few rows under it.
                                    let size = tex.resolution_vec2();
                                    // Within the limit too, past the header and the rows' minimum.
                                    let room = (limit.y - header.response.rect.height() - 40.0).max(40.0);
                                    let base: f32 = if picture_is_data { 240.0 } else { 180.0 };
                                    let tallest = base.min(room);
                                    let scale_to = |h: f32| (ui.available_width() / size.x.max(1.0)).min(h / size.y.max(1.0)).min(1.5);
                                    let scale = scale_to(tallest);
                                    picture_cut = size.y * (scale_to(base) - scale);
                                    ui.add(
                                        egui::Image::new((tex.id(), size * scale))
                                            .corner_radius(CornerRadius::same(6))
                                            .alt_text(tl!("Picture")),
                                    );
                                }
                                // From another server: fetched only when asked, naming who
                                // would be asked.
                                crate::popupmedia::Shown::Offered => {
                                    let host = web_picture.as_deref().and_then(crate::popupmedia::authority).unwrap_or_default();
                                    ui.horizontal_wrapped(|ui| {
                                        let ask = ui.add(egui::Button::new(egui::RichText::new(tl!("Show Picture")).size(11.5)));
                                        let tip = crate::i18n::fmt(
                                            "Fetches the picture from {host}, which learns your IP address and that it was viewed",
                                            &[("host", host)],
                                        );
                                        if ask.on_hover_text(tip).clicked() {
                                            load_picture = true;
                                        }
                                        ui.label(
                                            egui::RichText::new(crate::i18n::fmt("from {host}", &[("host", host)]))
                                                .size(11.0)
                                                .color(t.text_dim),
                                        );
                                    });
                                }
                                crate::popupmedia::Shown::Loading => {
                                    ui.horizontal(|ui| {
                                        ui.spinner();
                                        ui.label(egui::RichText::new(tl!("Loading picture…")).size(11.0).color(t.text_dim));
                                    });
                                }
                                // A picture kept in a value says why it can't be shown, as it always has.
                                crate::popupmedia::Shown::Failed(crate::popupmedia::Failure::Fetch(e)) if picture_is_data => {
                                    ui.label(egui::RichText::new(e.as_str()).size(11.0).color(t.text_dim));
                                }
                                crate::popupmedia::Shown::Failed(f) => {
                                    ui.add(egui::Label::new(egui::RichText::new(f.line()).size(11.0).color(t.text_dim)).wrap());
                                }
                            },
                        );
                    // The rows below take what the picture leaves of the height limit.
                    picture_h = shown.response.rect.height();
                }
                // A solid scroll bar in its own gutter, shown when the rows are taller than the
                // limit (a floating one is invisible until hovered).
                ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
                // Full width, so the scrollbar sits on the right edge; as tall as the rows, up to
                // the limit.
                let rows = egui::ScrollArea::vertical()
                    .id_salt(("popup_rows", key))
                    .auto_shrink([false, true])
                    .max_height((limit.y - header.response.rect.height() - picture_h).max(40.0))
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
                    .show(ui, |ui| {
                        egui::Frame::NONE.inner_margin(egui::Margin { left: 12, right: 14, top: 6, bottom: 12 }).show(ui, |ui| {
                            // The values take the width the names leave, so the stripes reach the scrollbar.
                            let value_w = (ui.available_width() - name_w - 12.0).max(value_min_w);
                            // The key column is as wide as the longest key, even when that is less
                            // than Grid's default minimum column width, or the rows widen the popup
                            // past its header.
                            // A cell of wrapped text starts one line tall: left to itself it takes the
                            // height its row had in the last frame, so a popup made wider would keep
                            // the height its values needed when narrow.
                            let line_h = ui.spacing().interact_size.y;
                            egui::Grid::new(("popup_grid", key))
                                .num_columns(2)
                                .striped(true)
                                .min_col_width(0.0)
                                .spacing(vec2(12.0, 4.0))
                                .show(ui, |ui| {
                                    for (k, v) in &attrs {
                                        let name = egui::Label::new(egui::RichText::new(k).size(11.5).color(t.text_dim));
                                        if name_w < longest_w {
                                            ui.scope(|ui| {
                                                ui.set_width(name_w);
                                                ui.set_max_height(line_h);
                                                ui.add(name.wrap());
                                            });
                                        } else {
                                            ui.add(name);
                                        }
                                        ui.scope(|ui| {
                                            // A fixed column: long values wrap, and the stripes span it.
                                            ui.set_min_width(value_w);
                                            ui.set_max_width(value_w);
                                            ui.set_max_height(line_h);
                                            let text = v.as_str().unwrap_or("");
                                            // A web address is a link that opens in the browser (a new
                                            // tab on the web, so the map stays open).
                                            if let Some(url) = crate::popupmedia::web_link(text) {
                                                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                                                ui.add(
                                                    egui::Hyperlink::from_label_and_url(egui::RichText::new(url).size(11.5), url)
                                                        .open_in_new_tab(true),
                                                )
                                                .context_menu(|ui| {
                                                    if ui.button(tl!("Copy Link")).clicked() {
                                                        ui.ctx().copy_text(url.to_string());
                                                        ui.close();
                                                    }
                                                });
                                            } else {
                                                ui.add(egui::Label::new(egui::RichText::new(text).size(11.5)).wrap());
                                            }
                                        });
                                        ui.end_row();
                                    }
                                });
                        });
                    });
                // +0.5 absorbs sub-pixel rounding, so rows that just fit don't count as overflowing.
                // A picture gives way before the rows do, so one cut short counts too.
                height_limited = picture_cut > 0.5 || rows.content_size.y > rows.inner_rect.height() + 0.5;
                content_h = header.response.rect.height() + picture_h + picture_cut + rows.content_size.y;
            });
        // The corner grip: dragging it sets the width and the height limit.
        let r = frame.response.rect;
        let grip = Rect::from_min_max(r.max - vec2(16.0, 16.0), r.max);
        let resp = ui.interact(grip, egui::Id::unique("identify_popup_grip"), Sense::drag()).on_hover_cursor(egui::CursorIcon::ResizeNwSe);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tl!("Resize Popup")));
        let color = if resp.hovered() || resp.dragged() { t.text } else { t.text_dim };
        for k in [4.0, 8.0, 12.0] {
            ui.painter()
                .line_segment([pos2(r.max.x - 3.0, r.max.y - 3.0 - k), pos2(r.max.x - 3.0 - k, r.max.y - 3.0)], Stroke::new(1.0, color));
        }
        if resp.dragged() {
            let d = resp.drag_delta();
            let total = resp.total_drag_delta().unwrap_or_default();
            let drag_id = egui::Id::unique("identify_popup_grip_drag");
            // One drag keeps the cap it follows from and where its followed travel starts,
            // relative to the press. When the rows overflow, any vertical travel counts (the cap
            // is the drawn height). When they fit, upward travel on frames moving mostly upward
            // is buffered past the slop, so sideways tremor during a width drag leaves the
            // remembered height alone.
            let fresh = |active: bool| PopupGripDrag { anchor: limit.y, original_limit: limit.y, start_y: total.y - d.y, up: 0.0, active };
            let mut drag = if resp.drag_started() {
                fresh(height_limited)
            } else {
                ui.ctx().data(|m| m.get_temp::<PopupGripDrag>(drag_id)).unwrap_or_else(|| fresh(height_limited))
            };
            if !drag.active {
                // A mostly sideways frame is width travel: its vertical part is drift and drops
                // out of the buffer, so only genuinely upward motion starts a shrink.
                if d.y.abs() > d.x.abs() && height_limited {
                    // Narrowed since the press, the rows wrapped past the limit: from here on they
                    // overflow, as if the drag had started so.
                    drag = fresh(true);
                } else if d.y.abs() > d.x.abs() {
                    drag.up = (drag.up - d.y).max(0.0);
                    if d.y < 0.0 && drag.up >= POPUP_GRIP_SHRINK_SLOP {
                        drag.active = true;
                        drag.anchor = content_h;
                        // The pointer's y before the buffered upward travel: current = start - up.
                        drag.start_y = total.y + drag.up;
                        drag.up = 0.0;
                    }
                } else if d.x != 0.0 {
                    drag.up = 0.0;
                }
            }
            // From the width shown, which the names can hold wider than the remembered one. Dragged
            // narrower than they allow, it keeps the remembered width.
            let w = if d.x > 0.0 { content_w + d.x } else { limit.x.min(content_w + d.x) };
            let h = if drag.active {
                let cap = drag.anchor + (total.y - drag.start_y);
                // Below the full content height the popup follows the slot; above it the rows fit
                // and a larger remembered cap is kept, so dragging back up shrinks through the same
                // height instead of snapping.
                if cap < content_h { cap } else { drag.original_limit.max(cap) }
            } else {
                limit.y
            };
            let mut new = vec2(w, h).clamp(POPUP_LIMIT_MIN, space);
            // A side the drag leaves alone keeps what is remembered, not what a small map cut it to.
            if new.x == limit.x {
                new.x = remembered.x;
            }
            if new.y == limit.y {
                new.y = remembered.y;
            }
            new_limit = Some(new);
            ui.ctx().data_mut(|m| m.insert_temp(drag_id, drag));
        }
        ui.ctx().data_mut(|d| d.insert_temp(shown_id, r.height()));
        drawn = Some((ui.layer_id(), r));
    });
    // The pop-up is the map's: a press in it leaves the layer list, as one on the map does.
    if let Some((layer, r)) = drawn {
        app.ui.in_use.drawn(crate::inuse::Pane::View, layer, r);
    }
    if let Some(l) = new_limit {
        ui.ctx().data_mut(|d| d.insert_temp(limit_id, l));
    }
    if let (true, Some(url)) = (load_picture, &web_picture) {
        app.map.pictures.accept(url, crate::popupmedia::fetch);
        ui.ctx().request_repaint();
    }
    // Zooms to the feature shown, found by its id, as Zoom To Selection does: the selection and
    // the undo history are left as they are.
    if let (true, Some((id, fid))) = (zoom, shown) {
        let extent =
            app.session.map().layer(id).and_then(|l| l.dataset.features.rows().position(|f| f.id() == fid).map(|row| l.rows_extent([row])));
        if let Some(e) = extent.filter(|e| !e.is_empty()) {
            // One point goes to the point scale, as Zoom To Selection takes it.
            if e.width() == 0.0 && e.height() == 0.0 {
                app.session.zoom_to_point(e.center(), &e);
            } else {
                app.session.zoom_to(&e);
            }
        }
    }
    if let (true, Some(id)) = (profile, spectral) {
        crate::spectralui::from_identify(app, id, at);
    }
    if pinned && let Some(pp) = &mut app.map.popup {
        pp.pin_pos = pin_pos;
    }
    if pin_toggle {
        let now = !app.map.popup_pinned;
        app.map.popup_pinned = now;
        if let Some(pp) = &mut app.map.popup {
            // Pin where the panel is now (not at its anchor); unpinned it follows the anchor again.
            pp.pin_pos = if now { Some(pos) } else { None };
        }
        // Unpinning also lets go of a blank click's hidden candidate: the next empty place closes
        // the pop-up, as it did before the pin.
        if !now {
            app.map.pending_identify = None;
        }
    }
    if close {
        app.map.popup = None;
        // × also lets go of the candidate a blank click was waiting on: the next pop-up starts
        // clean.
        app.map.pending_identify = None;
    } else if let (Some(i), Some(pp)) = (step, &mut app.map.popup) {
        pp.index = i;
        select_shown(app);
    }
}

/// Selects the feature a click's identify shows first. One that isn't a map layer's row (a
/// raster's pixel drawn over a polygon (#2488), a tile layer's feature, or nothing yet while WMS
/// layers are asked) clears the selection, as an empty click does and as browsing the pop-up to it
/// does ([`select_shown`]): the selection is what the pop-up shows.
fn select_first_found(app: &mut RustGisApp, v: &Value) {
    if let (Some(id), Some(row)) = (v["layerId"].as_u64(), v["row"].as_u64()) {
        let _ = app.session.run("select.rows", &json!({"layer": id, "rows": [row]}));
    } else {
        clear_selection_quietly(app);
    }
}

/// Selects the feature the pop-up shows, as after the click. Not through `select.rows`: browsing
/// a pop-up mustn't fill the undo history; the new revision redraws the map. Found again by its
/// feature id: a streamed layer may have read another window since the click, moving the feature
/// to another row (or out of the layer: then nothing is selected).
fn select_shown(app: &mut RustGisApp) {
    let Some(pp) = &app.map.popup else { return };
    let shown = pp.info["results"].get(pp.index).and_then(|r| Some((u32::try_from(r["layerId"].as_u64()?).ok()?, r["fid"].as_u64()?)));
    let found = shown.and_then(|(id, fid)| {
        let row = app.session.map().layer(id)?.dataset.features.rows().position(|f| f.id() == fid)?;
        Some((id, row))
    });
    if let Some((id, row)) = found {
        rustgis_engine::cmd::select::set(&mut app.session, id, vec![row], rustgis_engine::cmd::select::Mode::New);
    } else {
        rustgis_engine::cmd::select::clear(&mut app.session);
    }
    app.session.revision = app.session.revision.wrapping_add(1);
}

/// Whether an attribute value is a picture (a `data:image/jpeg`, `png` or `webp` address, as a
/// photo's thumbnail is kept).
pub(crate) fn is_picture(v: &str) -> bool {
    ["data:image/jpeg;base64,", "data:image/png;base64,", "data:image/webp;base64,"].iter().any(|p| v.starts_with(p))
}

/// The texture of a picture value, decoded once and kept while the same value is shown.
fn picture_texture(app: &mut RustGisApp, ctx: &egui::Context, value: &str) -> Result<egui::TextureHandle, String> {
    use base64::Engine;
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    value.hash(&mut h);
    let key = h.finish();
    if let Some((k, t)) = &app.map.picture
        && *k == key
    {
        return t.clone();
    }
    // Pictures kept with features are small (thumbnails); anything large isn't decoded here.
    let decoded = (|| {
        let data = value.split_once(",").map(|(_, d)| d).ok_or("not a picture")?;
        if data.len() > 4 << 20 {
            return Err("the picture is too large to show".to_string());
        }
        let bytes = base64::engine::general_purpose::STANDARD.decode(data).map_err(|e| e.to_string())?;
        let img = decode_picture(&bytes)?;
        let (w, h) = (img.width() as usize, img.height() as usize);
        let color = egui::ColorImage::from_rgba_unmultiplied([w, h], img.as_raw());
        Ok(ctx.load_texture("identify_picture", color, egui::TextureOptions::LINEAR))
    })();
    app.map.picture = Some((key, decoded.clone()));
    decoded
}

/// The largest picture the identify popup decodes, pixels a side.
pub(crate) const MAX_PICTURE_SIDE: u32 = 2048;
/// The most memory decoding a picture for the identify popup may take, in bytes.
pub(crate) const MAX_PICTURE_ALLOC: u64 = 64 << 20;

/// A picture kept with a feature, decoded for the identify popup. A project's value is hostile:
/// its size is checked before anything is decoded, so a small compressed picture can't unpack
/// into a huge one.
pub(crate) fn decode_picture(bytes: &[u8]) -> Result<image::RgbaImage, String> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().map_err(|e| e.to_string())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_PICTURE_SIDE);
    limits.max_image_height = Some(MAX_PICTURE_SIDE);
    limits.max_alloc = Some(MAX_PICTURE_ALLOC);
    reader.limits(limits);
    let bad = || "the picture is too large to show, or isn't one".to_string();
    // The decoder keeps pixels as stored: the picture is turned as its Orientation tag says (a
    // phone's photo is often stored sideways).
    let mut decoder = reader.into_decoder().map_err(|_| bad())?;
    let orientation = image::ImageDecoder::orientation(&mut decoder).map_err(|_| bad())?;
    let mut img = image::DynamicImage::from_decoder(decoder).map_err(|_| bad())?;
    img.apply_orientation(orientation);
    Ok(img.to_rgba8())
}

/// The on-screen navigator: a north compass, zoom in and out, and four pan arrows.
fn navigator(app: &mut RustGisApp, ui: &mut Ui, p: &egui::Painter, rect: Rect, t: &Tokens) {
    let c = pos2(rect.min.x + 52.0, rect.min.y + 112.0);
    p.circle_filled(c, 34.0, t.ribbon.gamma_multiply(0.92));
    p.circle_stroke(c, 34.0, Stroke::new(1.0, t.border_strong));
    let (w, h) = (rect.width() as f64, rect.height() as f64);
    // Each button is an egui widget above the map, so its clicks are its own (not the map's
    // identify, select or sketch) and popups over it get theirs first.
    let button = |ui: &mut Ui, r: Rect, id: &str| ui.interact(r, ui.scope_id().with(("navigator", id)), Sense::click()).clicked();
    for (dir, (dx, dy)) in [("n", (0.0, -1.0)), ("s", (0.0, 1.0)), ("e", (1.0, 0.0)), ("w", (-1.0, 0.0))] {
        let tip = c + vec2(dx, dy) * 28.0;
        let base = c + vec2(dx, dy) * 18.0;
        let side = vec2(-dy, dx) * 6.0;
        let col = if dir == "n" { Color32::from_rgb(0xD1, 0x3C, 0x3C) } else { t.text_dim };
        p.add(egui::Shape::convex_polygon(vec![tip, base + side, base - side], col, Stroke::NONE));
        if button(ui, Rect::from_center_size(c + vec2(dx, dy) * 23.0, vec2(18.0, 18.0)), dir) {
            pan(app, -dx as f64 * w * 0.25, -dy as f64 * h * 0.25, w, h);
            app.session.record_extent();
        }
    }
    p.text(c, Align2::CENTER_CENTER, "N", semibold(11.0), t.text);
    for (k, (label, f)) in [("+", 2.0), ("−", 0.5)].into_iter().enumerate() {
        let r = Rect::from_center_size(pos2(c.x, c.y + 52.0 + k as f32 * 26.0), vec2(24.0, 22.0));
        p.rect_filled(r, CornerRadius::same(5), t.ribbon.gamma_multiply(0.92));
        p.rect_stroke(r, CornerRadius::same(5), Stroke::new(1.0, t.border_strong), egui::StrokeKind::Inside);
        p.text(r.center(), Align2::CENTER_CENTER, label, semibold(14.0), t.text);
        if button(ui, r, label) {
            zoom(app, f, w / 2.0, h / 2.0, w, h);
            app.session.record_extent();
        }
    }
}

/// Width of the New Map button after the view tabs.
const NEW_TAB_W: f32 = 22.0;

/// Model Designer's view tab, while it is open: its model's name.
fn model_tab_name(app: &RustGisApp) -> Option<String> {
    app.mb.open.then(|| if app.mb.name.trim().is_empty() { tl!("Untitled model").to_string() } else { app.mb.name.trim().to_string() })
}

/// A view tab's width: its name, icon, padding and close button, but no wider than `most`, the
/// strip, so a map too narrow for the whole name still shows the tab (its name cut short).
fn view_tab_w(ui: &Ui, name: &str, most: f32) -> f32 {
    // Measured as it is painted: joined letters are not as wide as the name's own.
    (crate::widgets::text_w(ui, &crate::i18n::shaped(name), regular(12.0)) + 46.0 + TAB_CLOSE_W).min(most)
}

/// A view tab's name after its icon, cut short with an ellipsis where the tab is too narrow for it.
fn paint_tab_name(ui: &Ui, tr: Rect, name: &str, is: bool, t: &Tokens) {
    let (font, color) = if is { (semibold(12.0), t.text) } else { (regular(12.0), t.text_dim) };
    let mut job = egui::text::LayoutJob::simple_singleline(crate::i18n::shaped(name), font, color);
    // From after the icon to a gap before the close button: a little more than the name measured
    // in the regular face, as the tab in view draws it in semibold.
    job.wrap = egui::text::TextWrapping::truncate_at_width((tr.width() - 28.0 - TAB_CLOSE_W - 6.0).max(0.0));
    let galley = ui.painter().layout_job(job);
    ui.painter().galley(pos2(tr.min.x + 28.0, tr.center().y - galley.size().y / 2.0), galley, color);
}

/// Takes the next view tab's room in the row, `w` wide, and returns its rectangle below the
/// strip's top margin.
fn alloc_view_tab(ui: &mut Ui, w: f32) -> Rect {
    let (r, _) = ui.allocate_exact_size(vec2(w, 30.0), Sense::hover());
    Rect::from_min_max(pos2(r.min.x, r.min.y + 4.0), r.max)
}

/// View tabs above the map, one per map in the project, like document tabs.
///
/// The tabs scroll between arrow buttons when the window is too narrow for them, as the ribbon's
/// tab strip does ([`crate::ribbon::arrow_scroll_area`]), and the one in view scrolls into sight
/// when it changes, however it was opened (a click, the Browser, a script, a command), or when the
/// strip's room or the tabs' widths do. The New Map button stays out of the scrolled part, so it
/// is always in sight.
fn view_tabs(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
    app.ui.in_use.drawn(crate::inuse::Pane::Tabs, ui.layer_id(), r);
    ui.painter().rect_filled(r, 0.0, t.tab_strip);
    ui.painter().line_segment([pos2(r.min.x, r.max.y - 0.5), pos2(r.max.x, r.max.y - 0.5)], Stroke::new(1.0, t.border));
    // A layout in a window of its own isn't in view: the active map's tab is.
    let layout = app.session.active_layout.filter(|_| !crate::layoutview::detached(app));
    // A layout in view has Detach at the strip's right end (#4113).
    let detach_w = if layout.is_some() && !app.mb.shown() { crate::detach::BUTTON.x + 8.0 } else { 0.0 };
    // The tabs take the strip but the New Map button's room and the gaps around it.
    let room = (r.width() - 6.0 - 4.0 - NEW_TAB_W - 4.0 - detach_w).max(60.0);
    let p = &app.session.project;
    let model = model_tab_name(app);
    let in_view = if app.mb.shown() { (2, 0) } else { layout.map_or((0, p.active_map), |i| (1, i)) };
    // Where the tab in view starts in the row, and how wide it is: it moves when a tab before it
    // changes width, even when the row's total width doesn't (two names swapped across it).
    let tabs = p.maps.iter().enumerate().map(|(i, m)| ((0, i), &m.name));
    let tabs = tabs.chain(p.layouts.iter().enumerate().map(|(i, l)| ((1, i), &l.name))).chain(model.iter().map(|n| ((2, 0), n)));
    let (mut start, mut span) = (0.0, (0.0, 0.0));
    for (tab, n) in tabs {
        let w = view_tab_w(ui, n, room) + 2.0;
        if tab == in_view {
            span = (start, w);
        }
        start += w;
    }
    let key = (in_view, room.round() as i32, span.0.round() as i32, span.1.round() as i32);
    let follow = crate::ribbon::follow_active(ui, egui::Id::unique("view_tabs_active"), key);
    let strip = Rect::from_min_size(pos2(r.min.x + 6.0, r.min.y), vec2(room, r.height()));
    let mut tabs_ui = ui.new_child(egui::UiBuilder::new().max_rect(strip).layout(egui::Layout::left_to_right(egui::Align::Min)));
    let area = egui::ScrollArea::horizontal().id_salt("view_tabs").max_width(room);
    let tips = [tl!("Scroll the map tabs left"), tl!("Scroll the map tabs right")];
    let mut close = None;
    let strip_area = crate::ribbon::arrow_scroll_area(&mut tabs_ui, t, "view_tabs", area, tips, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = vec2(2.0, 0.0);
            close = view_tab_row(app, ui, t, follow, room);
        });
    });
    crate::widgets::yield_touch_drag(ui.ctx(), strip_area);
    // Right after the tabs, or at the strip's right edge once they scroll.
    let x = tabs_ui.min_rect().max.x + 2.0;
    let pr = Rect::from_min_size(pos2(x + 2.0, r.min.y + 6.0), vec2(NEW_TAB_W, 20.0));
    let resp = ui.interact(pr, egui::Id::unique("maptab_new"), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tl!("New Map")));
    if resp.hovered() {
        ui.painter().rect_filled(pr, CornerRadius::same(4), t.hover);
    }
    ui.painter().text(pr.center(), Align2::CENTER_CENTER, "+", regular(15.0), t.text_dim);
    if resp.on_hover_text(tl!("New Map")).clicked() {
        let _ = app.run("map.new", Value::Null);
    }
    if detach_w > 0.0 {
        let at = Rect::from_center_size(pos2(r.max.x - detach_w / 2.0, r.center().y), crate::detach::BUTTON);
        if crate::detach::button(ui, Some(at), tl!("Show the layout in a window of its own"), false) {
            let _ = app.run("ui.layout.window", json!({"detached": true}));
        }
    }
    if close.is_some() {
        app.map.deleting = close;
    }
}

/// The view tabs in a row: maps, layouts, then Model Designer, each at most `most` wide. The one in
/// view scrolls into sight while `follow` says so. The map or layout whose close button was clicked, to confirm.
fn view_tab_row(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, follow: bool, most: f32) -> Option<Deletion> {
    let names: Vec<String> = app.session.project.maps.iter().map(|m| m.name.clone()).collect();
    // The map's tab is the one in view while the layout is in a window of its own.
    let layout_here = app.session.active_layout.is_some() && !crate::layoutview::detached(app);
    let active = if layout_here || app.mb.shown() { usize::MAX } else { app.session.project.active_map };
    // A tab's close button asks to delete its map or layout.
    let mut close: Option<Deletion> = None;
    let mut map_tabs = Vec::with_capacity(names.len());
    for (i, n) in names.iter().enumerate() {
        let tr = alloc_view_tab(ui, view_tab_w(ui, n, most));
        let resp = ui.interact(tr, egui::Id::unique(("maptab", i)), crate::widgets::reorder_sense(ui, true));
        // Painted, so named for screen readers (and tests).
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, n));
        let dragging = drag_tab(ui, &resp, false, n);
        map_tabs.push(tr);
        let is = i == active;
        if is && follow {
            crate::ribbon::scroll_tab_into_view(ui, tr);
        }
        // A project keeps at least one map (`map.remove` refuses the last).
        let last = names.len() < 2;
        let tip = if last { tl!("A project keeps at least one map") } else { tl!("Delete Map") };
        if is {
            ui.painter().rect_filled(tr, CornerRadius { nw: 6, ne: 6, sw: 0, se: 0 }, t.ribbon);
            ui.painter().rect_filled(
                Rect::from_min_max(tr.min, pos2(tr.max.x, tr.min.y + 2.0)),
                CornerRadius { nw: 6, ne: 6, sw: 0, se: 0 },
                t.accent,
            );
        } else if resp.contains_pointer() || dragging {
            ui.painter().rect_filled(tr, CornerRadius { nw: 6, ne: 6, sw: 0, se: 0 }, t.hover);
        }
        icons::paint(ui.painter(), Rect::from_center_size(pos2(tr.min.x + 15.0, tr.center().y), vec2(15.0, 15.0)), "map", t.icon, t.accent);
        paint_tab_name(ui, tr, n, is, t);
        // Over the tab's fill, so painted after it.
        if tab_close(ui, t, tr, egui::Id::unique(("maptab_close", i)), is, !last, tip) {
            close = Some(Deletion::Map(n.clone()));
        }
        if resp.clicked() && !is {
            app.mb.active = false;
            // A layout in its window stays open beside the map.
            if layout_here {
                let _ = app.run("layout.close", Value::Null);
            }
            let _ = app.run("map.activate", json!({"name": n}));
            app.map.popup = None;
        }
        // Right-click for the map's menu, as in the Browser; double-click renames.
        if resp.double_clicked() {
            let _ = app.run("ui.dialog", json!({"name": "renameMap", "target": n}));
        }
        resp.context_menu(|ui| {
            crate::panes::map_menu(app, ui, n);
            detach_map_item(app, ui, n);
        });
    }
    // Layouts, after the maps.
    let layouts: Vec<String> = app.session.project.layouts.iter().map(|l| l.name.clone()).collect();
    let mut layout_tabs = Vec::with_capacity(layouts.len());
    for (i, n) in layouts.iter().enumerate() {
        let tr = alloc_view_tab(ui, view_tab_w(ui, n, most));
        let resp = ui.interact(tr, egui::Id::unique(("layouttab", i)), crate::widgets::reorder_sense(ui, true));
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, n));
        let dragging = drag_tab(ui, &resp, true, n);
        layout_tabs.push(tr);
        // In its window, the layout's tab brings the window forward when clicked.
        let is = app.session.active_layout == Some(i) && !app.mb.shown() && layout_here;
        if is && follow {
            crate::ribbon::scroll_tab_into_view(ui, tr);
        }
        if is {
            ui.painter().rect_filled(tr, CornerRadius { nw: 6, ne: 6, sw: 0, se: 0 }, t.ribbon);
            ui.painter().rect_filled(
                Rect::from_min_max(tr.min, pos2(tr.max.x, tr.min.y + 2.0)),
                CornerRadius { nw: 6, ne: 6, sw: 0, se: 0 },
                t.accent,
            );
        } else if resp.contains_pointer() || dragging {
            ui.painter().rect_filled(tr, CornerRadius { nw: 6, ne: 6, sw: 0, se: 0 }, t.hover);
        }
        icons::paint(
            ui.painter(),
            Rect::from_center_size(pos2(tr.min.x + 15.0, tr.center().y), vec2(15.0, 15.0)),
            "new_layout",
            t.icon,
            t.accent,
        );
        paint_tab_name(ui, tr, n, is, t);
        // Over the tab's fill, so painted after it.
        if tab_close(ui, t, tr, egui::Id::unique(("layouttab_close", i)), is, true, tl!("Delete Layout")) {
            close = Some(Deletion::Layout(n.clone()));
        }
        if resp.clicked() && !is {
            app.mb.active = false;
            let _ = app.run("layout.activate", json!({"name": n}));
            app.ui.tab = "Publish".into();
        }
        if resp.double_clicked() {
            let _ = app.run("ui.dialog", json!({"name": "renameLayout", "target": n}));
        }
        resp.context_menu(|ui| {
            crate::panes::layout_menu(app, ui, n);
            detach_layout_item(app, ui, i, n);
        });
    }
    // Model Designer, after the layouts.
    if let Some(n) = model_tab_name(app) {
        let tr = alloc_view_tab(ui, view_tab_w(ui, &n, most));
        let resp = ui.interact(tr, egui::Id::unique("modeltab"), Sense::click());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &n));
        let is = app.mb.shown();
        if is && follow {
            crate::ribbon::scroll_tab_into_view(ui, tr);
        }
        if is {
            ui.painter().rect_filled(tr, CornerRadius { nw: 6, ne: 6, sw: 0, se: 0 }, t.ribbon);
            ui.painter().rect_filled(
                Rect::from_min_max(tr.min, pos2(tr.max.x, tr.min.y + 2.0)),
                CornerRadius { nw: 6, ne: 6, sw: 0, se: 0 },
                t.accent,
            );
        } else if resp.contains_pointer() {
            ui.painter().rect_filled(tr, CornerRadius { nw: 6, ne: 6, sw: 0, se: 0 }, t.hover);
        }
        icons::paint(
            ui.painter(),
            Rect::from_center_size(pos2(tr.min.x + 15.0, tr.center().y), vec2(15.0, 15.0)),
            "modelbuilder",
            t.icon,
            t.accent,
        );
        paint_tab_name(ui, tr, &n, is, t);
        if tab_close(ui, t, tr, egui::Id::unique("modeltab_close"), is, true, tl!("Close Model Designer")) {
            let _ = app.run("ui.modelDesigner", json!({"close": true}));
        }
        if resp.clicked() && !is {
            let _ = app.run("ui.modelDesigner", Value::Null);
        }
    }
    let layout = egui::DragAndDrop::payload::<DraggedTab>(ui.ctx()).is_some_and(|d| d.layout);
    let (tabs, names) = if layout { (layout_tabs, layouts) } else { (map_tabs, names) };
    tab_drop(app, ui, t, &tabs, &names, layout, false);
    close
}

/// Detach in a map tab's menu (#4113): the map `n` as the second map, in the second map's window. The
/// active map stays in the main window; a refusal is told by `run`.
fn detach_map_item(app: &mut RustGisApp, ui: &mut Ui, n: &str) {
    ui.separator();
    let active = app.session.map().name.eq_ignore_ascii_case(n);
    let maps = &app.session.project.maps;
    let out = crate::splitwindow::detached(app)
        && crate::splitwindow::other(app).and_then(|i| maps.get(i)).is_some_and(|m| m.name.eq_ignore_ascii_case(n));
    let off = if active { tl!("The active map stays in the main window") } else { tl!("This map is in a window of its own") };
    let item = ui
        .add_enabled(!active && !out, egui::Button::new(tl!("Detach")))
        .on_hover_text(tl!("Show this map in a window of its own"))
        .on_disabled_hover_text(off);
    if item.clicked() {
        let _ = app.run("ui.splitView", json!({"map": n, "window": true}));
        ui.close();
    }
}

/// Detach in a layout tab's menu (#4113): the layout `n`, at `i`, opened in the layout's window,
/// as Layout Window does for the open one; a refusal is told by `run`.
fn detach_layout_item(app: &mut RustGisApp, ui: &mut Ui, i: usize, n: &str) {
    ui.separator();
    let out = crate::layoutview::detached(app) && app.session.active_layout == Some(i);
    let item = ui
        .add_enabled(!out, egui::Button::new(tl!("Detach")))
        .on_hover_text(tl!("Show this layout in a window of its own"))
        .on_disabled_hover_text(tl!("This layout is in a window of its own"));
    if item.clicked() {
        let opened = app.session.active_layout == Some(i) || app.run("layout.activate", json!({"name": n})).is_ok();
        if opened {
            let _ = app.run("ui.layout.window", json!({"detached": true}));
        }
        ui.close();
    }
}

/// A map or layout tab, or its row in the Browser (#2829), being dragged to another place among
/// its kind (#2802): which of the two, and its name, so a list that changes during the drag (an
/// undo, a script) moves the same one.
struct DraggedTab {
    layout: bool,
    name: String,
}

/// Starts dragging the map or layout tab or row `name` when `resp` starts a drag; whether that one
/// is being dragged.
pub(crate) fn drag_tab(ui: &Ui, resp: &egui::Response, layout: bool, name: &str) -> bool {
    if crate::widgets::reorder_drag(ui, resp, true) {
        egui::DragAndDrop::set_payload(ui.ctx(), DraggedTab { layout, name: name.to_string() });
    }
    egui::DragAndDrop::payload::<DraggedTab>(ui.ctx()).is_some_and(|d| d.layout == layout && d.name == name)
}

/// While an item is dragged over a list that scrolls (the view tabs, the Browser or the Layers
/// pane), scrolls the list `ui` is in when the `pointer` is near its edge along the axis
/// (`vertical`, else horizontal), faster the closer it is, and asks for a frame to go on (#2957).
/// `view` is the list's visible rectangle: a `pointer` outside it scrolls nothing.
pub(crate) fn edge_scroll(ui: &Ui, view: Rect, pointer: egui::Pos2, vertical: bool) {
    if !view.contains(pointer) {
        return;
    }
    let a = usize::from(vertical);
    let edge = 28.0;
    let push = ((view.min[a] + edge - pointer[a]).max(0.0) - (pointer[a] - (view.max[a] - edge)).max(0.0)) / edge;
    if push != 0.0 {
        let dt = ui.input(|i| i.stable_dt).min(0.1);
        let step = push * 600.0 * dt;
        ui.scroll_with_delta_animation(if vertical { vec2(0.0, step) } else { vec2(step, 0.0) }, egui::style::ScrollAnimation::none());
        ui.ctx().request_repaint();
    }
}

/// While a map or layout tab is dragged over the strip, or its row over the Browser's list
/// (`vertical`): a mark where it would land among the others of its kind (`tabs`, named `names`;
/// layouts with `layout`, else maps), which `map.move` or `layout.move` takes it to when let go;
/// one of the other kind lands nowhere. On the strip a map dragged past the maps lands last among
/// them, a layout dragged before the layouts first; in the list, let go off its kind's rows it
/// lands nowhere. Near the strip's or list's ends they scroll, faster the closer the pointer is,
/// as the Layers pane does.
pub(crate) fn tab_drop(app: &mut RustGisApp, ui: &Ui, t: &Tokens, tabs: &[Rect], names: &[String], layout: bool, vertical: bool) {
    let Some(dragged) = egui::DragAndDrop::payload::<DraggedTab>(ui.ctx()).filter(|d| d.layout == layout) else { return };
    let view = ui.clip_rect();
    let Some(pointer) = ui.ctx().pointer_interact_pos().filter(|p| view.contains(*p)) else { return };
    // Along the row (x) or the list (y).
    let a = usize::from(vertical);
    edge_scroll(ui, view, pointer, vertical);
    let (Some(from), Some(first), Some(last)) = (names.iter().position(|n| *n == dragged.name), tabs.first(), tabs.last()) else {
        return;
    };
    if vertical && (pointer.y < first.min.y || pointer.y > last.max.y) {
        return;
    }
    // The tabs or rows whose middle is before the pointer go before it.
    let slot = tabs.iter().filter(|r| r.center()[a] < pointer[a]).count();
    let to = if slot > from { slot - 1 } else { slot };
    if to == from {
        return;
    }
    let at = tabs.get(slot).map_or(last.max[a] + 1.0, |r| r.min[a] - 1.0);
    let mark = if vertical {
        [pos2(last.min.x + 2.0, at), pos2(last.max.x - 2.0, at)]
    } else {
        [pos2(at, last.min.y + 2.0), pos2(at, last.max.y - 2.0)]
    };
    ui.painter().line_segment(mark, Stroke::new(2.0, t.accent));
    if ui.input(|i| i.pointer.primary_released()) {
        let cmd = if layout { "layout.move" } else { "map.move" };
        let _ = app.run(cmd, json!({"name": dragged.name, "to": to}));
    }
}

/// A map or a layout, by name, to delete once the user confirms ([`confirm_delete`]).
#[derive(Clone)]
pub enum Deletion {
    Map(String),
    Layout(String),
}

/// Asks before deleting the map or layout in `app.map.deleting` (tab close buttons, the
/// Browser): a whole map or layout goes in one click. The commands themselves never ask.
pub fn confirm_delete(app: &mut RustGisApp, ctx: &egui::Context) {
    let Some(d) = app.map.deleting.clone() else { return };
    // Gone meanwhile (a command, the assistant), or the last map now: nothing left to ask.
    let p = &app.session.project;
    let possible = match &d {
        Deletion::Map(n) => p.maps.len() > 1 && p.maps.iter().any(|m| m.name.eq_ignore_ascii_case(n)),
        Deletion::Layout(n) => p.layouts.iter().any(|l| l.name.eq_ignore_ascii_case(n)),
    };
    if !possible {
        app.map.deleting = None;
        return;
    }
    let t = Tokens::get(ctx);
    let title = match &d {
        Deletion::Map(n) => crate::i18n::fmt("Delete the map {name}?", &[("name", n)]),
        Deletion::Layout(n) => crate::i18n::fmt("Delete the layout {name}?", &[("name", n)]),
    };
    let undo = crate::widgets::shortcut_text(ctx, app, "edit.undo");
    let mut decision = None;
    egui::Modal::new(egui::Id::unique("confirm_delete")).show(ctx, |ui| {
        ui.set_width(360.0);
        ui.label(egui::RichText::new(title).font(semibold(15.0)));
        if !undo.is_empty() {
            ui.add_space(4.0);
            ui.label(egui::RichText::new(crate::i18n::fmt("You can undo this with {shortcut}.", &[("shortcut", &undo)])).color(t.text_dim));
        }
        ui.add_space(10.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
            if crate::widgets::dialog_button(ui, tl!("Delete"), Some(t.red), vec2(84.0, 28.0)).clicked() {
                decision = Some(true);
            }
            if crate::widgets::dialog_button(ui, tl!("Cancel"), None, vec2(84.0, 28.0)).clicked()
                || ui.input(|i| i.key_pressed(egui::Key::Escape))
            {
                decision = Some(false);
            }
        });
    });
    match decision {
        Some(true) => {
            app.map.deleting = None;
            match d {
                Deletion::Map(n) => delete_map(app, &n),
                Deletion::Layout(n) => {
                    let _ = app.run("layout.remove", json!({"name": n}));
                }
            }
        }
        Some(false) => app.map.deleting = None,
        None => {}
    }
}

/// The map shown side by side, while its name finds one (a deleted or renamed map's doesn't).
pub(crate) fn split_map(app: &RustGisApp) -> Option<usize> {
    let n = app.ws.split.as_deref()?;
    app.session.project.maps.iter().position(|m| m.name.eq_ignore_ascii_case(n))
}

/// Deletes a map (`map.remove`); the popup goes with the active map, even behind an open layout.
pub(crate) fn delete_map(app: &mut RustGisApp, name: &str) {
    let p = &app.session.project;
    let was_active = p.maps.get(p.active_map).is_some_and(|m| m.name.eq_ignore_ascii_case(name));
    if app.run("map.remove", json!({"name": name})).is_ok() && was_active {
        app.map.popup = None;
    }
}

/// Room a view tab keeps at its right for the close button.
const TAB_CLOSE_W: f32 = 18.0;

/// A view tab's close button (×), shown on the tab in view and on the one under the pointer;
/// `enabled: false` dims it and only explains why (`tip`). True when clicked.
fn tab_close(ui: &mut Ui, t: &Tokens, tab: Rect, id: egui::Id, in_view: bool, enabled: bool, tip: &str) -> bool {
    // Hidden, it takes no clicks either: they open the tab (a touch screen has no hover).
    if !(in_view || ui.rect_contains_pointer(tab)) {
        return false;
    }
    let cr = Rect::from_center_size(pos2(tab.max.x - 13.0, tab.center().y), vec2(16.0, 16.0));
    // Added after the tab, so it sits on top: its click (even dimmed) doesn't also open the tab.
    let resp = ui.interact(cr, id, Sense::click());
    if enabled && resp.hovered() {
        ui.painter().rect_filled(cr, CornerRadius::same(3), t.pressed);
    }
    let ink = if !enabled {
        t.text_disabled
    } else if resp.hovered() {
        t.text
    } else {
        t.text_dim
    };
    icons::paint(ui.painter(), cr.shrink(3.0), "close", ink, t.accent);
    let resp = resp.on_hover_text(tip);
    enabled && resp.clicked()
}

/// How far the map's last frame is zoomed in, while the map moves, before it is sharpened: a
/// CPU frame drawn again, or a GPU scene's raster tiles placed for the new zoom.
const MOTION_STRETCH: f64 = 1.1;

/// How far a GPU scene's raster tiles are zoomed out, while the map moves, before the tiles for
/// the new zoom are placed: their textures have no mipmaps, so shrunk much further they shimmer.
const TILE_SHRINK: f64 = 1.5;

/// Whether a flat GPU frame drawn with `scene` holds every feature `cam` shows in a `w`×`h`
/// view: the view lies inside the extent its meshes were tessellated for, so moving them leaves
/// no gaps. Only the view's camera and size matter to that extent.
fn scene_covers(scene: Camera, cam: Camera, w: f64, h: f64) -> bool {
    use rustgis_engine::render::{GPU_CULL_MARGIN, cull_extent};
    let held = cull_extent(&View { width: w, height: h, pixels_per_point: 1.0, camera: scene, sky: true }, GPU_CULL_MARGIN);
    let e = cam.extent(w, h);
    !e.is_empty() && e.min_x >= held.min_x && e.min_y >= held.min_y && e.max_x <= held.max_x && e.max_y <= held.max_y
}

/// How long (ms) the last exact frame may have taken for a change to the map's contents to keep
/// it on screen until the next one arrives, rather than showing a coarse preview (#1051); and how
/// long it is kept at most, should the next one take longer.
const KEEP_FRAME_MS: u64 = 300;
const KEEP_FRAME_S: f64 = KEEP_FRAME_MS as f64 / 1000.0;

/// How long (s) the frame of a change waits for the streamed reads it started.
const STREAM_WAIT_S: f64 = 0.3;

/// What a frame waiting for streamed reads is of ([`MapView::stream_wait`]): the revision, camera
/// and size of its [`Key`].
type StreamWait = (u64, (i64, i64, i64, i64, i64), [usize; 2]);

/// Whether a layer drawn from the rows read for the view still has a read on its way. One drawn
/// from its whole file doesn't wait for its own ([`shown_layers`]).
pub(crate) fn awaits_rows(map: &rustgis_engine::map::Map, view: &View) -> bool {
    let scales = rustgis_engine::render::drawn_scales(map, view);
    map.layers
        .iter()
        .filter(|l| scales.iter().any(|scale| map.draws_at(l, *scale)))
        .any(|l| l.source.as_ref().is_some_and(|s| s.is_pending() && s.chunk_source().is_none()))
}

/// Follows the project on screen ([`MapView::follow_project`]): one just opened with maps that are
/// locked holds their locks back a while for their rows ([`lock_waits_for_rows`]).
pub(crate) fn follow_opened(app: &mut RustGisApp) {
    let opened = app.session.opened;
    if app.map.project != Some(opened) {
        app.map.follow_project(opened);
        let maps = &app.session.project.maps;
        app.map.lock_waits.extend(maps.iter().filter(|m| wants_lock(m)).map(|m| (m.instance_id(), None)));
    }
}

/// How long (s) a project opened with Lock on holds the lock back for its labelled layers' rows.
const LOCK_OPEN_WAIT_S: f64 = 5.0;

/// Whether `map` is to take a label lock with the next frame that may.
fn wants_lock(map: &rustgis_engine::map::Map) -> bool {
    map.label_display.locked && !map.label_display.paused && map.label_lock.is_none()
}

/// Draws `map` with `draw`, taking no label lock where `defer`: the frame places its labels as an
/// unlocked one does. A lock already held is drawn with.
fn keeping_unlocked<T>(map: &mut rustgis_engine::map::Map, defer: bool, draw: impl FnOnce(&mut rustgis_engine::map::Map) -> T) -> T {
    struct Restore<'a> {
        map: &'a mut rustgis_engine::map::Map,
        restore: bool,
    }
    impl Drop for Restore<'_> {
        fn drop(&mut self) {
            if self.restore {
                self.map.label_display.locked = true;
            }
        }
    }
    let skip = defer && map.label_display.locked && map.label_lock.is_none();
    if skip {
        map.label_display.locked = false;
    }
    let guard = Restore { map, restore: skip };
    draw(guard.map)
}

/// A frame was shown that no lock could be taken from: see [`MapView::lock_owed`].
fn owe_lock(app: &mut RustGisApp, ctx: &egui::Context) {
    if wants_lock(app.session.map()) {
        app.map.lock_owed = true;
        // Past the longest pause a moving map waits before its exact frame.
        ctx.request_repaint_after(std::time::Duration::from_millis(450));
    }
}

/// Updates [`MapView::lock_moving`] and [`MapView::lock_deferred`], waking a split map that
/// deferred its lock while the main map moved once motion stops (#5115).
fn refresh_lock_motion(app: &mut RustGisApp, ctx: &egui::Context, moving: bool, waiting: bool) {
    let was_moving = app.map.lock_moving;
    app.map.lock_moving = moving || app.ws.playing.is_some();
    app.map.lock_deferred = app.map.lock_moving || waiting;
    if was_moving && !app.map.lock_moving && app.map.split_lock_owed {
        ctx.request_repaint();
    }
}

/// Whether map `index`, locked as its project opened, still holds the lock back: for at most
/// [`LOCK_OPEN_WAIT_S`] from its first frame, while rows of a labelled layer drawn are on their way
/// and none of their reads has failed (#5115). Lock pressed by hand doesn't wait.
fn lock_waits_for_rows(app: &mut RustGisApp, ctx: &egui::Context, index: usize, view: &View, time: f64) -> bool {
    if app.map.lock_waits.is_empty() {
        return false;
    }
    let Some(map) = app.session.project.maps.get_mut(index) else { return false };
    let id = map.instance_id();
    let Some(since) = app.map.lock_waits.get(&id).copied() else { return false };
    let since = since.unwrap_or(time);
    let left = since + LOCK_OPEN_WAIT_S - time;
    let waiting = wants_lock(map) && left > 0.0 && {
        // Starts the reads the view lacks, and takes in those that landed.
        rustgis_engine::render::sync_view(map, view);
        let mut pending = false;
        let mut failed = false;
        for (_, source) in rustgis_engine::cmd::labels::labelled_sources(map, &view.camera, Some(view.height)) {
            pending |= source.is_pending();
            failed |= source.error.is_some() || source.has_failed_window();
        }
        pending && !failed
    };
    if waiting {
        app.map.lock_waits.insert(id, Some(since));
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(left + 0.01));
    } else {
        app.map.lock_waits.remove(&id);
    }
    waiting
}

/// Lock pressed on the view a frame on screen shows keeps that frame's labels where they are, even
/// if navigation moves the camera before the next paint (#5115). Only while nothing but Lock
/// changed since it was drawn: one revision on, the same map, pressed camera, size, layers and
/// rows taken in.
fn lock_pressed_view(app: &mut RustGisApp, key: Key, view_height: f64) {
    if !wants_lock(app.session.map()) {
        return;
    }
    let Some(pressed) = app.map.lock_pressed.filter(|p| p.map == key.map && p.rev == key.rev) else {
        return;
    };
    let display = app.session.map().label_display;
    let matches = app.map.lock_candidate.as_ref().is_some_and(|(of, was, _)| {
        of.rev.wrapping_add(1) == key.rev
            && (of.map, of.cam, of.size, of.shown) == (key.map, quantised_camera(pressed.camera), key.size, key.shown)
            && !was.locked
            && rustgis_engine::map::LabelDisplay { locked: true, ..*was } == display
    });
    if !matches {
        return;
    }
    let Some((_, _, candidate)) = app.map.lock_candidate.take() else { return };
    app.map.lock_pressed = None;
    let map = app.session.map_mut();
    map.label_lock = Some(candidate.keys);
    map.label_lock_line_anchors.clear();
    let active = app.session.project.active_map;
    say_locked_loading_labels_for(&mut app.session, active, &pressed.camera, Some(view_height));
}

/// Takes the label lock a worker's copy of the map (`drawn`, the frame keyed `key`, drawn at
/// `camera`) took (#4607: the first frame drawn while labels are locked takes it), once that frame
/// is shown: only a frame shown, so the places locked are those the user sees, as when the frame
/// is drawn on the live map. The callers decide what is shown: a settled frame of the view and
/// size on screen. A frame drawn while the map moves brings none (#5115). A frame never shown (drained,
/// dropped, stopped part-way, a settled frame drawn for a view or size the user has left, one
/// refused for a linked archive since reloaded, a globe draft whose labels aren't shown) gives
/// its caches only, and a later frame shown takes the lock. Only while nothing changed since the
/// copy was made, either: the same revision (no command ran, so the live lock is still empty and
/// the copy's was the worker's own), the same map and what is drawn the same (`shown_layers`:
/// rows taken in since aren't in the copy, and would have no label). Rows still on their way, or
/// to be read again after a failed read, aren't waited for: features they bring have no label
/// while the lock holds, and a notice says so. The tile labels a lock hides are named by
/// [`say_locked_tile_labels`].
fn take_lock(app: &mut RustGisApp, key: Key, drawn: &rustgis_engine::map::Map, camera: &Camera, view_height: Option<f64>) {
    // The cheap checks first: `shown_layers` hashes every layer.
    if !app.session.map().takes_label_lock_from(drawn) {
        return;
    }
    if key.rev != app.session.revision || key.map != app.session.map().instance_id() || key.shown != shown_layers(&app.session) {
        return;
    }
    if !app.session.map_mut().adopt_label_lock(drawn) {
        return;
    }
    say_locked_loading_labels(&mut app.session, drawn, camera, view_height);
    // The tile labels it hides are named once the frame is painted (`say_locked_tile_labels`).
}

/// Reports `LossCode::DroppedLockedLabel` when a frame takes a label lock while any labelled
/// layer drawn at `camera`'s scale lacks rows: on their way, a failed read or left out of a sample
/// (#4607, #5115).
fn say_locked_loading_labels(
    session: &mut rustgis_engine::Session,
    drawn: &rustgis_engine::map::Map,
    camera: &Camera,
    view_height: Option<f64>,
) {
    say_locked_loading(session, &rustgis_engine::cmd::labels::labels_still_loading(drawn, camera, view_height));
}

/// [`say_locked_loading_labels`] for a live map in `session.project.maps`.
fn say_locked_loading_labels_for(session: &mut rustgis_engine::Session, map_index: usize, camera: &Camera, view_height: Option<f64>) {
    let Some(map) = session.project.maps.get(map_index) else { return };
    let loading = rustgis_engine::cmd::labels::labels_still_loading(map, camera, view_height);
    say_locked_loading(session, &loading);
}

fn say_locked_loading(session: &mut rustgis_engine::Session, loading: &[String]) {
    use rustgis_engine::data::loss::{LossCode, Note};
    if loading.is_empty() {
        return;
    }
    let text = crate::i18n::fmt(
        "Labels were locked while these layers were not fully drawn: still loading, unreadable or sampled ({count}): {layers}. Features that appear later have no label; turn Lock off and on once they are drawn (move the view or fix the source of an unreadable one).",
        &[("count", &loading.len().to_string()), ("layers", &loading.join(", "))],
    );
    session.say(Note::loss(LossCode::DroppedLockedLabel, text));
}

/// Names the tile layers whose labels the label lock held hides (#4607, #5115): every frame drawn
/// with a lock leaves tile labels out, whether it placed any or not (its tiles still on their way,
/// its tile labels crowded out by the layers'), on a flat Web Mercator map
/// (`rustgis_render::labelled_tile_layers`). Each is named once per map while that map holds the
/// lock, however the lock was taken (a worker's frame or one drawn on the live map, in the main view or in a
/// side-by-side view) and whenever the layer starts drawing labels: there as the lock is taken, or
/// added, shown, raised from opacity 0, picked as the basemap or flattened from a tilted view
/// while it holds, or an archive or style read at last after a failed read (one still loading is
/// named at once). A layer is told by its runtime identity (`TileLayer::instance_id`), so two of
/// one name are named apart, while renaming it or stepping its dated URL with the time slider does
/// not name it again. State is kept per map (`Map::instance_id`, pruned to live locked maps), so
/// switching to another map and back while the lock holds does not name its layers again. Looked
/// for again when the revision or the frame shown changes (a style read, tiles drawn, the camera
/// moved), not each paint; forgotten for that map when its lock goes, so the next lock names them
/// again. While Pause is on, which hides tile labels itself, they are named all the same. (A lock
/// let go and taken again within one paint, by commands run between two, keeps the names already
/// said: Lock was on throughout.)
fn say_locked_tile_labels(app: &mut RustGisApp) {
    say_locked_tile_labels_for(app, app.session.project.active_map, LockTilesFrame::Main(app.map.key));
}

fn say_locked_tile_labels_for(app: &mut RustGisApp, map_index: usize, frame: LockTilesFrame) {
    use rustgis_engine::data::loss::{LossCode, Note};
    if !app.map.lock_tiles.is_empty() {
        app.map.lock_tiles.retain(|id, _| app.session.project.maps.iter().any(|m| m.instance_id() == *id && m.label_lock.is_some()));
    }
    let Some(map) = app.session.project.maps.get(map_index) else { return };
    let map_id = map.instance_id();
    if map.label_lock.is_none() {
        return;
    }
    let seen = (app.session.revision, frame);
    if app.map.lock_tiles.get(&map_id).is_some_and(|s| s.seen == Some(seen)) {
        return;
    }
    let entry = app.map.lock_tiles.entry(map_id).or_default();
    entry.seen = Some(seen);
    let new: Vec<(u64, String)> =
        rustgis_engine::render::labelled_tile_layers(map, &map.camera).into_iter().filter(|(id, _)| !entry.said.contains(id)).collect();
    if new.is_empty() {
        return;
    }
    let names = new.iter().map(|(_, name)| name.as_str()).collect::<Vec<_>>().join(", ");
    for (id, _) in &new {
        entry.said.insert(*id);
    }
    let text = crate::i18n::fmt(
        "While Lock is on, a flat Web Mercator map draws no labels from these tile layers ({count}): {layers}. Turn Lock off to see them again, and Pause too if it is on.",
        &[("count", &new.len().to_string()), ("layers", &names)],
    );
    app.session.say(Note::loss(LossCode::DroppedLockedTileLabel, text));
}

/// Whether the view's read of a layer drawn from its whole file failed, for its next draw to clear
/// the error or say the file's own.
fn whole_read_failed(map: &rustgis_engine::map::Map) -> bool {
    map.layers.iter().any(|l| l.visible && l.source.as_ref().is_some_and(|s| s.whole_draw_clears_error() && s.chunk_source().is_some()))
}

/// Whether the frame being drawn for `drawing` is stopped for the change since (`key`) to what is
/// drawn or to the view's size. Not for a read that landed while others are on their way
/// (`reading`): stopped by each in turn, no frame would be shown until the last.
fn superseded(drawing: Key, key: Key, reading: bool) -> bool {
    let only_reads = drawing.rev == key.rev && drawing.size == key.size;
    (drawing.shown, drawing.size) != (key.shown, key.size) && !(reading && only_reads)
}

/// Whether the GPU scene on screen, re-projected, still holds a flat `w × h` view at `cam`.
fn scene_holds(app: &RustGisApp, cam: Camera, w: f64, h: f64) -> bool {
    app.map.gpu_frame.as_ref().is_some_and(|f| !f.has_images && f.size == [w, h] && f.fits(&cam))
        && scene_covers(app.map.tex_camera, cam, w, h)
}

/// Which project and map are open, the map's backdrop, and which of its layers, groups and tile
/// layers are drawn, in order: a frame of other layers (one hidden, added, removed or moved since,
/// another basemap, map or project) shows a preview of the change instead of staying on screen.
fn shown_layers(session: &rustgis_engine::Session) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::hash::DefaultHasher::new();
    let project = &session.project;
    let map = project.map();
    (
        &session.path,
        &project.name,
        project.active_map,
        &map.name,
        map.basemap,
        map.paper,
        map.graticule,
        map.graticule_type,
        &map.graticule_crs,
        rustgis_engine::data::raster::crs::grid_generation(),
    )
        .hash(&mut h);
    (map.graticule_on_top, map.graticule_color).hash(&mut h);
    map.swipe.map(|(id, x)| (id, x.to_bits())).hash(&mut h);
    for l in &map.layers {
        // A layer drawn from its whole file (`SourceLayer::chunk_source`) isn't drawn from the rows
        // read for the view, unless they are selected: rows that land change nothing on screen.
        let whole = l.source.as_ref().is_some_and(|s| s.chunk_source().is_some());
        let geometry = (!whole || !l.selection.is_empty()).then_some(l.geometry_rev);
        (
            l.id,
            l.visible,
            l.priority,
            l.min_scale.map(f64::to_bits),
            l.max_scale.map(f64::to_bits),
            geometry,
            l.replacement_revision(),
            &l.definition_query,
            &l.mask,
            &l.selection,
        )
            .hash(&mut h);
        if let Some(s) = &l.source {
            // How many features a frame samples, roughly: it follows the size of the rows read
            // last, and a few more or fewer aren't worth another frame.
            (whole, l.dataset.fields.len(), s.draw_limit().checked_ilog2()).hash(&mut h);
        }
        l.aggregation
            .as_ref()
            .map(|a| (a.hexagons, a.size.to_bits(), a.heat.is_some(), a.cluster.is_some(), a.displacement.is_some()))
            .hash(&mut h);
        l.raster_mask
            .as_ref()
            .map(|m| (&m.raster, m.min.map(f64::to_bits), m.max.map(f64::to_bits), m.inside, m.feather.to_bits()))
            .hash(&mut h);
        l.display_filters.len().hash(&mut h);
        for f in &l.display_filters {
            (&f.name, &f.where_, f.min_scale.map(f64::to_bits), f.max_scale.map(f64::to_bits)).hash(&mut h);
        }
        l.time.as_ref().map(|t| (&t.field, t.window.map(|(a, b)| (a.to_bits(), b.to_bits())))).hash(&mut h);
        if let Some(r) = &l.raster {
            let m = &r.style.mask;
            (
                // Pixels that landed, or a time step's.
                r.is_reading(),
                r.read_generation(),
                r.preview_ok("tracking the displayed pixel allocation").map(std::sync::Arc::as_ptr),
                r.time_zarr.as_ref().map(|z| z.shown),
                m.values.len(),
                m.min.map(f64::to_bits),
                m.max.map(f64::to_bits),
                m.inside,
            )
                .hash(&mut h);
            for v in &m.values {
                v.to_bits().hash(&mut h);
            }
        }
    }
    for g in &map.groups {
        (g.id, g.visible, g.min_scale.map(f64::to_bits), g.max_scale.map(f64::to_bits), &g.children, g.parent).hash(&mut h);
    }
    for t in &map.tiles {
        (&t.name, &t.url, t.draws(), t.over, &t.mask).hash(&mut h);
    }
    // What is drawn, not how it looks: view effects and colour vision, like a layer's style,
    // keep the frame until the exact one (at most `KEEP_FRAME_S`).
    h.finish()
}

/// Whether revision `a` is later than `b` (revisions wrap).
fn later(a: u64, b: u64) -> bool {
    a.wrapping_sub(b).cast_signed() > 0
}

/// Whether a flat map's next exact frame is drawn off the UI thread ([`paint_map`]): a move of the
/// view over a frame it can stand in for, tiles of a raster read in place arriving, streamed reads
/// arriving, or a same-view style/appearance change that leaves what is drawn unchanged. A change
/// to what is drawn goes by [`changes_off_frame`].
fn settles_off_frame(drawing_raster_tiles: bool, frame_to_move: bool, shown: Option<Key>, key: Key) -> bool {
    shown.is_some_and(|k| {
        k.map == key.map
            && k.size == key.size
            && ((k.rev == key.rev
                && (drawing_raster_tiles || (frame_to_move && (k.cam != key.cam || k.draft || k.sources != key.sources))))
                || (frame_to_move && k.shown == key.shown && later(key.rev, k.rev)))
    })
}

/// Whether the frame on screen (`shown`) stands in while the exact frame for `key` is drawn off the
/// UI thread, after a change to what is drawn (visibility, order, priority, scale range, filters,
/// masks, selection, geometry), a streamed read arriving, or a change to the view's size: a frame
/// of the same map, drawn before the change. Switching to another map draws at once.
fn changes_off_frame(shown: Option<Key>, key: Key) -> bool {
    shown.is_some_and(|k| {
        k.map == key.map && (later(key.rev, k.rev) || (k.rev == key.rev && (k.size != key.size || k.sources != key.sources)))
    })
}

/// Whether a change to the map's contents keeps the frame on screen (`shown`) until the exact
/// frame for `key` arrives, instead of a coarse preview of the whole map: the view and the layers
/// shown are the same (a layer's colour, transparency, symbology or labels changed, or its
/// attributes were edited) and its frames are quick to draw (`render_ms`). A preview of a tiled
/// map drew the basemap coarsely too, so dragging a layer's colour or transparency slider made
/// the whole map flicker between blurry and sharp.
fn keeps_frame(shown: Option<Key>, key: Key, render_ms: u64) -> bool {
    render_ms <= KEEP_FRAME_MS && shown.is_some_and(|s| later(key.rev, s.rev) && (s.cam, s.size, s.shown) == (key.cam, key.size, key.shown))
}

/// Whether a frame finished for `done` is shown although the map's contents changed since (to
/// `key`): it is of the same view and layers, and later than the frame on screen (`shown`), which
/// is of an older change too. While a slider is dragged every exact frame is out of date when it
/// finishes; showing none kept the frame from before the drag up until it ended.
fn shows_finished(done: Key, key: Key, shown: Option<Key>) -> bool {
    let view = |k: Key| (k.cam, k.size, k.shown);
    later(key.rev, done.rev) && view(done) == view(key) && shown.is_some_and(|s| later(done.rev, s.rev) && view(s) == view(key))
}

/// How long (s) after a frame is shown tiles arriving wait before the map is drawn again.
const TILE_REDRAW_GAP: f64 = 0.25;

/// The tile cache generation `key` holds at instead of its own, when tiles arrived within
/// [`TILE_REDRAW_GAP`] of the last frame shown: the newest frame of this view, of the one being
/// drawn (`drawing`) and the one on screen (`shown`), so the map is drawn at most a few times a
/// second while they arrive. Generations only grow: a live GPU scene can show newer tiles than
/// the frame still being drawn, and isn't held back to it.
///
/// Holding at the frame on screen while a newer one was being drawn made the two alternate for
/// good: each, once shown, differed from the key held at meanwhile, which started the other again
/// (a tiled map in a projection other than Web Mercator, whose frames take longer, was drawn over
/// and over, keeping a core busy and the app slow).
fn held_tiles(key: Key, drawing: Option<Key>, shown: Option<Key>, since_render: f64) -> Option<u64> {
    let same_view = |k: &Key| Key { tiles: k.tiles, ..key } == *k;
    let newest = [drawing, shown].into_iter().flatten().filter(same_view).max_by_key(|k| k.tiles)?;
    (newest.tiles != key.tiles && since_render < TILE_REDRAW_GAP).then_some(newest.tiles)
}

#[cfg(test)]
mod tile_redraw_tests {
    use super::{KEEP_FRAME_MS, Key, changes_off_frame, held_tiles, keeps_frame, settles_off_frame, shows_finished, superseded};

    fn key(tiles: u64) -> Key {
        Key { rev: 4, cam: (1, 2, 3, 0, 0), size: [800, 600], draft: false, tiles, sources: 0, shown: 0, map: 0 }
    }

    #[test]
    fn replacing_a_project_retires_frames_and_allows_its_tile_notices_again() {
        let mut app = crate::RustGisApp::with_sample();
        let ctx = egui::Context::default();
        // Showing another workspace still retires old map frames before the map is opened.
        app.ws.catalog_view = true;
        let draw = |app: &mut crate::RustGisApp| {
            let mut pass = ctx.run_ui(Default::default(), |ui| super::show(app, ui));
            pass.textures_delta.clear();
        };
        draw(&mut app);
        let (saved, _) = app.session.project.saved_text(None).unwrap();
        for params in [serde_json::json!({"text":saved}), serde_json::json!({})] {
            let error = "Tiles: missing source".to_owned();
            assert!(app.map.tile_errors.insert(error.clone()));
            app.map.key = Some(key(0));
            app.map.texture = Some(ctx.load_texture("old map", egui::ColorImage::filled([1, 1], egui::Color32::RED), Default::default()));
            draw(&mut app);
            assert!(!app.map.tile_errors.insert(error.clone()), "reported once within the same project");
            assert!(app.map.texture.is_some() && app.map.key.is_some());
            // Direct engine ingress also covers an assistant, script or peer opening a project.
            let cmd = if params.get("text").is_some() { "project.openText" } else { "project.new" };
            app.session.run(cmd, &params).unwrap();
            draw(&mut app);
            assert!(app.map.key.is_none() && app.map.texture.is_none() && app.map.gpu_frame.is_none());
            assert!(app.map.tile_errors.insert(error), "reopening the same or another project reports the notice again");
            app.map.tile_errors.clear();
        }
    }

    /// A tile layer's error whose count of tiles changes as the view moves is said once for the
    /// layer and kind; another kind or another layer's is said all the same (#2639).
    #[test]
    fn tile_errors_are_said_once_a_layer_and_kind_whatever_their_counts() {
        use super::say_tile_error;
        use rustgis_engine::render::tile_error_kind;
        assert_eq!(tile_error_kind("Tiles: 12 tiles left out: refused"), "Tiles: # tiles left out: refused");
        assert_eq!(tile_error_kind("Tiles: 3 tiles are partial (first: HTTP 404)"), "Tiles: # tiles are partial (first: HTTP 404)");
        assert_eq!(tile_error_kind("Layer 12: 2 warped tile components left out: x"), "Layer 12: # warped tile components left out: x");
        assert_eq!(tile_error_kind("Tiles: missing source"), "Tiles: missing source");
        // An address names its tile (z/x/y): two tiles' are one kind (#2657).
        let a = tile_error_kind("1 tiles left out: https://b.s3.example/t/3/4/5.png?X-Sig=1 answered with a redirect");
        let b = tile_error_kind("7 tiles left out: https://b.s3.example/t/9/8/7.png?X-Sig=2 answered with a redirect");
        assert_eq!(a, b);
        assert_eq!(a, "# tiles left out: https://b.s3.example/… answered with a redirect");
        // Another server is another kind.
        assert_ne!(a, tile_error_kind("1 tiles left out: https://a.s3.example/t/3/4/5.png answered with a redirect"));
        // Two addresses, one at the end, any case.
        assert_eq!(
            tile_error_kind("from HTTPS://x.example/1/2/3.png to http://y.example/4/5/6.png?k=1"),
            "from HTTPS://x.example/… to http://y.example/…"
        );
        assert_eq!(tile_error_kind("refused by https://x.example"), "refused by https://x.example");
        let mut app = crate::RustGisApp::with_sample();
        let said = |app: &crate::RustGisApp, mark| app.session.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<_>>();
        let mark = app.session.notice_mark();
        for n in [12, 7, 30, 12] {
            say_tile_error(&mut app.map.tile_errors, &mut app.session, format!("Tiles: {n} tiles left out: refused"));
        }
        assert_eq!(said(&app, mark), ["Tiles: 12 tiles left out: refused"]);
        // A new reason, and another layer's, are new.
        say_tile_error(&mut app.map.tile_errors, &mut app.session, "Tiles: 4 tiles left out: HTTP 500".into());
        say_tile_error(&mut app.map.tile_errors, &mut app.session, "Roads: 4 tiles left out: refused".into());
        assert_eq!(said(&app, mark).len(), 3, "{:?}", said(&app, mark));
        // A layer's kinds joined in one error are each said once, under the layer.
        let mark = app.session.notice_mark();
        say_tile_error(&mut app.map.tile_errors, &mut app.session, "Tiles: 9 tiles left out: refused; sprite left out".into());
        assert_eq!(said(&app, mark), ["Tiles: sprite left out"]);
        // Layers whose names hold what a count looks like stay apart.
        let mark = app.session.notice_mark();
        say_tile_error(&mut app.map.tile_errors, &mut app.session, "2024 tiles west: missing source".into());
        say_tile_error(&mut app.map.tile_errors, &mut app.session, "2025 tiles west: missing source".into());
        assert_eq!(said(&app, mark).len(), 2);
        // And those whose names share what comes before their first colon, each kind of both.
        for name in ["Imagery: 2020", "Imagery: 2021"] {
            app.session.map_mut().tiles.push(rustgis_engine::map::TileLayer::new(
                name,
                rustgis_engine::map::TileKind::Raster,
                "https://tiles.test/{z}/{x}/{y}.png",
            ));
        }
        let mark = app.session.notice_mark();
        for name in ["Imagery: 2020", "Imagery: 2021"] {
            say_tile_error(&mut app.map.tile_errors, &mut app.session, format!("{name}: 3 tiles left out: refused; sprite left out"));
        }
        let kinds = ["3 tiles left out: refused", "sprite left out"];
        let each: Vec<String> = ["Imagery: 2020", "Imagery: 2021"].iter().flat_map(|n| kinds.map(|k| format!("{n}: {k}"))).collect();
        assert_eq!(said(&app, mark), each);
    }

    /// What the map view's frames approximated is said once a project each (#2639).
    #[test]
    fn approximations_are_said_once_a_project() {
        let mut app = crate::RustGisApp::with_sample();
        rustgis_engine::render::take_approximations(&[]);
        let mark = app.session.notice_mark();
        super::say_approximations(&mut app);
        assert!(!app.session.notices_since(mark).iter().any(|n| n.text.starts_with("road: ")), "nothing approximated, nothing said");
        use rustgis_engine::data::{Dataset, Geometry, GeometryType};
        use rustgis_engine::geom::Coord;
        use rustgis_engine::map::{Basemap, Camera, LineStroke, Map, symbology::Dash};
        let mut m = Map::new("Map");
        m.basemap = Basemap::Blank;
        let mut d = Dataset::new("road", GeometryType::Polyline, vec![]);
        d.push(Some(Geometry::Line(vec![vec![Coord::new(-1.0, 0.0), Coord::new(1.0, 0.0)]])), vec![]);
        let id = m.add_dataset(d);
        m.layer_mut(id).unwrap().line_strokes = vec![LineStroke { dash: Dash::new(&[0.2, 0.2]), width: Some(4.0), ..Default::default() }];
        let camera = Camera { center: rustgis_engine::geom::lonlat_to_merc(Coord::new(0.0, 0.0)), res: 1500.0, bearing: 0.0, pitch: 0.0 };
        let view = rustgis_engine::render::View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
        for _ in 0..2 {
            rustgis_engine::render::render(&mut m, &view).unwrap();
            super::say_approximations(&mut app);
        }
        let said: Vec<_> = app.session.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.starts_with("road: ")).collect();
        assert!(said.len() == 1 && said[0].starts_with("road: 1 dashed line(s) drawn solid"), "{said:?}");
    }

    #[test]
    fn tiles_arriving_are_held_briefly_after_a_frame() {
        // Shown a moment ago: the new tiles wait; a while ago, they are drawn.
        assert_eq!(held_tiles(key(28), None, Some(key(0)), 0.1), Some(0));
        assert_eq!(held_tiles(key(28), None, Some(key(0)), 0.3), None);
        // Another view isn't held.
        let moved = Key { cam: (9, 9, 9, 0, 0), ..key(0) };
        assert_eq!(held_tiles(key(28), None, Some(moved), 0.1), None);
    }

    #[test]
    fn a_frame_being_drawn_with_newer_tiles_is_not_drawn_again_with_older_ones() {
        // The frame drawn with the tiles that arrived is on its way while an older one was just
        // shown: the key is that frame's, not the older one's.
        assert_eq!(held_tiles(key(28), Some(key(28)), Some(key(0)), 0.1), None);
        // A live scene shown with newer tiles than the frame being drawn isn't held back to it.
        assert_eq!(held_tiles(key(28), Some(key(5)), Some(key(28)), 0.1), None);
        assert_eq!(held_tiles(key(30), Some(key(5)), Some(key(28)), 0.1), Some(28));
        // Simulated: the view's frames alternated between generations 0 and 28 for good.
        let (mut shown, mut drawing, mut since) = (Some(key(0)), Some(key(28)), 0.0);
        let mut started = 0;
        for _ in 0..50 {
            let mut k = key(28);
            if let Some(t) = held_tiles(k, drawing, shown, since) {
                k.tiles = t;
            }
            // The frame being drawn finishes and is shown; another starts if the key differs.
            if let Some(d) = drawing.take() {
                shown = Some(d);
                since = 0.0;
            }
            if shown != Some(k) {
                drawing = Some(k);
                started += 1;
            }
            since += 0.016;
        }
        assert_eq!(started, 0);
        assert_eq!(shown, Some(key(28)));
    }

    /// Layers whose reads land one after another, each before the last frame is done, show as they
    /// come; only the last read, or another change, stops the frame being drawn.
    #[test]
    fn reads_still_on_their_way_dont_stop_a_frame() {
        let landed = Key { sources: 1, shown: 1, ..key(0) };
        assert!(!superseded(key(0), landed, true), "more to come: it finishes");
        assert!(superseded(key(0), landed, false), "the last: the next frame shows it all");
        assert!(superseded(key(0), Key { rev: 5, ..landed }, true), "a change of the user's");
        assert!(superseded(key(0), Key { size: [400, 300], ..landed }, true), "another size");
        assert!(!superseded(key(0), Key { sources: 1, ..key(0) }, false), "nothing drawn changed");
    }

    #[test]
    fn a_change_to_what_is_drawn_or_a_landed_read_stands_the_frame_in() {
        let shown = Some(key(0));
        // A later change to what is drawn, at the same size or another, a resize alone, or a
        // streamed read arriving on the same map.
        assert!(changes_off_frame(shown, Key { rev: 5, shown: 1, ..key(0) }));
        assert!(changes_off_frame(shown, Key { rev: 5, shown: 1, size: [400, 300], ..key(0) }));
        assert!(changes_off_frame(shown, Key { size: [400, 300], ..key(0) }));
        assert!(changes_off_frame(shown, Key { sources: 1, ..key(0) }));
        assert!(changes_off_frame(shown, Key { rev: 5, sources: 1, ..key(0) }));
        // Nothing changed, another map, or no frame: not this way.
        assert!(!changes_off_frame(shown, key(0)));
        assert!(!changes_off_frame(shown, Key { rev: 5, map: 1, ..key(0) }));
        assert!(!changes_off_frame(None, Key { rev: 5, ..key(0) }));
        // A frame of a later revision than the change (revisions wrap) isn't stood in for.
        assert!(!changes_off_frame(Some(Key { rev: 6, ..key(0) }), Key { rev: 5, ..key(0) }));
    }

    #[test]
    fn a_change_to_the_map_is_drawn_at_once_while_raster_tiles_are_drawn() {
        // Tiles of a raster read in place arriving, or the view moved: off the UI thread.
        let moved = Key { cam: (9, 9, 9, 0, 0), ..key(3) };
        assert!(settles_off_frame(true, false, Some(key(3)), key(4)));
        assert!(settles_off_frame(true, false, Some(key(3)), moved));
        // A same-view content restyle or landed streamed read with a frame on screen settles off
        // the UI thread too.
        assert!(settles_off_frame(true, true, Some(key(3)), Key { rev: 5, ..key(3) }));
        assert!(settles_off_frame(false, true, Some(key(3)), Key { rev: 5, ..key(3) }));
        assert!(settles_off_frame(false, true, Some(key(3)), Key { sources: 1, ..key(3) }));
        // A layer shown or hidden, a resize, another map, or no frame on screen: not here (a
        // dropped preview's tiles are still drawn from the file, so this holds for the rest of the
        // session), but by `changes_off_frame`.
        assert!(!settles_off_frame(true, true, Some(key(3)), Key { rev: 5, shown: 1, ..key(3) }));
        assert!(!settles_off_frame(true, false, Some(key(3)), Key { rev: 5, ..key(3) }));
        assert!(!settles_off_frame(true, true, Some(key(3)), Key { size: [400, 300], ..key(3) }));
        assert!(!settles_off_frame(true, true, Some(key(3)), Key { map: 1, ..moved }));
        assert!(!settles_off_frame(true, true, None, key(3)));
        // Without raster tiles, a move with a frame to move settles; the same view doesn't.
        assert!(settles_off_frame(false, true, Some(key(3)), moved));
        assert!(!settles_off_frame(false, true, Some(key(3)), key(3)));
        assert!(!settles_off_frame(false, false, Some(key(3)), moved));
    }

    #[test]
    fn a_change_to_the_contents_keeps_a_quick_frame_instead_of_a_preview() {
        // #1051: a layer's colour changed, the view didn't: the frame on screen stays.
        let changed = Key { rev: 5, ..key(3) };
        assert!(keeps_frame(Some(key(3)), changed, 40));
        assert!(keeps_frame(Some(Key { draft: true, ..key(3) }), changed, 40), "a draft of the view stays too");
        // Slow frames show a preview: the old picture would stay wrong too long.
        assert!(!keeps_frame(Some(key(3)), changed, KEEP_FRAME_MS + 1));
        // Another view, or nothing on screen: a preview.
        assert!(!keeps_frame(Some(Key { cam: (9, 9, 9, 0, 0), ..key(3) }), changed, 40));
        assert!(!keeps_frame(Some(Key { size: [400, 300], ..key(3) }), changed, 40));
        // A layer hidden, added, removed or moved, or another map: a preview.
        assert!(!keeps_frame(Some(Key { shown: 1, ..key(3) }), changed, 40));
        assert!(!keeps_frame(None, changed, 40));
        // Nothing changed: nothing to keep.
        assert!(!keeps_frame(Some(key(3)), key(3), 40));
    }

    #[test]
    fn an_eligible_finished_frame_cannot_cross_its_archive_reload() {
        use rustgis_engine::{
            map::{Map, TileKind, TileLayer},
            render,
        };
        let mut map = Map::new("Archive publication");
        map.tiles.push(TileLayer::new("Target", TileKind::PmTiles, "/finished-frame-revision.pmtiles"));
        let archives = render::archive_revisions([&map]);
        let (shown, done, now) = (Key { rev: 4, ..key(0) }, Key { rev: 6, ..key(0) }, Key { rev: 9, ..key(0) });
        let eligible = || shows_finished(done, now, Some(shown)) && archives.current([&map]);
        assert!(eligible(), "ordinary progressive finished frames still show");
        render::rustgis_tiles::cache::reload_archive("/finished-frame-unrelated.mbtiles");
        assert!(eligible(), "another source does not revoke this worker's frame");
        render::rustgis_tiles::cache::reload_archive(&map.tiles[0].url);
        assert!(shows_finished(done, now, Some(shown)), "the permissive revision fallback alone still accepts it");
        assert!(!eligible(), "archive coherence is also required at adoption");
    }

    #[test]
    fn a_frame_of_an_earlier_change_shows_while_a_slider_is_dragged() {
        let (on_screen, done, now) = (Key { rev: 4, ..key(0) }, Key { rev: 6, ..key(0) }, Key { rev: 9, ..key(0) });
        assert!(shows_finished(done, now, Some(on_screen)));
        // The frame on screen is already of the latest change, or is the finished one.
        assert!(!shows_finished(done, now, Some(now)));
        assert!(!shows_finished(done, now, Some(done)));
        // A frame of another view, or one of the latest change (shown the usual way).
        assert!(!shows_finished(Key { cam: (9, 9, 9, 0, 0), ..done }, now, Some(on_screen)));
        assert!(!shows_finished(now, now, Some(on_screen)));
        assert!(!shows_finished(done, now, None));
        // Older than the frame on screen, or of other layers: not shown.
        assert!(!shows_finished(on_screen, now, Some(done)));
        assert!(!shows_finished(Key { shown: 1, ..done }, now, Some(on_screen)));
        // Revisions wrap.
        let (old, newer, latest) = (Key { rev: u64::MAX, ..key(0) }, Key { rev: 1, ..key(0) }, Key { rev: 3, ..key(0) });
        assert!(shows_finished(newer, latest, Some(old)));
        assert!(!shows_finished(old, latest, Some(newer)));
        // Simulated drag: the contents change every frame and each exact frame takes three.
        // Frames of the drag are shown as they finish, not only the last one after it.
        let (mut shown, mut drawing, mut shown_during) = (Some(on_screen), None::<(Key, u32)>, 0);
        for step in 0..30u64 {
            let k = Key { rev: 10 + step, ..key(0) };
            if let Some((d, 0)) = drawing {
                if shows_finished(d, k, shown) {
                    shown = Some(d);
                    shown_during += 1;
                }
                drawing = None;
            }
            drawing = match drawing {
                Some((d, n)) => Some((d, n - 1)),
                None => Some((k, 2)),
            };
        }
        assert!(shown_during >= 5, "frames shown during the drag: {shown_during}");
    }
}

#[cfg(test)]
mod halo_tests {
    use super::*;
    use rustgis_engine::map::Rgba;

    /// A child process gives the font cache a deterministic built-in-only fixture without
    /// changing this test process's environment or racing its other font tests.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn synthetic_bold_strikes_follow_the_baseline() {
        if std::env::var_os("RUSTGIS_BOLD_PARITY_CHILD").is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "mapview::halo_tests::synthetic_bold_strikes_follow_the_baseline", "--nocapture"])
                .env("RUSTGIS_BOLD_PARITY_CHILD", "1")
                .env("RUSTGIS_BUILTIN_FONTS", "1")
                .output()
                .unwrap();
            assert!(output.status.success(), "{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
            return;
        }
        use rustgis_engine::render::LabelGlyph;
        assert!(rustgis_engine::render::fonts::bold_is_synthetic());
        for curved in [false, true] {
            for angle in [0.0, std::f32::consts::FRAC_PI_2] {
                let mut l = label(None);
                (l.x, l.y, l.size, l.bold, l.halo) = (100.0, 100.0, 30.0, true, None);
                // An unavailable explicit family must use the same fallback as no family.
                l.font = Some(u16::MAX);
                let thick = fallback_bold_width(l.bold, false, l.size * 1.33);
                assert!(thick > 0.0);
                l.font = None;
                assert_eq!(fallback_bold_width(l.bold, false, l.size * 1.33), thick);
                assert_eq!(fallback_bold_width(l.bold, true, l.size * 1.33), 0.0, "a ready named family draws its own face");
                // The named family may already be indexed for exports while egui is still loading
                // it: its fallback stays bold until the readiness flag becomes true.
                l.font = Some(0);
                assert_eq!(fallback_bold_width(l.bold, false, l.size * 1.33), thick);
                l.font = Some(u16::MAX);
                if curved {
                    l.glyphs = vec![LabelGlyph { text: "A".into(), dx: 0.0, dy: 0.0, angle }];
                } else {
                    l.angle = Some(angle);
                }
                let ctx = egui::Context::default();
                crate::theme::install_fonts(&ctx, &[], None);
                let mut output = ctx.run_ui(egui::RawInput::default(), |ui| draw_label(ui.painter(), &l, pos2(l.x, l.y)));
                output.textures_delta.clear();
                let positions: Vec<Pos2> =
                    output.shapes.iter().filter_map(|s| if let egui::Shape::Text(t) = &s.shape { Some(t.pos) } else { None }).collect();
                assert_eq!(positions.len(), 2, "one actual text and one visual strike");
                let ui_shift = positions[1] - positions[0];
                let expected = vec2(thick * angle.cos(), thick * angle.sin());
                assert!((ui_shift - expected).length() < 1e-3, "curved={curved}, angle={angle}: {ui_shift:?}");
            }
        }
    }

    /// On screen too, every callout's line is painted before any label's text (#4528).
    #[test]
    fn callout_lines_are_painted_under_every_label() {
        let mut lined = label(None);
        (lined.collide.callout, lined.collide.underline) = (Some([-20.0, 0.0, -5.0, 0.0]), Some([-5.0, 0.0, 5.0, 0.0]));
        let labels = [lined.clone(), lined];
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx, &[], None);
        let at = [pos2(50.0, 50.0), pos2(100.0, 50.0)];
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| draw_labels(ui.painter(), labels.iter().zip(at)));
        output.textures_delta.clear();
        let is_line = |s: &egui::Shape| matches!(s, egui::Shape::LineSegment { .. });
        let last_line = output.shapes.iter().rposition(|s| is_line(&s.shape)).expect("lines");
        let first_text = output.shapes.iter().position(|s| matches!(s.shape, egui::Shape::Text(_))).expect("texts");
        assert_eq!(output.shapes.iter().filter(|s| is_line(&s.shape)).count(), 8, "two lines and underlines, each over its halo");
        assert!(last_line < first_text, "{last_line} then {first_text}");
    }

    /// On screen too, the line of a polygon's label starts at a dot, over its halo (#4825).
    #[test]
    fn a_polygons_callout_starts_at_a_dot() {
        let circles = |dot: bool| {
            let mut l = label(Some(1.0));
            l.halo = Some(Rgba::rgb(255, 255, 255));
            (l.collide.callout, l.collide.callout_dot) = (Some([-20.0, 0.0, -5.0, 0.0]), dot);
            let ctx = egui::Context::default();
            crate::theme::install_fonts(&ctx, &[], None);
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| draw_labels(ui.painter(), [(&l, pos2(50.0, 50.0))].into_iter()));
            output.textures_delta.clear();
            let circle = |s: &egui::epaint::ClippedShape| match &s.shape {
                egui::Shape::Circle(c) => Some((c.center, c.radius)),
                _ => None,
            };
            output.shapes.iter().filter_map(circle).collect::<Vec<_>>()
        };
        let r = rustgis_engine::render::CALLOUT_DOT;
        assert_eq!(circles(true), [(pos2(30.0, 50.0), r + 1.0), (pos2(30.0, 50.0), r)]);
        assert!(circles(false).is_empty());
    }

    #[test]
    fn a_backgrounds_outline_is_its_rectangle_rounded_and_turned() {
        let r = Rect::from_min_max(pos2(10.0, 20.0), pos2(50.0, 30.0));
        // Square: its four corners, clockwise from the top left.
        assert_eq!(background_outline(r, 0.0, 0.0), vec![r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom()]);
        // Rounded: five points a corner, all within it, the corners themselves cut off.
        let round = background_outline(r, 3.0, 0.0);
        assert_eq!(round.len(), 20);
        assert!(round.iter().all(|p| r.expand(1e-3).contains(*p)));
        assert!(!round.contains(&r.left_top()));
        // A radius past half the shorter side is held to it.
        let most = background_outline(r, 99.0, 0.0);
        assert!(most.iter().all(|p| r.expand(1e-3).contains(*p)));
        // Turned a quarter about its centre: as tall as it was wide.
        let turned = background_outline(r, 0.0, std::f32::consts::FRAC_PI_2);
        let b = Rect::from_points(&turned);
        assert!((b.width() - 10.0).abs() < 1e-3 && (b.height() - 40.0).abs() < 1e-3 && (b.center() - r.center()).length() < 1e-3, "{b:?}");
        // Nothing for a rectangle of no size or no number.
        assert!(background_outline(Rect::from_min_max(pos2(0.0, 0.0), pos2(0.0, 5.0)), 0.0, 0.0).is_empty());
        assert!(background_outline(Rect::from_min_max(pos2(0.0, 0.0), pos2(f32::NAN, 5.0)), 0.0, 0.0).is_empty());
        assert_eq!(background_outline(r, f32::NAN, 0.0).len(), 4);
    }

    fn label(halo_width: Option<f32>) -> PlacedLabel {
        PlacedLabel {
            text: "A".into(),
            x: 0.0,
            y: 0.0,
            size: 10.0,
            color: Rgba::rgb(0, 0, 0),
            halo: Some(Rgba::rgb(255, 255, 255)),
            halo_width,
            bold: false,
            icon: None,
            align: 0.0,
            framed: false,
            italic: false,
            spacing: 0.0,
            font: None,
            line_align: TextAlign::Left,
            angle: None,
            collide: Default::default(),
            glyphs: Vec::new(),
            background: None,
        }
    }

    #[test]
    fn a_halos_copies_reach_its_width_and_stay_few_and_one_coat_see_through() {
        // The thin halo as it always was: eight copies a point round, in its own colour.
        let (thin, c) = halo_coats(&label(None), Rgba::new(255, 255, 255, 225));
        assert_eq!((thin.len(), c), (8, Color32::from_rgba_unmultiplied(255, 255, 255, 225)));
        for w in [0.5, 1.42, 3.0, 10.0, 1e9] {
            let (offsets, _) = halo_coats(&label(Some(w)), Rgba::rgb(255, 255, 255));
            let far = offsets.iter().map(|o| o.length()).fold(0.0, f32::max);
            let reach = rustgis_engine::render::halo_reach(w) * 1.33;
            assert!((far - reach).abs() < 1e-3 && offsets.len() <= MAX_HALO_COATS, "{w}: {far} of {reach}, {}", offsets.len());
        }
        assert!(halo_coats(&label(Some(0.0)), Rgba::rgb(255, 255, 255)).0.is_empty(), "no width, no halo");
        // QGIS's usual buffer (0.5 mm, 1.42 pt) is solid: neighbouring copies on a ring are well
        // under a pixel apart. On every ring, at any width, the copies stand evenly round it.
        // ... with few copies: about as many as the thin halo's two or three times over.
        assert!(halo_coats(&label(Some(1.42)), Rgba::rgb(255, 255, 255)).0.len() <= 24);
        for w in [1.42, 3.0, 10.0] {
            let (offsets, _) = halo_coats(&label(Some(w)), Rgba::rgb(255, 255, 255));
            let mut rings: Vec<(f32, Vec<egui::Vec2>)> = Vec::new();
            for o in offsets {
                match rings.iter_mut().find(|(r, _)| (r - o.length()).abs() < 1e-3) {
                    Some((_, ring)) => ring.push(o),
                    None => rings.push((o.length(), vec![o])),
                }
            }
            for (r, ring) in &rings {
                let gap = std::f32::consts::TAU * r / ring.len() as f32;
                let next = (ring[1] - ring[0]).length();
                assert!((next - 2.0 * r * (gap / (2.0 * r)).sin()).abs() < 1e-3, "{w}: uneven ring {r}");
                if w < 2.0 {
                    assert!(gap <= 1.0, "{w}: ring {r} has gaps of {gap}");
                }
            }
        }
        // Half see-through, shared among its rings: each copy fainter, about one coat in all.
        let (offsets, c) = halo_coats(&label(Some(3.0)), Rgba::new(255, 0, 0, 128));
        assert!(offsets.len() > 8 && c.a() < 128 && c.a() > 0, "{c:?}");
    }
}

#[cfg(test)]
mod picture_tests {
    #[test]
    fn large_pictures_are_refused_before_decoding() {
        let png = |w: u32, h: u32| {
            let mut out = Vec::new();
            image::RgbaImage::new(w, h).write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png).unwrap();
            out
        };
        assert!(super::decode_picture(&png(160, 120)).is_ok());
        // A blank picture compresses to a few KB, but would unpack into far more than shown.
        let bomb = png(4000, 4000);
        assert!(bomb.len() < 4 << 20, "{}", bomb.len());
        assert!(super::decode_picture(&bomb).is_err());
        assert!(super::decode_picture(b"not a picture").is_err());
    }
}

/// An empty click clears the selection when there is one. With nothing selected it does nothing:
/// `select.clear` refuses then ("nothing is selected"), and a click is not a request to be told so.
fn clear_selection_quietly(app: &mut RustGisApp) {
    if app.session.map().selection_count() > 0 {
        let _ = app.session.run("select.clear", &Value::Null);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_engine::data::loss::LossCode;

    /// Play turns from a keyframe saved without a bearing (#4497) at the camera's bearing as Play
    /// started, step after step, as the export does from the camera's bearing as it starts: the
    /// bearing it reaches doesn't drift back into the next step.
    #[test]
    fn play_turns_from_an_older_keyframe_as_the_export_does() {
        use rustgis_engine::map::view::Keyframe;
        let mut s = rustgis_engine::Session::new(rustgis_engine::Project::default());
        let at = |bearing: Option<f64>| Keyframe { center: Coord::new(10.0, 45.0), scale: 2e7, seconds: 1.0, bearing, pitch: None };
        s.map_mut().animation = vec![at(None), at(Some(60.0))];
        s.map_mut().camera.set_bearing(20.0);
        let held = PlayHeld::now(&s);
        let mut playing = Some((0.0, 0));
        let mut t = 0.0;
        // Until the move ends (ten steps of 0.1 fall a hair short of 1, so it takes eleven).
        for _ in 0..12 {
            let Some(now) = playing.filter(|&(_, k)| k == 0) else { break };
            playing = play_step(&mut s, now, held, 0.1);
            t += 0.1f64;
            let e = t.min(1.0);
            let e = e * e * (3.0 - 2.0 * e);
            // The export's frame at the same point of the move, from the camera's 20°.
            let m = s.map();
            let want = Keyframe::turn_between(&m.animation[0], &m.animation[1], e, (20.0, 0.0)).0;
            assert!((m.camera.bearing - want).abs() < 1e-9, "at {t}: {} rather than {want}", m.camera.bearing);
            assert!((m.camera.bearing - (20.0 + 40.0 * e)).abs() < 1e-9);
        }
        assert!((s.map().camera.bearing - 60.0).abs() < 1e-9);
        assert_eq!(playing, Some((0.0, 1)));
        assert_eq!(play_step(&mut s, (0.0, 1), held, 0.1), None, "past the last keyframe Play stops");
    }

    /// Play stops when another map is made active, leaving that map's camera as it was, rather
    /// than turning it to the first map's bearing and pitch; and when the project is replaced.
    #[test]
    fn play_stops_on_another_map() {
        use rustgis_engine::map::view::Keyframe;
        let mut s = rustgis_engine::Session::new(rustgis_engine::Project::default());
        let older = || Keyframe { center: Coord::new(10.0, 45.0), scale: 2e7, seconds: 1.0, bearing: None, pitch: None };
        s.map_mut().animation = vec![older(), older()];
        s.map_mut().camera.set_bearing(20.0);
        s.map_mut().camera.set_pitch(10.0);
        let held = PlayHeld::now(&s);
        let first = s.map().name.clone();
        let playing = play_step(&mut s, (0.0, 0), held, 0.1);
        assert!(playing.is_some());
        s.run("map.new", &serde_json::json!({"name": "B"})).unwrap();
        s.run("map.activate", &serde_json::json!({"name": "B"})).unwrap();
        assert_ne!(s.map().name, first);
        s.map_mut().animation = vec![older(), older()];
        s.map_mut().camera.set_bearing(80.0);
        s.map_mut().camera.set_pitch(40.0);
        let before = s.map().camera;
        assert_eq!(play_step(&mut s, playing.unwrap(), held, 0.1), None);
        assert_eq!(s.map().camera, before, "B's camera is left as it was");
        // The first map deleted, B takes its place (0) and is active: Play stops all the same.
        s.run("map.activate", &serde_json::json!({"name": first})).unwrap();
        let first_index = s.project.active_map;
        let held = PlayHeld::now(&s);
        s.run("map.remove", &serde_json::json!({"name": first})).unwrap();
        assert_eq!((s.project.active_map, s.map().name.as_str()), (first_index, "B"));
        let before = s.map().camera;
        assert_eq!(play_step(&mut s, (0.0, 0), held, 0.1), None);
        assert_eq!(s.map().camera, before, "B's camera is left as it was");
        // A project replaced, with the map Play started on still active, stops it too.
        let held = PlayHeld::now(&s);
        s.opened += 1;
        assert_eq!(play_step(&mut s, (0.0, 0), held, 0.1), None);
    }

    #[test]
    fn a_line_or_ring_is_cut_where_a_place_is_hidden_and_a_ring_wraps_when_its_closing_edge_is_shown() {
        // Places 0..=5 along x; those in `hidden` aren't shown.
        let runs = |hidden: &[f64], closed: bool| {
            let cs: Vec<Coord> = (0..6).map(|i| Coord::new(f64::from(i), 0.0)).collect();
            visible_runs(&cs, closed, |c| (!hidden.contains(&c.x)).then(|| pos2(c.x as f32, 0.0)))
                .into_iter()
                .map(|(r, closed)| (r.iter().map(|p| p.x as i32).collect::<Vec<_>>(), closed))
                .collect::<Vec<_>>()
        };
        // All shown: one run, closed as it was.
        assert_eq!(runs(&[], true), [(vec![0, 1, 2, 3, 4, 5], true)]);
        assert_eq!(runs(&[], false), [(vec![0, 1, 2, 3, 4, 5], false)]);
        // A line cut at a hidden place: two open runs, nothing across the hole.
        assert_eq!(runs(&[2.0], false), [(vec![0, 1], false), (vec![3, 4, 5], false)]);
        // A ring with its closing edge between two shown places: the last run joins the first.
        assert_eq!(runs(&[2.0], true), [(vec![3, 4, 5, 0, 1], false)]);
        // A ring with its first place hidden: no wrap, the closing edge isn't shown.
        assert_eq!(runs(&[0.0, 3.0], true), [(vec![1, 2], false), (vec![4, 5], false)]);
        // Several hidden in a row, or all hidden: no empty run.
        assert_eq!(runs(&[1.0, 2.0], false), [(vec![0], false), (vec![3, 4, 5], false)]);
        assert!(runs(&[0.0, 1.0, 2.0, 3.0, 4.0, 5.0], true).is_empty());
    }

    #[test]
    fn a_point_is_inside_a_ring_by_the_even_odd_rule_and_a_segment_has_a_distance() {
        let square = [pos2(0.0, 0.0), pos2(10.0, 0.0), pos2(10.0, 10.0), pos2(0.0, 10.0)];
        assert!(ring_contains(&square, pos2(5.0, 5.0)));
        assert!(!ring_contains(&square, pos2(15.0, 5.0)));
        // A point level with a horizontal edge is not counted twice.
        assert!(!ring_contains(&square, pos2(-1.0, 10.0)));
        // A hole: the inner ring takes the point out again (the parity `shape_graphic_at` counts).
        let hole = [pos2(3.0, 3.0), pos2(7.0, 3.0), pos2(7.0, 7.0), pos2(3.0, 7.0)];
        let rings = [&square[..], &hole[..]];
        let inside = |p| rings.iter().filter(|r| ring_contains(r, p)).count() % 2 == 1;
        assert!(inside(pos2(1.0, 1.0)) && !inside(pos2(5.0, 5.0)));
        assert_eq!(distance_to_segment(pos2(3.0, 4.0), pos2(0.0, 0.0), pos2(0.0, 0.0)), 5.0);
        assert_eq!(distance_to_segment(pos2(5.0, 3.0), pos2(0.0, 0.0), pos2(10.0, 0.0)), 3.0);
        assert_eq!(distance_to_segment(pos2(-4.0, 3.0), pos2(0.0, 0.0), pos2(10.0, 0.0)), 5.0);
    }

    /// Something else changing the project (a relay, a plugin, a script) ends a shape or a text being
    /// dragged, which was grabbed in what it may have changed; another kind of drag is left alone.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_change_made_by_something_else_ends_a_held_shape_or_text() {
        let shape = DragKind::Shape { layer: 1, row: 0, from: Coord::new(0.0, 0.0), scene: (1, 1) };
        let text = DragKind::Text { layer: 1, row: 0, origin: Pos2::ZERO };
        for held in [shape, text] {
            let mut mv = MapView { drag: Some((Pos2::ZERO, held)), ..MapView::default() };
            mv.cancel_edit_drags();
            assert!(mv.drag.is_none());
        }
        let mut mv = MapView { drag: Some((Pos2::ZERO, DragKind::Pan)), ..MapView::default() };
        mv.cancel_edit_drags();
        assert!(mv.drag.is_some(), "another drag is not this one's to end");
    }

    #[test]
    fn the_split_map_uses_display_detail_and_refreshes_when_it_changes() {
        #[cfg(not(target_arch = "wasm32"))]
        if crate::isolate_account_test("mapview::tests::the_split_map_uses_display_detail_and_refreshes_when_it_changes") {
            return;
        }
        use rustgis_engine::render::rustgis_tiles::{cache, template};
        let _turn = crate::fetching::turn();
        let ready = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let held = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(cache::Done, Vec<u8>)>::new()));
        let (deliver, requests) = (ready.clone(), held.clone());
        cache::set_fetcher(move |url, done| {
            let mut image = image::RgbaImage::from_pixel(256, 256, image::Rgba([220, 40, 40, 255]));
            if url.starts_with("https://split-detail.test/19/") {
                image = image::RgbaImage::from_pixel(256, 256, image::Rgba([40, 40, 220, 255]));
            }
            let mut bytes = std::io::Cursor::new(Vec::new());
            image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
            if url.starts_with("https://split-detail.test/19/") && !deliver.load(std::sync::atomic::Ordering::Acquire) {
                requests.lock().unwrap().push((done, bytes.into_inner()));
            } else {
                done(Ok(bytes.into_inner()));
            }
        });
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.map.gpu_enabled = false;
        app.run("ui.sharpTiles", json!({"on": true})).unwrap();
        let map = app.session.map_mut();
        map.basemap = rustgis_engine::map::Basemap::Blank;
        map.graticule = false;
        map.set_projection(Projection::Custom("EPSG:32638".into()));
        map.camera.center = map.to_map(Coord::new(45.0, 0.0)).unwrap();
        map.camera.res = 0.75;
        let mut tiles = rustgis_engine::map::TileLayer::new(
            "Detail",
            rustgis_engine::map::TileKind::Raster,
            "https://split-detail.test/{z}/{x}/{y}.png",
        );
        tiles.max_zoom = 19;
        map.tiles.push(tiles);
        let view = View { width: 1100.0, height: 20.0, pixels_per_point: 2.0, camera: map.camera, sky: true };
        template::with_display_scale(1.0, || {
            rustgis_engine::render::render(map, &view).unwrap();
            cache::wait(std::time::Duration::from_secs(2));
            rustgis_engine::render::render(map, &view).unwrap();
        });
        let ctx = egui::Context::default();
        let mut input = egui::RawInput { max_texture_side: Some(4096), ..Default::default() };
        input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(2.0);
        let mut output = ctx.run_ui(input, |ui| {
            split_view(&mut app, ui, 0, Rect::from_min_size(Pos2::ZERO, vec2(1100.0, 20.0)), &Tokens::light());
        });
        output.textures_delta.clear();
        ready.store(true, std::sync::atomic::Ordering::Release);
        let held = std::mem::take(&mut *held.lock().unwrap());
        assert!(!held.is_empty(), "fine source tiles must remain pending through the first split frame");
        for (done, bytes) in held {
            done(Ok(bytes));
        }
        cache::wait(std::time::Duration::from_secs(2));
        for sharp in [true, false, true] {
            app.run("ui.sharpTiles", json!({"on": sharp})).unwrap();
            let mut input = egui::RawInput { max_texture_side: Some(4096), ..Default::default() };
            input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(2.0);
            let mut output = ctx.run_ui(input, |ui| {
                split_view(&mut app, ui, 0, Rect::from_min_size(Pos2::ZERO, vec2(1100.0, 20.0)), &Tokens::light());
            });
            let texture = &app.map.split.as_ref().unwrap().1;
            let deltas = output.textures_delta.set.get(&texture.id()).expect("the split map redraws when detail or available tiles change");
            let egui::ImageData::Color(image) = &deltas.last().unwrap().image;
            let expected = if sharp { Color32::from_rgb(40, 40, 220) } else { Color32::from_rgb(220, 40, 40) };
            assert_eq!(image[(1100, 20)], expected, "the split map must match display source detail");
            output.textures_delta.clear();
        }
    }

    /// #3750: a cheaper pan preview must not swap the basemap's source imagery.
    #[test]
    fn dragging_keeps_the_display_tile_detail() {
        #[cfg(not(target_arch = "wasm32"))]
        if crate::isolate_account_test("mapview::tests::dragging_keeps_the_display_tile_detail") {
            return;
        }
        use rustgis_engine::render::rustgis_tiles::cache;
        let _turn = crate::fetching::turn();
        let tile = |color| {
            let mut bytes = std::io::Cursor::new(Vec::new());
            image::RgbaImage::from_pixel(256, 256, image::Rgba(color)).write_to(&mut bytes, image::ImageFormat::Png).unwrap();
            bytes.into_inner()
        };
        let coarse = tile([220, 40, 40, 255]);
        let sharp = tile([40, 40, 220, 255]);
        cache::set_fetcher(move |url, done| {
            let z = url.strip_prefix("https://detail.test/").unwrap().split('/').next().unwrap();
            done(Ok(if z == "19" { sharp.clone() } else { coarse.clone() }));
        });
        for projection in ["mercator", "EPSG:32638"] {
            let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
            app.map.inline_frames = true;
            app.map.hide_overlays = true;
            app.run("ui.sharpTiles", json!({"on": true})).unwrap();
            app.run("map.addTiles", json!({"url": "https://detail.test/{z}/{x}/{y}.png", "minZoom": 18, "maxZoom": 19})).unwrap();
            app.run("map.projection", json!({"type": projection})).unwrap();
            app.run("map.camera", json!({"lon": 45.449, "lat": 35.532, "scale": 1199})).unwrap();
            let ctx = egui::Context::default();
            let mut time = 0.0;
            let mut pixel = Color32::TRANSPARENT;
            let mut frame = |app: &mut RustGisApp| {
                time += 1.0;
                let mut input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(500.0, 300.0))),
                    time: Some(time),
                    ..Default::default()
                };
                input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(2.0);
                let mut out = ctx.run_ui(input, |ui| main_view(app, ui, &Tokens::light()));
                #[cfg(not(target_arch = "wasm32"))]
                if app.map.tilt_settle.busy() {
                    app.map.tilt_settle.wait_for_result().unwrap();
                }
                if let Some(texture) = &app.map.texture
                    && let Some(deltas) = out.textures_delta.set.get(&texture.id())
                {
                    let egui::ImageData::Color(image) = &deltas.last().unwrap().image;
                    pixel = image[(image.resolution()[0] / 2, image.resolution()[1] / 2)];
                }
                out.textures_delta.clear();
                pixel
            };
            for _ in 0..3 {
                frame(&mut app);
            }
            assert_eq!(frame(&mut app), Color32::from_rgb(40, 40, 220), "{projection}: sharp resting tiles");
            // Uncover the old frame so the actual map view draws a half-resolution gap frame.
            app.map.drag = Some((Pos2::ZERO, DragKind::Pan));
            app.map.motion_cost = 64.0;
            let cam = &mut app.session.map_mut().camera;
            cam.center.x += cam.res * 200.0;
            for _ in 0..3 {
                frame(&mut app);
            }
            assert!(app.map.key.unwrap().draft, "{projection}: the pan drew a preview");
            assert!(
                (app.map.texture.as_ref().unwrap().resolution_vec2().x as f64) < app.map.tex_size.0 * 2.0,
                "{projection}: the preview is cheaper than the display"
            );
            assert_eq!(frame(&mut app), Color32::from_rgb(40, 40, 220), "{projection}: dragging must keep zoom 19");
            app.map.drag = None;
            app.map.last_interaction = -10.0;
            for _ in 0..3 {
                frame(&mut app);
            }
            assert!(!app.map.key.unwrap().draft);
            assert_eq!(frame(&mut app), Color32::from_rgb(40, 40, 220), "{projection}: release keeps the same imagery");
        }
    }

    #[test]
    fn blank_paper_follows_the_theme_around_a_raster() {
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        use rustgis_engine::map::{Basemap, RasterLayer};

        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let map = app.session.map_mut();
        let gt = GeoTransform { origin_x: -20.0, origin_y: 20.0, pixel_width: 10.0, pixel_height: -10.0 };
        let image = Raster::new("image", 4, 4, vec![vec![100.0; 16]], gt, Crs::WebMercator, None, ColorHint::Gray, "Byte").unwrap();
        map.add_raster("image", RasterLayer::from_path(image, "image.tif"));
        map.camera = Camera::new(Coord::new(0.0, 0.0), 1.0);
        map.basemap = Basemap::Blank;
        map.graticule = false;
        app.map.hide_overlays = true;
        // Each frame here is the one drawn for the paper it changed to, not the one standing in.
        app.map.inline_frames = true;
        let ctx = egui::Context::default();
        let frame = |app: &mut RustGisApp, theme: Tokens| {
            let input = egui::RawInput { time: Some(10.0), ..Default::default() };
            let mut output = ctx.run_ui(input, |ui| {
                ui.set_max_size(vec2(128.0, 128.0));
                main_view(app, ui, &theme);
            });
            let id = app.map.texture.as_ref().unwrap().id();
            let pixels = output.textures_delta.set.get(&id).map(|deltas| {
                let egui::ImageData::Color(image) = &deltas.last().unwrap().image;
                (image[(0, 0)], image[(image.resolution()[0] / 2, image.resolution()[1] / 2)])
            });
            output.textures_delta.clear();
            pixels
        };
        let (paper, raster) = frame(&mut app, Tokens::dark()).unwrap();
        assert_eq!(paper, Tokens::dark().canvas);
        assert_ne!(raster, paper);
        for theme in [Tokens::light(), Tokens::dark(), Tokens::light()] {
            assert_eq!(frame(&mut app, theme), Some((theme.canvas, raster)));
            assert!(app.session.map().paper.is_none(), "the map keeps its own paper for saving and export");
        }
        app.run("map.basemap", json!({"name": "blank", "color": "#663344"})).unwrap();
        assert_eq!(frame(&mut app, Tokens::light()), Some((Color32::from_rgb(0x66, 0x33, 0x44), raster)));
        assert_eq!(frame(&mut app, Tokens::dark()), None, "fixed paper needs no new frame");
        app.run("map.basemap", json!({"name": "blank", "color": "#FFFFFF"})).unwrap();
        assert_eq!(frame(&mut app, Tokens::dark()), Some((Color32::WHITE, raster)));
        let saved = serde_json::to_string(&app.session.project).unwrap();
        assert_eq!(rustgis_engine::Project::from_json(&saved).unwrap().map().paper, app.session.map().paper);
        app.run("map.basemap", json!({"name": "blank", "color": null})).unwrap();
        assert_eq!(frame(&mut app, Tokens::dark()), Some((Tokens::dark().canvas, raster)));
    }

    fn pixel_app() -> RustGisApp {
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let raster = Raster::new(
            "pixel",
            1,
            1,
            vec![vec![7.]],
            GeoTransform { origin_x: 10., origin_y: 46., pixel_width: 1., pixel_height: -1. },
            Crs::LonLat,
            None,
            ColorHint::Gray,
            "Float32",
        )
        .unwrap();
        let mut layer = rustgis_engine::map::raster::RasterLayer::from_path(raster, "/nonexistent-rustgis-point/pixel.tif");
        layer.in_place = true;
        app.session.map_mut().add_raster("pixel", layer);
        app
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn successful_pixel_source(app: &mut RustGisApp) -> tempfile::NamedTempFile {
        let mut raster = app.session.map().layers[0].raster.as_ref().unwrap().preview_ok("test fixture").unwrap().as_ref().clone();
        let full = rustgis_engine::data::raster::Raster::new(
            "full",
            1,
            1,
            vec![vec![19.25]],
            raster.transform,
            raster.crs,
            None,
            rustgis_engine::data::raster::ColorHint::Gray,
            "Float32",
        )
        .unwrap();
        let bytes = rustgis_engine::data::raster::cogwrite::write(&full, 0).unwrap();
        let file = tempfile::Builder::new().suffix(".tif").tempfile().unwrap();
        std::fs::write(file.path(), bytes).unwrap();
        raster.set_embedded_source_revision(rustgis_engine::data::raster::FileRevision::of(file.path()).unwrap());
        let mut layer = rustgis_engine::map::raster::RasterLayer::from_path(raster, file.path().to_str().unwrap());
        layer.in_place = true;
        app.session.map_mut().layers[0].raster = Some(layer);
        file
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn generic_desktop_identify_opens_popup_and_lands_full_resolution() {
        let mut app = pixel_app();
        let _file = successful_pixel_source(&mut app);
        app.reads_off_frame = true;
        let answer = app.run("identify", json!({"lon":10.5,"lat":45.5})).unwrap();
        assert_eq!(answer["pixelState"], "pending");
        let slot = app.map.popup.as_ref().expect("generic Identify opens its popup").pixel_read.clone().unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while slot.lock().unwrap().is_none() {
            assert!(std::time::Instant::now() < deadline, "pixel read did not finish");
            std::thread::yield_now();
        }
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1000., 700.)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                app.logic(ui.ctx());
            },
            app,
        );
        h.run_steps(2);
        let popup = h.state().map.popup.as_ref().unwrap();
        assert!(popup.pixel_read.is_none());
        assert_eq!(popup.info["pixelState"], "value", "{}", popup.info);
        assert_eq!(popup.info["attributes"]["Band 1"], "19.25");
    }

    /// A long key and a wall of `<Null>` values (as with `osm_strait_all_4326`) must not make
    /// the grid wider than the panel: the header's controls end at the panel's right edge.
    #[test]
    fn popup_header_reaches_the_panel_right_edge_with_a_long_key() {
        let mut app = pixel_app();
        let mut attrs = serde_json::Map::new();
        for k in [
            "access",
            "addr:housenumber",
            "addr:state",
            "CEMT",
            "GNS:dsg_code",
            "GNS:id",
            "GNS:modify_date",
            "NHD:ComID",
            "NHD:FCode",
            "NHD:FType",
            "NHD:ReachCode",
            "NHD:way_id",
            "open_water",
            "operator",
            "place",
        ] {
            attrs.insert(k.into(), json!(null));
        }
        attrs.insert("name".into(), json!("Test Feature"));
        attrs.insert("natural".into(), json!("strait"));
        attrs.insert("osm_type".into(), json!("node"));
        attrs.insert("osm_id".into(), json!(9062347872u64));
        attrs.insert("osm_url".into(), json!("https://www.openstreetmap.org/node/9062347872"));
        attrs.insert("geom_class".into(), json!("point"));
        attrs.insert("seamark:recommended_track:minimum_depth".into(), json!(null));
        let rows = attrs.len();
        let mut attrs2 = serde_json::Map::new();
        attrs2.insert("name".into(), json!("Other"));
        let info = json!({
            "layer": "osm_strait_all_4326",
            "attributes": serde_json::Value::Object(attrs.clone()),
            "results": [{"layer":"osm_strait_all_4326","attributes":serde_json::Value::Object(attrs)},
                        {"layer":"osm_strait_all_4326","attributes":serde_json::Value::Object(attrs2)}],
        });
        let (map, opened) = (app.session.project.active_map, app.session.opened);
        app.map.popup = Some(Popup::new(info, Coord::new(10.5, 45.5), map, opened));
        app.map.popup_rev = app.session.revision;
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1000., 700.)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                }
                let rect = ui.max_rect();
                super::popup(app, ui, rect);
            },
            app,
        );
        h.run_steps(4);
        let key = ("osm_strait_all_4326".to_string(), "Test Feature".to_string(), rows);
        let panel = h.ctx.memory(|m| m.area_rect(egui::Id::unique(("identify_popup", &key)))).expect("the popup area is laid out");
        // The header's padding is 12px (plus the 1px frame stroke): the close button must end on
        // the panel's right edge, not short of it.
        assert_close_button_at_panel_edge(&h, panel);
    }

    /// The close button ends 12px padding + 1px stroke from the panel's right edge.
    fn assert_close_button_at_panel_edge(h: &egui_kittest::Harness<'_, RustGisApp>, panel: Rect) {
        use egui_kittest::kittest::Queryable;
        let gap = panel.right() - h.get_by_label("×").rect().right();
        assert!((gap - 13.0).abs() <= 1.5, "the close button ends {gap}px from the panel's right edge");
    }

    /// Short keys must not widen the rows past the header: the close button ends on the panel's right edge.
    #[test]
    fn a_short_popup_header_reaches_the_panel_right_edge() {
        let h = popup_harness(vec2(1000., 700.), json!({"name": "Short", "gb": "450000"}));
        let panel = popup_panel(&h, "Short", 2);
        assert_close_button_at_panel_edge(&h, panel);
    }

    /// Just the popup, in a bare harness: fonts are installed once, then `popup` draws each frame.
    fn bare_popup_harness(app: RustGisApp) -> egui_kittest::Harness<'static, RustGisApp> {
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1000.0, 700.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                let rect = ui.max_rect();
                super::popup(app, ui, rect);
            },
            app,
        );
        h.run_steps(4);
        h
    }

    /// A long feature title must yield to the header controls instead of painting underneath
    /// them: the controls are laid out first, and the title gets only the width left beside them.
    #[test]
    fn popup_long_title_leaves_room_for_pin_and_other_controls() {
        use egui_kittest::kittest::Queryable;
        let mut app = pixel_app();
        let title = "DITO Batangas Super Core Data Center";
        let info = json!({
            "layer": "datacenters_enriched",
            "layerId": 0,
            "fid": 0,
            "attributes": {
                "name": title,
                "address": "Amber Street, 4200 Batangas, Philippines",
                "city": "Batangas",
            },
        });
        let (map, opened) = (app.session.project.active_map, app.session.opened);
        app.map.popup = Some(Popup::new(info, Coord::new(10.5, 45.5), map, opened));
        app.map.popup_rev = app.session.revision;
        let h = bare_popup_harness(app);
        // The title also appears as the value in the attribute rows; the header one is top-most.
        let title_rect =
            h.query_all_by_label(title).map(|n| n.rect()).min_by(|a, b| a.top().total_cmp(&b.top())).expect("the header title");
        assert!(title_rect.width() > 40.0, "the header title gets real leftover width, not a collapsed strip: {title_rect:?}");
        let pin = h.get_by_label("Pin Popup").rect();
        let zoom = h.get_by_label("Zoom To").rect();
        let close = h.get_by_label("×").rect();
        assert!(title_rect.right() <= pin.left() + 0.5, "the long title {title_rect:?} must end before the Pin button {pin:?}");
        assert!(pin.right() <= zoom.left() + 0.5, "Pin {pin:?} must sit left of Zoom To {zoom:?}");
        assert!(zoom.right() <= close.left() + 0.5, "Zoom To {zoom:?} must sit left of × {close:?}");
    }

    /// The Pin button sits immediately left of Zoom To in the popup header.
    #[test]
    fn pin_button_sits_left_of_zoom_to_in_the_popup_header() {
        use egui_kittest::kittest::Queryable;
        let mut h = selection_harness();
        h.state_mut().run("tool.set", json!({"tool": "explore"})).unwrap();
        for _ in 0..4 {
            h.step();
        }
        selection_click(&mut h, [0.5, 0.5]);
        for _ in 0..4 {
            h.step();
        }
        assert!(h.state().map.popup.is_some(), "the point opened a feature popup");
        let pin = h.get_by_label("Pin Popup").rect();
        // The selection ribbon also has a Zoom To button; take the one in the popup header,
        // nearest the Pin button's row.
        let zoom = h
            .query_all_by_label("Zoom To")
            .map(|n| n.rect())
            .min_by(|a, b| (a.center().y - pin.center().y).abs().total_cmp(&(b.center().y - pin.center().y).abs()))
            .expect("a Zoom To button");
        let close = h
            .query_all_by_label("×")
            .map(|n| n.rect())
            .filter(|r| r.left() > pin.right())
            .min_by(|a, b| (a.center().y - pin.center().y).abs().total_cmp(&(b.center().y - pin.center().y).abs()))
            .expect("the close button");
        assert!(pin.right() <= zoom.left() + 0.5, "Pin {pin:?} must sit left of Zoom To {zoom:?}");
        assert!(zoom.right() <= close.left() + 0.5, "Zoom To {zoom:?} must sit left of × {close:?}");
    }

    /// Unpinned, an empty click closes the popup as before. Pinned, empty clicks and panning leave
    /// it open at the same screen position; clicking another feature replaces what it shows and
    /// keeps it pinned; pressing Pin again restores the old behaviour.
    #[test]
    fn pinned_popup_stays_on_screen_through_blank_clicks_and_panning() {
        use egui_kittest::kittest::Queryable;
        let mut h = selection_harness();
        h.state_mut().run("tool.set", json!({"tool": "explore"})).unwrap();
        for _ in 0..4 {
            h.step();
        }
        selection_click(&mut h, [0.5, 0.5]);
        for _ in 0..3 {
            h.step();
        }
        assert!(h.state().map.popup.is_some(), "clicking a point identifies it");
        selection_click(&mut h, [3.5, 3.5]);
        h.step();
        assert!(h.state().map.popup.is_none(), "an empty click closes an unpinned popup");

        selection_click(&mut h, [0.5, 0.5]);
        for _ in 0..3 {
            h.step();
        }
        h.get_by_label("Pin Popup").click();
        h.run_steps(2);
        assert!(h.state().map.popup_pinned, "clicking Pin activates the mode");
        assert!(h.query_by_label("Unpin Popup").is_some(), "the active pin names its undo action");
        let pinned_pos = h.state().map.popup.as_ref().unwrap().pin_pos.expect("pinned popup remembers its screen place");
        selection_click(&mut h, [3.5, 3.5]);
        for _ in 0..2 {
            h.step();
        }
        assert!(h.state().map.popup.is_some(), "a pinned popup stays open on an empty click");

        let camera = h.state().session.map().camera.center;
        let blank = selection_screen(&h, [3.5, 3.5]);
        let end = blank + vec2(60., -30.);
        selection_pointer(&mut h, blank, Some(true), egui::Modifiers::NONE);
        selection_pointer(&mut h, end, None, egui::Modifiers::NONE);
        selection_pointer(&mut h, end, Some(false), egui::Modifiers::NONE);
        for _ in 0..3 {
            h.step();
        }
        assert_ne!(h.state().session.map().camera.center, camera, "dragging panned the map");
        assert!(h.state().map.popup.is_some(), "a pinned popup stays open while the map pans");
        let after = h.state().map.popup.as_ref().unwrap().pin_pos.unwrap();
        assert!(
            (after.x - pinned_pos.x).abs() < 0.01 && (after.y - pinned_pos.y).abs() < 0.01,
            "the pinned popup moved from {pinned_pos:?} to {after:?}"
        );

        selection_click(&mut h, [2.0, 2.0]);
        for _ in 0..3 {
            h.step();
        }
        let pp = h.state().map.popup.as_ref().expect("still open after clicking another feature");
        assert!((pp.at.x - 2.0).abs() < 0.2 && (pp.at.y - 2.0).abs() < 0.2, "clicking another feature replaced the popup");
        assert!(h.state().map.popup_pinned, "clicking another feature keeps the mode");

        h.get_by_label("Unpin Popup").click();
        h.run_steps(2);
        assert!(!h.state().map.popup_pinned);
        selection_click(&mut h, [3.5, 3.5]);
        for _ in 0..2 {
            h.step();
        }
        assert!(h.state().map.popup.is_none(), "unpinned, an empty click closes it again");
    }

    /// × closes the popup but keeps the sticky pin mode, so the next popup opens pinned at its own
    /// anchor; Unpin restores anchor-following. Pin sits in the header, left of ×.
    #[test]
    fn pin_toggle_is_remembered_across_popups_and_x_keeps_the_mode() {
        use egui_kittest::kittest::Queryable;
        let make = |app: &RustGisApp, name: &str| {
            Popup::new(
                json!({"layer": "layer", "attributes": {"name": name}}),
                Coord::new(10.5, 45.5),
                app.session.project.active_map,
                app.session.opened,
            )
        };
        let mut app = pixel_app();
        app.map.popup = Some(make(&app, "First"));
        app.map.popup_rev = app.session.revision;
        let mut h = bare_popup_harness(app);
        let pin = h.get_by_label("Pin Popup").rect();
        let close = h.get_by_label("×").rect();
        assert!(pin.right() <= close.left() + 1.0, "Pin {pin:?} sits left of × {close:?}");
        h.get_by_label("Pin Popup").click();
        h.run_steps(2);
        assert!(h.state().map.popup_pinned, "clicking Pin activates the mode");
        assert!(h.query_by_label("Unpin Popup").is_some());
        let fixed = h.state().map.popup.as_ref().unwrap().pin_pos.expect("pinned popup keeps its screen position");
        h.run_steps(3);
        let again = h.state().map.popup.as_ref().unwrap().pin_pos.unwrap();
        assert!((again.x - fixed.x).abs() < 0.01 && (again.y - fixed.y).abs() < 0.01, "position is stable");

        h.get_by_label("×").click();
        h.run_steps(2);
        assert!(h.state().map.popup.is_none(), "× closes the popup");
        assert!(h.state().map.popup_pinned, "× keeps the pin mode for the next popup");

        let (map, opened) = {
            let a = h.state();
            (a.session.project.active_map, a.session.opened)
        };
        let info = json!({"layer": "layer", "attributes": {"name": "Second"}});
        let app = h.state_mut();
        app.map.popup = Some(Popup::new(info, Coord::new(10.5, 45.5), map, opened));
        app.map.popup_rev = app.session.revision;
        h.run_steps(3);
        assert!(h.state().map.popup_pinned);
        assert!(h.state().map.popup.as_ref().unwrap().pin_pos.is_some(), "the new popup is pinned at its own anchor");
        assert!(h.query_by_label("Unpin Popup").is_some());
        h.get_by_label("Unpin Popup").click();
        h.run_steps(2);
        assert!(!h.state().map.popup_pinned);
        assert!(h.state().map.popup.as_ref().unwrap().pin_pos.is_none(), "unpinned, the popup follows its anchor again");
    }

    /// Map-view gestures (pan, zoom, empty click, navigation) close an unpinned popup through
    /// `dismiss_popup`; a pinned popup stays open, while another map still closes it.
    #[test]
    fn pinned_popup_ignores_map_view_dismissals_only() {
        let mut app = pixel_app();
        let fresh = |app: &RustGisApp| {
            Popup::new(
                json!({"layer": "layer", "attributes": {"name": "Pinned"}}),
                Coord::new(10.5, 45.5),
                app.session.project.active_map,
                app.session.opened,
            )
        };
        app.map.popup = Some(fresh(&app));
        app.map.dismiss_popup();
        assert!(app.map.popup.is_none(), "an unpinned popup closes on map gestures");
        app.map.popup = Some(fresh(&app));
        app.map.popup_pinned = true;
        for _ in 0..3 {
            app.map.dismiss_popup();
        }
        assert!(app.map.popup.is_some(), "a pinned popup survives view gestures");
        app.map.popup.as_mut().unwrap().map = app.session.project.active_map + 1;
        app.map.popup_rev = app.session.revision.wrapping_add(1);
        follow_popup(&mut app);
        assert!(app.map.popup.is_none(), "another map closes the popup even while pinned");
    }

    /// The popup alone on a map of this size, showing one feature with these attributes.
    fn popup_harness(size: egui::Vec2, attrs: Value) -> egui_kittest::Harness<'static, RustGisApp> {
        let mut app = pixel_app();
        let (map, opened) = (app.session.project.active_map, app.session.opened);
        app.map.popup = Some(Popup::new(json!({"layer": "Tracks", "attributes": attrs}), Coord::new(10.5, 45.5), map, opened));
        app.map.popup_rev = app.session.revision;
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(size).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                }
                let rect = ui.max_rect();
                super::popup(app, ui, rect);
            },
            app,
        );
        h.run_steps(4);
        h
    }

    fn popup_panel(h: &egui_kittest::Harness<'_, RustGisApp>, title: &str, rows: usize) -> Rect {
        let key = ("Tracks".to_string(), title.to_string(), rows);
        h.ctx.memory(|m| m.area_rect(egui::Id::unique(("identify_popup", &key)))).expect("the popup area is laid out")
    }

    /// The size the corner grip remembers for the next popup, if the grip has set it.
    fn remembered_limit(h: &egui_kittest::Harness<'_, RustGisApp>) -> Option<egui::Vec2> {
        h.ctx.data(|d| d.get_temp::<egui::Vec2>(egui::Id::unique("identify_popup_limit")))
    }

    /// The grip's drag point, found by its accessible name: a 6px inset from the panel corner.
    fn grip_drag_point(h: &egui_kittest::Harness<'_, RustGisApp>) -> egui::Pos2 {
        use egui_kittest::kittest::Queryable;
        h.get_by_label("Resize Popup").rect().max - vec2(6.0, 6.0)
    }

    /// A feature with a name and `n` extra fields, for the grip tests.
    fn feature_of(name: &str, n: usize) -> Value {
        let mut attrs = serde_json::Map::new();
        attrs.insert("name".into(), json!(name));
        for i in 0..n {
            attrs.insert(format!("field_{i}"), json!(format!("value {i}")));
        }
        Value::Object(attrs)
    }

    /// On a map too narrow for the longest name, the name wraps: the values keep their column, and
    /// the popup and its close button stay on the map.
    #[test]
    fn a_popup_on_a_narrow_map_keeps_room_for_the_values() {
        use egui_kittest::kittest::Queryable;
        let long = "seamark:recommended_track:minimum_depth:seamark:recommended_track:minimum_depth";
        let mut h = popup_harness(vec2(360., 640.), json!({"name": "A", long: "a value of several words that wraps"}));
        let panel = popup_panel(&h, "A", 2);
        assert!(panel.right() <= 360.0, "the popup ends at {}", panel.right());
        let gap = panel.right() - h.get_by_label("×").rect().right();
        assert!((gap - 13.0).abs() <= 1.5, "the close button ends {gap}px from the panel's right edge");
        let (name, value) = (h.get_by_label(long).rect(), h.get_by_label("a value of several words that wraps").rect());
        assert!(name.right() < value.left(), "the name {name} runs into the value {value}");
        assert!(value.width() >= 50.0, "the value has {}px", value.width());
        assert!(value.right() <= panel.right() - 13.0, "the value runs out of the popup");
        h.get_by_label("×").click();
        h.run_steps(2);
        assert!(h.state().map.popup.is_none());
    }

    /// The names hold the popup wider than the remembered width: the grip widens it from the width
    /// shown, and a drag that can't narrow it leaves the remembered width alone.
    #[test]
    fn the_popup_grip_starts_from_the_width_shown() {
        let long = "seamark:recommended_track:minimum_depth:of_the_track";
        let limit = |h: &egui_kittest::Harness<'_, RustGisApp>| remembered_limit(h).map(|l| l.x);
        for (dx, wider) in [(40.0, 40.0), (-40.0, 0.0)] {
            let mut h = popup_harness(vec2(1000., 700.), json!({"name": "A", long: "1"}));
            let before = popup_panel(&h, "A", 2);
            assert!(before.width() > 320.0, "the name holds it wider than the default: {}", before.width());
            let at = grip_drag_point(&h);
            h.drag_at(at);
            h.run_steps(1);
            for step in 1..=4 {
                h.hover_at(at + vec2(dx * step as f32 / 4.0, 0.0));
                h.run_steps(1);
            }
            h.drop_at(at + vec2(dx, 0.0));
            h.run_steps(2);
            let after = popup_panel(&h, "A", 2);
            assert!((after.width() - before.width() - wider).abs() <= 1.0, "{dx}: {} to {}", before.width(), after.width());
            if wider == 0.0 {
                assert_eq!(limit(&h), Some(POPUP_LIMIT_DEFAULT.x), "the remembered width stays");
            }
        }
    }

    /// Dragging only the width of a short popup must leave the remembered height cap alone.
    #[test]
    fn resizing_a_short_popup_width_keeps_the_height_limit() {
        let limit = |h: &egui_kittest::Harness<'_, RustGisApp>| remembered_limit(h).expect("the grip remembers the limit");
        let mut h = popup_harness(vec2(1000., 700.), json!({"name": "Short", "gb": "450000"}));
        let before = popup_panel(&h, "Short", 2);
        assert!(before.height() < 250.0, "the short popup should be {}, not capped", before.height());
        let at = grip_drag_point(&h);
        h.drag_at(at);
        h.run_steps(1);
        // A little upward drift (4px over the drag) must not count as a vertical drag.
        for step in 1..=4 {
            h.hover_at(at + vec2(40.0 * step as f32 / 4.0, -(step as f32)));
            h.run_steps(1);
        }
        h.drop_at(at + vec2(40.0, -4.0));
        h.run_steps(2);
        assert_eq!(limit(&h).y, POPUP_LIMIT_DEFAULT.y, "width drag must not remember the short popup's height");
        assert!((limit(&h).x - 350.0).abs() <= 1.0, "the width still changed: {:?}", limit(&h));
    }

    /// A popup whose rows fit under the cap can still be shortened by dragging the grip upward.
    #[test]
    fn the_popup_grip_shortens_a_fitting_popup() {
        let rows = 10;
        let mut h = popup_harness(vec2(1000., 700.), feature_of("Medium", 9));
        let before = popup_panel(&h, "Medium", rows);
        assert!(before.height() > 200.0 && before.height() < 340.0, "the popup should fit under the cap: {}", before.height());
        let at = grip_drag_point(&h);
        h.drag_at(at);
        h.run_steps(1);
        for step in 1..=4 {
            h.hover_at(at + vec2(0.0, -40.0 * step as f32 / 4.0));
            h.run_steps(1);
        }
        h.drop_at(at + vec2(0.0, -40.0));
        h.run_steps(2);
        let after = popup_panel(&h, "Medium", rows);
        assert!(
            (before.height() - after.height() - 40.0).abs() <= 1.5,
            "dragging up 40px should shorten the popup by 40px: {} -> {}",
            before.height(),
            after.height()
        );
    }

    /// A drag that starts sideways then goes up still follows the pointer's full upward travel.
    #[test]
    fn the_popup_grip_after_a_sideways_start_tracks_the_pointer() {
        let rows = 10;
        let mut h = popup_harness(vec2(1000., 700.), feature_of("Medium", 9));
        let full = popup_panel(&h, "Medium", rows);
        let at = grip_drag_point(&h);
        h.drag_at(at);
        h.run_steps(1);
        for step in 1..=4 {
            h.hover_at(at + vec2(10.0 * step as f32, 0.0));
            h.run_steps(2);
        }
        let mut last = popup_panel(&h, "Medium", rows).height();
        assert!((last - full.height()).abs() <= 1.5, "the sideways part keeps the height: {last}");
        for step in 1..=6 {
            h.hover_at(at + vec2(40.0, -10.0 * step as f32));
            h.run_steps(2);
            let now = popup_panel(&h, "Medium", rows).height();
            assert!(last - now <= 11.5, "step {step}: height jumped from {last} to {now}");
            last = now;
        }
        assert!((full.height() - last - 60.0).abs() <= 1.5, "the full 60px upward travel shrinks it: {} -> {last}", full.height());
        h.drop_at(at + vec2(40.0, -60.0));
        h.run_steps(2);
    }

    /// Rows that overflow the height cap can still be resized vertically with the grip.
    #[test]
    fn the_popup_grip_sets_the_height_limit_when_rows_overflow() {
        let rows = 31;
        let mut h = popup_harness(vec2(1000., 700.), feature_of("Tall", 30));
        let before = popup_panel(&h, "Tall", rows);
        assert!(before.height() > 340.0, "the tall popup should reach the cap: {}", before.height());
        let at = grip_drag_point(&h);
        h.drag_at(at);
        h.run_steps(1);
        for step in 1..=4 {
            h.hover_at(at + vec2(0.0, -40.0 * step as f32 / 4.0));
            h.run_steps(1);
        }
        h.drop_at(at + vec2(0.0, -40.0));
        h.run_steps(2);
        let y = remembered_limit(&h).expect("the grip remembers the limit").y;
        let want = POPUP_LIMIT_DEFAULT.y - 40.0;
        assert!((y - want).abs() <= 1.5, "dragging up 40px lowers the remembered height to {want}, not {y}");
        // A 1px move back down must follow from the shrunk cap, not snap to the original limit.
        let at = grip_drag_point(&h);
        h.drag_at(at);
        h.run_steps(1);
        h.hover_at(at + vec2(0.0, 1.0));
        h.run_steps(2);
        let down = remembered_limit(&h).expect("the grip remembers the limit").y;
        assert!((down - (want + 1.0)).abs() <= 1.5, "1px down from the shrunk cap moves it to {down}, not {}", want + 1.0);
        h.drop_at(at + vec2(0.0, 1.0));
        h.run_steps(2);
    }

    /// With rows overflowing, the cap is the drawn height, so a mostly sideways drag with upward
    /// drift still follows the pointer vertically.
    #[test]
    fn the_popup_grip_on_overflowing_rows_follows_vertical_drift() {
        let mut h = popup_harness(vec2(1000., 700.), feature_of("Tall", 30));
        let at = grip_drag_point(&h);
        h.drag_at(at);
        h.run_steps(1);
        for step in 1..=4 {
            h.hover_at(at + vec2(10.0 * step as f32, -2.5 * step as f32));
            h.run_steps(1);
        }
        h.drop_at(at + vec2(40.0, -10.0));
        h.run_steps(2);
        let limit = remembered_limit(&h).expect("the grip remembers the limit");
        assert!((limit.y - (POPUP_LIMIT_DEFAULT.y - 10.0)).abs() <= 1.5, "drift up 10px lowers the cap to {}, not 350", limit.y);
        assert!((limit.x - 350.0).abs() <= 1.0, "the width still changed: {limit:?}");
    }

    /// Dragging a shrunk fitting popup back down hands over to the fitting path without a jump.
    #[test]
    fn the_popup_grip_drags_a_shrunk_fitting_popup_back_down() {
        let rows = 10;
        let mut h = popup_harness(vec2(1000., 700.), feature_of("Medium", 9));
        let full = popup_panel(&h, "Medium", rows);
        let at = grip_drag_point(&h);
        h.drag_at(at);
        h.run_steps(1);
        for step in 1..=4 {
            h.hover_at(at + vec2(0.0, -40.0 * step as f32 / 4.0));
            h.run_steps(2);
        }
        let shrunk = popup_panel(&h, "Medium", rows);
        assert!((full.height() - shrunk.height() - 40.0).abs() <= 1.5, "{} -> {}", full.height(), shrunk.height());
        let cap = remembered_limit(&h).expect("the grip remembers the limit").y;
        assert!(cap < shrunk.height() && shrunk.height() - cap <= 10.0, "the cap {cap} follows the drawn height {}", shrunk.height());
        for step in 1..=4 {
            h.hover_at(at + vec2(0.0, -40.0 + 40.0 * step as f32 / 4.0));
            h.run_steps(2);
            let now = popup_panel(&h, "Medium", rows);
            let want = full.height() - (40.0 - 40.0 * step as f32 / 4.0);
            assert!((now.height() - want).abs() <= 1.5, "step {step}: height {} should be {want}", now.height());
        }
        // Dragging past the content height keeps the popup at its content height.
        h.hover_at(at + vec2(0.0, 10.0));
        h.run_steps(2);
        let lower = popup_panel(&h, "Medium", rows);
        assert!((lower.height() - full.height()).abs() <= 1.5, "dragging below content keeps {}px, not {}", full.height(), lower.height());
        h.drop_at(at + vec2(0.0, 10.0));
        h.run_steps(2);
        let after = popup_panel(&h, "Medium", rows);
        assert!((after.height() - full.height()).abs() <= 1.5, "after the drop: {}px, not {}", after.height(), full.height());
    }

    /// A drag that grows past the content height and comes back up still follows the pointer.
    #[test]
    fn the_popup_grip_reversing_from_below_content_follows_the_pointer() {
        let rows = 10;
        let mut h = popup_harness(vec2(1000., 700.), feature_of("Medium", 9));
        h.ctx.data_mut(|d| d.insert_temp(egui::Id::unique("identify_popup_limit"), vec2(POPUP_LIMIT_DEFAULT.x, 200.0)));
        h.run_steps(2);
        let before = popup_panel(&h, "Medium", rows);
        assert!(before.height() < 250.0, "the seeded cap shows a shorter popup: {}", before.height());
        let at = grip_drag_point(&h);
        h.drag_at(at);
        h.run_steps(1);
        for step in 1..=5 {
            h.hover_at(at + vec2(0.0, 30.0 * step as f32));
            h.run_steps(2);
        }
        let tall = popup_panel(&h, "Medium", rows);
        assert!(tall.height() > 300.0, "dragging down grows to the content height: {}", tall.height());
        h.hover_at(at + vec2(0.0, 50.0));
        h.run_steps(2);
        let back = popup_panel(&h, "Medium", rows);
        let want = before.height() + 50.0;
        assert!((back.height() - want).abs() <= 1.5, "at +50px the popup is {want}px, not {}", back.height());
        h.hover_at(at + vec2(0.0, -2.0));
        h.run_steps(2);
        let up = popup_panel(&h, "Medium", rows);
        let want = before.height() - 2.0;
        assert!((up.height() - want).abs() <= 1.5, "2px above the press the popup is {want}px, not {}", up.height());
        h.drop_at(at + vec2(0.0, -2.0));
        h.run_steps(2);
    }

    /// Upward drift on mostly sideways frames is width travel: it neither shrinks the popup nor
    /// carries into the vertical phase that follows; only that phase's upward travel shrinks it.
    #[test]
    fn the_popup_grip_ignores_upward_drift_on_sideways_frames() {
        let rows = 10;
        let mut h = popup_harness(vec2(1000., 700.), feature_of("Medium", 9));
        let full = popup_panel(&h, "Medium", rows);
        let at = grip_drag_point(&h);
        h.drag_at(at);
        h.run_steps(1);
        // Diagonal, mostly sideways: the 3px of upward drift per frame is width travel.
        for step in 1..=4 {
            h.hover_at(at + vec2(10.0 * step as f32, -3.0 * step as f32));
            h.run_steps(2);
            let now = popup_panel(&h, "Medium", rows).height();
            assert!((now - full.height()).abs() <= 1.5, "drift on sideways frames keeps the height: step {step} is {now}");
        }
        // The vertical phase: pure upward frames, ending 26px above the drift's end.
        for top in [-14.0, -26.0, -38.0] {
            h.hover_at(at + vec2(40.0, top));
            h.run_steps(2);
        }
        let shrunk = popup_panel(&h, "Medium", rows).height();
        assert!((full.height() - shrunk - 26.0).abs() <= 1.5, "the vertical phase shrinks 26px: {} -> {shrunk}", full.height());
        h.drop_at(at + vec2(40.0, -38.0));
        h.run_steps(2);
    }

    /// At the minimum cap a picture row must not squeeze the attribute rows below their 40px floor.
    #[test]
    fn a_min_cap_popup_with_a_picture_keeps_room_for_the_rows() {
        let mut h = popup_harness(vec2(1000., 700.), json!({"name": "Photo", "photo": "https://example.com/a.jpg"}));
        h.ctx.data_mut(|d| d.insert_temp(egui::Id::unique("identify_popup_limit"), vec2(POPUP_LIMIT_DEFAULT.x, POPUP_LIMIT_MIN.y)));
        h.run_steps(2);
        let panel = popup_panel(&h, "Photo", 2);
        // Header + picture row + the 40px rows floor + borders and gaps: about 150px. Before the
        // Area was bounded by the view, the rows sank to about 29px and the popup stayed under 140.
        assert!(panel.height() >= 140.0, "the rows keep their floor: the popup is only {}", panel.height());
    }

    /// Narrowing a fitting popup can wrap its values past the cap. Going up or down in the same
    /// drag then follows the pointer from the height shown.
    #[test]
    fn the_popup_grip_follows_a_popup_that_overflowed_while_narrowing() {
        let mut attrs = serde_json::Map::new();
        attrs.insert("name".into(), json!("Wrapped"));
        // Long enough that the narrow rows reach well past the 40px the drag adds. With shorter text the
        // macOS job ended 3px short of it; the likely cause, lower lines in its font, isn't measured.
        let long = "a value that fits on one line of a wide popup and takes several in a narrow one, enough for the popup to grow by all of the drag";
        for i in 0..6 {
            attrs.insert(format!("field_{i}"), json!(long));
        }
        for by in [-10.0, 10.0] {
            let mut h = popup_harness(vec2(1200., 700.), Value::Object(attrs.clone()));
            let height = |h: &egui_kittest::Harness<'_, RustGisApp>| popup_panel(h, "Wrapped", 7).height();
            let seed = |h: &mut egui_kittest::Harness<'_, RustGisApp>, y: f32| {
                h.ctx.data_mut(|d| d.insert_temp(egui::Id::unique("identify_popup_limit"), vec2(900.0, y)));
                h.run_steps(4);
            };
            // The cap is just above what the wide popup needs, whatever the fonts.
            seed(&mut h, 600.0);
            let wide = height(&h);
            seed(&mut h, wide + 5.0);
            assert!((height(&h) - wide).abs() <= 1.0, "it fits while wide: {wide}");
            let at = grip_drag_point(&h);
            h.drag_at(at);
            h.run_steps(1);
            for step in 1..=6 {
                h.hover_at(at - vec2(100.0 * step as f32, 0.0));
                h.run_steps(2);
            }
            let narrow = height(&h);
            assert!(narrow > wide + 5.0, "narrowed, its rows reach the cap: {wide} to {narrow}");
            for step in 1..=4 {
                h.hover_at(at + vec2(-600.0, by * step as f32));
                h.run_steps(2);
                let want = narrow + by * step as f32;
                assert!((height(&h) - want).abs() <= 1.5, "step {step} of {by}: {}px tall, not {want}", height(&h));
            }
            h.drop_at(at + vec2(-600.0, by * 4.0));
            h.run_steps(2);
        }
    }

    /// Widening a popup until its values fit on one line takes away the height they wrapped to.
    #[test]
    fn widening_a_popup_shortens_the_rows_that_no_longer_wrap() {
        let long = "a value that fits on one line of a wide popup and takes several in a narrow one";
        let height_at = |h: &mut egui_kittest::Harness<'_, RustGisApp>, w: f32| {
            h.ctx.data_mut(|d| d.insert_temp(egui::Id::unique("identify_popup_limit"), vec2(w, 600.0)));
            h.run_steps(4);
            popup_panel(h, "Short", 3).height()
        };
        let mut h = popup_harness(vec2(1200., 700.), json!({"name": "Short", "a": long, "b": long}));
        let mut one_line = popup_harness(vec2(1200., 700.), json!({"name": "Short", "a": "x", "b": "x"}));
        let want = height_at(&mut one_line, 900.0);
        let narrow = height_at(&mut h, 300.0);
        assert!(narrow > want + 10.0, "narrow, the values wrap: {narrow}, one line each {want}");
        let wide = height_at(&mut h, 900.0);
        assert!((wide - want).abs() <= 1.0, "wide, each takes one line: {wide}px tall, not {want}");
    }

    /// A picture gives way before the rows do, so a popup with one shrinks and grows with the grip
    /// without jumping to its full height, in one drag or in two, with a row under it or none.
    #[test]
    fn the_popup_grip_resizes_a_popup_with_a_picture() {
        use base64::Engine;
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(200, 200, image::Rgba([90, 140, 200, 255])).write_to(&mut png, image::ImageFormat::Png).unwrap();
        let photo = format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png.into_inner()));
        for (attrs, title, rows) in [(json!({"name": "Photo", "photo": photo}), "Photo", 1), (json!({"photo": photo}), "Feature", 0)] {
            let mut h = popup_harness(vec2(1000., 700.), attrs);
            let height = |h: &egui_kittest::Harness<'_, RustGisApp>| popup_panel(h, title, rows).height();
            let full = height(&h);
            let at = grip_drag_point(&h);
            h.drag_at(at);
            h.run_steps(1);
            let mut last = full;
            for up in [10.0, 40.0, 70.0, 100.0] {
                h.hover_at(at - vec2(0.0, up));
                // Every frame, so that a flicker shows.
                for _ in 0..4 {
                    h.run_steps(1);
                    let now = height(&h);
                    assert!(now <= last + 1.5, "{title}: {up}px up, it grew from {last} to {now}");
                    last = now;
                }
            }
            assert!(full - last >= 90.0, "{title}: 100px up shortens it: {full} to {last}");
            for up in [70.0, 40.0] {
                h.hover_at(at - vec2(0.0, up));
                for _ in 0..4 {
                    h.run_steps(1);
                    let now = height(&h);
                    assert!(now >= last - 1.5 && now <= last + 31.5, "{title}: back to {up}px up, it went from {last} to {now}");
                }
                last = height(&h);
            }
            h.drop_at(at - vec2(0.0, 40.0));
            h.run_steps(2);
            let short = height(&h);
            assert!(full - short >= 25.0, "{title}: it stays shortened: {full} to {short}");
            // A second drag, downward only, brings the picture back.
            let at = grip_drag_point(&h);
            h.drag_at(at);
            h.run_steps(1);
            for step in 1..=5 {
                h.hover_at(at + vec2(0.0, 20.0 * step as f32));
                h.run_steps(2);
            }
            h.drop_at(at + vec2(0.0, 100.0));
            h.run_steps(2);
            assert!((height(&h) - full).abs() <= 1.5, "{title}: 100px down restores it: {} not {full}", height(&h));
        }
    }

    /// On a map smaller than the remembered size, a drag along one side leaves the other side's
    /// remembered size alone.
    #[test]
    fn resizing_a_popup_on_a_small_map_keeps_the_other_side() {
        for (size, n, by) in [(vec2(500., 300.), 1, vec2(-40.0, 0.0)), (vec2(300., 700.), 30, vec2(0.0, -40.0))] {
            let mut h = popup_harness(size, feature_of("Small", n));
            let at = grip_drag_point(&h);
            h.drag_at(at);
            h.run_steps(1);
            for step in 1..=4 {
                h.hover_at(at + by * (step as f32 / 4.0));
                h.run_steps(1);
            }
            h.drop_at(at + by);
            h.run_steps(2);
            assert_eq!(remembered_limit(&h), Some(POPUP_LIMIT_DEFAULT + by), "on a {size:?} map");
        }
    }

    /// In the whole map view, the grip resizes a pinned popup in place without panning the map,
    /// and unpinning it keeps the size.
    #[test]
    fn a_pinned_popup_resizes_in_place_and_keeps_its_size_unpinned() {
        use egui_kittest::kittest::Queryable;
        let mut h = selection_harness();
        h.state_mut().run("tool.set", json!({"tool": "explore"})).unwrap();
        h.run_steps(4);
        selection_click(&mut h, [0.5, 0.5]);
        h.run_steps(3);
        h.get_by_label("Pin Popup").click();
        h.run_steps(2);
        let place = h.state().map.popup.as_ref().unwrap().pin_pos.expect("pinned in place");
        let camera = h.state().session.map().camera.center;
        let before = h.get_by_label("Resize Popup").rect().max;
        let at = grip_drag_point(&h);
        // From the pin button to the grip first, as a mouse goes, so that isn't part of the drag.
        h.hover_at(at);
        h.run_steps(1);
        h.drag_at(at);
        h.run_steps(1);
        for step in 1..=4 {
            h.hover_at(at + vec2(10.0 * step as f32, 0.0));
            h.run_steps(1);
        }
        h.drop_at(at + vec2(40.0, 0.0));
        h.run_steps(3);
        let limit = remembered_limit(&h).expect("the grip remembers the limit");
        let after = h.get_by_label("Resize Popup").rect().max;
        assert!((after - before - vec2(40.0, 0.0)).length() <= 1.5, "the corner follows the pointer: {before:?} to {after:?}");
        assert_eq!(h.state().session.map().camera.center, camera, "the map doesn't pan");
        assert_eq!(h.state().map.popup.as_ref().expect("it stays open").pin_pos, Some(place), "it stays where it was pinned");
        h.get_by_label("Unpin Popup").click();
        h.run_steps(3);
        assert!(h.state().map.popup.is_some() && !h.state().map.popup_pinned);
        assert_eq!(remembered_limit(&h), Some(limit), "unpinning keeps the size");
    }

    #[test]
    fn generic_browser_identify_starts_pixel_read_unless_deferred() {
        let mut app = pixel_app();
        let params = json!({"lon":10.5,"lat":45.5,"mode":"visible"});
        assert!(app.browser_identify("select.point", &params).is_none());
        for defer in [json!(true), json!("true"), json!(1)] {
            let mut deferred = params.clone();
            deferred["defer"] = defer;
            assert!(app.browser_identify("identify", &deferred).is_none());
        }
        assert!(app.map.popup.is_none());
        for defer in [Value::Null, json!(false), json!("false"), json!(0)] {
            let mut params = params.clone();
            if !defer.is_null() {
                params["defer"] = defer;
            }
            let answer = app.browser_identify("identify", &params).unwrap().unwrap();
            assert_eq!(answer["pixelState"], "pending");
            assert!(answer.get("attributes").is_none(), "the overview must not answer the point read");
            let popup = app.map.popup.as_ref().unwrap();
            assert_eq!(popup.info, answer);
            assert!(popup.pixel_read.is_some(), "the popup owns asynchronous completion");
        }
    }

    #[test]
    fn generic_identify_preparation_errors_are_reported_once() {
        let mut app = pixel_app();
        // The last click's popup closes: it isn't this click's answer.
        app.map.popup = Some(Popup::new(json!({"layer": "x"}), Coord::new(10.5, 45.5), app.session.project.active_map, app.session.opened));
        let mark = app.session.notice_mark();
        let error = app.identify_in_popup(&json!({})).unwrap_err();
        assert!(app.map.popup.is_none());
        assert_eq!(app.session.notices_since(mark).iter().filter(|n| n.error).count(), 1);
        app.command_failed("ui.identify", &error, mark);
        assert_eq!(app.session.notices_since(mark).iter().filter(|n| n.error).count(), 1);
    }

    #[test]
    fn generic_browser_identify_accepts_numeric_coordinate_strings() {
        let mut app = pixel_app();
        let answer = app.browser_identify("identify", &json!({"lon":" 10.5 ","lat":"45.5"})).unwrap().unwrap();
        assert_eq!(answer["pixelState"], "pending");
        let popup = app.map.popup.as_ref().expect("numeric coordinate strings still start the read");
        assert_eq!(popup.at, Coord::new(10.5, 45.5));
        assert!(popup.pixel_read.is_some());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn full_resolution_pixel_completion_keeps_later_wms_answers() {
        let mut app = pixel_app();
        app.session
            .run("map.addTiles", &json!({"url":"https://pixel-completion.example/{z}/{x}/{y}.png","name":"remote","overlay":true}))
            .unwrap();
        let params = json!({"lon":10.5,"lat":45.5});
        let pending = app.session.run("identify", &json!({"lon":10.5,"lat":45.5,"defer":true})).unwrap();
        assert_eq!(pending["pixelState"], "pending");
        assert!(pending.get("attributes").is_none());
        let ahead = rustgis_engine::cmd::reads::read_ahead(&mut app.session, "identify", &params).unwrap();
        let answer = ahead.run(&rustgis_engine::analysis::control::Control::new());
        let remote = json!({"tileLayer":"remote","attributes":{"name":"Later answer"}});
        let mut info = pending.clone();
        info["results"] = json!([pending, remote]);
        let mut popup = Popup::new(info, Coord::new(10.5, 45.5), app.session.project.active_map, app.session.opened);
        let slot = crate::Slot::default();
        *slot.lock().unwrap() = Some(answer);
        popup.pixel_read = Some(slot);
        app.map.popup = Some(popup);
        assert!(app.map.drawing(), "a ready pixel answer still needs to land before a screenshot");
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1000., 700.)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                let rect = ui.max_rect();
                app.logic(ui.ctx());
                super::popup(app, ui, rect);
            },
            app,
        );
        h.run_steps(2);
        assert!(!h.state().map.drawing(), "the popup frame lands its pixel answer before settling");
        let info = &h.state().map.popup.as_ref().unwrap().info;
        assert_eq!(info["pixelState"], "failed");
        assert_eq!(info["results"][0]["pixelState"], "failed");
        assert_eq!(info["results"][1], remote);
        assert_eq!(info["results"].as_array().unwrap().len(), 2);
        assert!(info.get("attributes").is_none());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn successful_pixel_completion_keeps_wms_answers_in_both_orders() {
        for pixel_first in [true, false] {
            let mut app = pixel_app();
            let _file = successful_pixel_source(&mut app);
            app.session
                .run("map.addTiles", &json!({"url":"https://pixel-completion.example/{z}/{x}/{y}.png","name":"remote","overlay":true}))
                .unwrap();
            let params = json!({"lon":10.5,"lat":45.5});
            let pending = app.session.run("identify", &json!({"lon":10.5,"lat":45.5,"defer":true})).unwrap();
            let ahead = rustgis_engine::cmd::reads::read_ahead(&mut app.session, "identify", &params).unwrap();
            let answer = ahead.run(&rustgis_engine::analysis::control::Control::new());
            let remote = json!({"tileLayer":"remote","attributes":{"name":"Later answer"}});
            let mut info = pending.clone();
            info["results"] = if pixel_first { json!([pending, remote]) } else { json!([remote, pending]) };
            let mut popup = Popup::new(info, Coord::new(10.5, 45.5), app.session.project.active_map, app.session.opened);
            let slot = crate::Slot::default();
            *slot.lock().unwrap() = Some(answer);
            popup.pixel_read = Some(slot);
            app.map.popup = Some(popup);
            let mut h = egui_kittest::Harness::builder().with_size(vec2(1000., 700.)).build_ui_state(
                |ui, app: &mut RustGisApp| {
                    app.logic(ui.ctx());
                },
                app,
            );
            h.run_steps(2);
            let info = &h.state().map.popup.as_ref().unwrap().info;
            let results = info["results"].as_array().unwrap();
            assert_eq!(results.len(), 2);
            let pixel = &results[usize::from(!pixel_first)];
            assert_eq!(pixel["pixelState"], "value");
            assert_eq!(pixel["attributes"]["Band 1"], "19.25");
            assert!(results.iter().all(|r| r["pixelState"] != "pending"));
            assert_eq!(results[usize::from(pixel_first)], remote);
        }
    }

    #[test]
    fn pixel_completion_lands_with_overlays_hidden_or_backstage_open() {
        for backstage in [false, true] {
            let mut app = pixel_app();
            app.ui.backstage = backstage;
            let mut popup =
                Popup::new(json!({"pixelState":"pending"}), Coord::new(10.5, 45.5), app.session.project.active_map, app.session.opened);
            let slot = crate::Slot::default();
            popup.pixel_read = Some(slot.clone());
            app.map.popup = Some(popup);
            let mut h = egui_kittest::Harness::builder().with_size(vec2(1000., 700.)).build_ui_state(
                move |ui, app: &mut RustGisApp| {
                    app.logic(ui.ctx());
                    app.map.hide_overlays = !backstage;
                    app.ui(ui);
                },
                app,
            );
            h.run_steps(2);
            assert!(h.state().map.drawing(), "an unfinished read keeps the frame unsettled");
            *slot.lock().unwrap() = Some(Err("pixel read completed".into()));
            h.run_steps(2);
            assert!(!h.state().map.drawing(), "hidden popups must still consume completed reads");
            let popup = h.state().map.popup.as_ref().unwrap();
            assert!(popup.pixel_read.is_none());
            assert_eq!(popup.info["pixelState"], "failed");
            assert_eq!(popup.info["pixelError"], "pixel read completed");
        }
    }

    /// A read the popup's Cancel stopped says it was cancelled, not that it failed.
    #[test]
    fn a_cancelled_pixel_read_says_cancelled() {
        let mut app = pixel_app();
        let mut popup =
            Popup::new(json!({"pixelState":"pending"}), Coord::new(10.5, 45.5), app.session.project.active_map, app.session.opened);
        let slot = crate::Slot::default();
        popup.pixel_read = Some(slot.clone());
        popup.pixel_control.cancel();
        app.map.popup = Some(popup);
        *slot.lock().unwrap() = Some(Err("cancelled".into()));
        follow_pixels(&mut app, &egui::Context::default());
        let popup = app.map.popup.as_ref().unwrap();
        assert!(popup.pixel_read.is_none());
        assert_eq!(popup.info["pixelState"], "cancelled");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn identify_stale_project_closes_pending_pixel_popup() {
        let mut app = pixel_app();
        let id = app.session.map().layers[0].id;
        let mut popup = Popup::new(
            json!({"pixelState":"pending","layerId":id}),
            Coord::new(0., 0.),
            app.session.project.active_map,
            app.session.opened,
        );
        let slot = crate::Slot::default();
        *slot.lock().unwrap() = Some(Err("late read".into()));
        popup.pixel_read = Some(slot);
        app.map.popup = Some(popup);
        app.session.opened += 1;
        follow_pixels(&mut app, &egui::Context::default());
        assert!(app.map.popup.is_none());
    }

    /// The graphics card running out of memory doesn't close the app (#1777): it's noted, and
    /// the map then leaves the GPU for the CPU with a notice, its GPU resources let go. Once:
    /// turned on again, running out again falls back again. With the map already on the CPU,
    /// running out is said once a session, as another error is, worded for the window.
    #[test]
    fn running_out_of_gpu_memory_draws_the_map_on_the_cpu() {
        use egui_wgpu::wgpu::Error;
        use std::sync::atomic::Ordering;
        let source = || -> egui_wgpu::wgpu::ErrorSource { "no room".into() };
        let invalid = || Error::Validation { source: source(), description: "texture is invalid".into() };
        let errors = GpuErrors::default();
        assert!(errors.note(&invalid()));
        assert!(errors.other.load(Ordering::SeqCst) && !errors.out_of_memory.load(Ordering::SeqCst));
        assert!(errors.note(&Error::OutOfMemory { source: source() }));
        assert!(errors.out_of_memory.load(Ordering::SeqCst));
        // A flood is logged only so far: noting goes on.
        let logged = (0..100).filter(|_| errors.note(&invalid())).count();
        assert_eq!(logged, MAX_GPU_ERRORS_LOGGED as usize - 2, "the first two above were logged");
        assert_eq!(errors.logged.load(Ordering::SeqCst), 102);
        let mut app = RustGisApp::with_sample();
        app.map.gpu_enabled = true;
        let before = app.session.notices.len();
        leave_gpu_if_out_of_memory(&mut app);
        assert!(app.map.gpu_enabled, "nothing noted yet");
        let ran_out = |app: &RustGisApp| app.map.gpu_errors.note(&Error::OutOfMemory { source: source() });
        ran_out(&app);
        leave_gpu_if_out_of_memory(&mut app);
        assert!(!app.map.gpu_enabled && app.map.gpu_renderer.is_none() && app.map.gpu_frame.is_none() && app.map.split_gpu.is_none());
        assert_eq!(app.session.notices.len(), before + 1);
        assert!(format!("{:?}", app.session.notices.last().unwrap()).contains("ran out of memory"));
        // Said once; on the CPU already, running out (egui's own textures) is said as another
        // error is, once a session, for the window.
        leave_gpu_if_out_of_memory(&mut app);
        assert_eq!(app.session.notices.len(), before + 1);
        ran_out(&app);
        leave_gpu_if_out_of_memory(&mut app);
        assert!(app.map.gpu_error_said && !app.map.gpu_enabled);
        assert_eq!(app.session.notices.len(), before + 2);
        assert!(format!("{:?}", app.session.notices.last().unwrap()).contains("window may be drawn wrongly"));
        assert!(!app.map.gpu_errors.out_of_memory.load(Ordering::SeqCst));
        // (A new session, for what follows.)
        app.map.gpu_error_said = false;
        let before = before + 1;
        // Turned on again, running out again falls back again.
        app.run("ui.map.gpu", serde_json::json!({"on": true, "remember": false})).unwrap();
        assert!(app.map.gpu_enabled);
        ran_out(&app);
        leave_gpu_if_out_of_memory(&mut app);
        assert!(!app.map.gpu_enabled);
        assert_eq!(app.session.notices.len(), before + 2);
        // Running out with errors that follow from it, in one frame: only running out is said,
        // and the notice for another error is kept.
        app.run("ui.map.gpu", serde_json::json!({"on": true, "remember": false})).unwrap();
        ran_out(&app);
        app.map.gpu_errors.note(&invalid());
        leave_gpu_if_out_of_memory(&mut app);
        assert!(!app.map.gpu_enabled && !app.map.gpu_error_said);
        assert_eq!(app.session.notices.len(), before + 3);
        assert!(format!("{:?}", app.session.notices.last().unwrap()).contains("ran out of memory"));
        // Another error is said once a session, the map left as it is.
        app.map.gpu_enabled = true;
        for _ in 0..2 {
            app.map.gpu_errors.note(&invalid());
            leave_gpu_if_out_of_memory(&mut app);
        }
        assert!(app.map.gpu_enabled);
        assert_eq!(app.session.notices.len(), before + 4);
        assert!(format!("{:?}", app.session.notices.last().unwrap()).contains("Clicking GPU"));
        // With the map on the CPU, the notice doesn't point at the GPU switch, and is said once
        // for an error and running out together.
        let mut cpu = RustGisApp::with_sample();
        assert!(!cpu.map.gpu_enabled);
        let before = cpu.session.notices.len();
        ran_out(&cpu);
        cpu.map.gpu_errors.note(&invalid());
        leave_gpu_if_out_of_memory(&mut cpu);
        assert_eq!(cpu.session.notices.len(), before + 1);
        let said = format!("{:?}", cpu.session.notices.last().unwrap());
        assert!(said.contains("window may be drawn wrongly") && !said.contains("Clicking GPU"), "{said}");
    }

    /// The card running out of memory while the File menu's backstage is open: the map leaves it
    /// in that frame, its GPU resources let go, not once the map is shown again.
    #[test]
    fn running_out_of_gpu_memory_with_the_backstage_open_leaves_the_card_then() {
        let mut app = RustGisApp::with_sample();
        app.fonts_frames = 2;
        app.map.gpu_enabled = true;
        app.ui.backstage = true;
        app.map.gpu_errors.note(&egui_wgpu::wgpu::Error::OutOfMemory { source: "no room".into() });
        let ctx = egui::Context::default();
        let mut frame = ctx.run_ui(egui::RawInput::default(), |ui| app.ui(ui));
        frame.textures_delta.clear();
        assert!(app.ui.backstage && !app.map.gpu_enabled);
        assert!(format!("{:?}", app.session.notices.last()).contains("ran out of memory"));
    }

    /// A click on the status bar's GPU switch in the frame the card runs out of memory: the map
    /// leaves the GPU and stays off it, rather than the click turning it back on after the switch
    /// to the CPU.
    #[test]
    fn the_gpu_switch_clicked_as_the_card_runs_out_of_memory_leaves_the_gpu() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.map.gpu_enabled = true;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1280.0, 800.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
        h.run_steps(2);
        // Through AccessKit: one event, so the click is handled in the one frame that finds the
        // card out of memory (a pointer click takes a frame for each of its three events).
        h.get_by_label("GPU").click_accesskit();
        h.state().map.gpu_errors.note(&egui_wgpu::wgpu::Error::OutOfMemory { source: "no room".into() });
        h.step();
        assert!(!h.state().map.gpu_enabled && !h.state().map.places_tilt_on_gpu(), "off the GPU");
    }

    /// The tilted map's kept mesh is placed on the GPU with the map on the CPU too (the default),
    /// unless the user turned the GPU off, now or in the saved preference, or the card ran out of
    /// memory. Turned on again, it is placed there again.
    #[test]
    fn the_kept_mesh_is_placed_on_the_gpu_unless_the_gpu_was_turned_off() {
        let forced = std::env::var_os("RUSTGIS_GPU").is_some();
        let with = |saved: Option<&'static str>| {
            let load_pref: Box<dyn Fn(&str) -> Option<String>> =
                Box::new(move |key| saved.filter(|_| key == "ui.map.gpu").map(String::from));
            RustGisApp::with_sample().with_services(crate::Services { load_pref: Some(load_pref), ..crate::Services::default() })
        };
        let mut app = with(None);
        assert!(app.map.places_tilt_on_gpu(), "never saved: the GPU isn't turned off");
        assert!(with(Some("1")).map.places_tilt_on_gpu());
        assert_eq!(with(Some("0")).map.places_tilt_on_gpu(), forced, "saved off");
        // Turned off and on again, for this visit only too.
        app.run("ui.map.gpu", serde_json::json!({"on": false, "remember": false})).unwrap();
        assert!(!app.map.places_tilt_on_gpu());
        app.run("ui.map.gpu", serde_json::json!({"on": true, "remember": false})).unwrap();
        assert!(app.map.places_tilt_on_gpu());
        // Running out of memory, with the map on the CPU or on the GPU.
        for on_gpu in [false, true] {
            let mut app = with(None);
            app.map.gpu_enabled = on_gpu;
            app.map.gpu_errors.note(&egui_wgpu::wgpu::Error::OutOfMemory { source: "no room".into() });
            leave_gpu_if_out_of_memory(&mut app);
            assert!(!app.map.places_tilt_on_gpu() && !app.map.gpu_enabled, "on the GPU: {on_gpu}");
        }
    }

    /// An upload of the tilted map's kept mesh that runs out of memory on its worker (its own
    /// error scope catches it, leaving the map on the card): the map view lets go of the placer,
    /// so no mesh kept after it is sent, until GPU rendering is turned on again.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_upload_out_of_memory_leaves_placement_on_the_cpu_until_the_gpu_is_turned_on() {
        use crate::tilt_place::ToPlace;
        use std::sync::Arc;
        use std::sync::atomic::Ordering;
        let setup = egui_wgpu::WgpuSetup::CreateNew(egui_wgpu::WgpuSetupCreateNew::without_display_handle());
        let instance = pollster::block_on(setup.new_instance());
        let Ok(rs) = pollster::block_on(egui_wgpu::RenderState::create(
            &egui_wgpu::WgpuConfiguration { wgpu_setup: setup, ..Default::default() },
            &instance,
            None,
            egui_wgpu::RendererOptions::PREDICTABLE,
        )) else {
            return;
        };
        let mut mesh = egui::Mesh::default();
        for (x, y) in [(0.0, 0.0), (10.0, 0.0), (0.0, 10.0)] {
            mesh.colored_vertex(egui::pos2(x, y), egui::Color32::RED);
        }
        mesh.add_triangle(0, 1, 2);
        let (mesh, ground, up) = (Arc::new(mesh), Arc::new(vec![[0.0, 0.0], [10.0, 0.0], [0.0, 10.0]]), Arc::new(vec![0.0; 3]));
        let (ctx, rect, cam) = (egui::Context::default(), Rect::from_min_size(Pos2::ZERO, vec2(100.0, 100.0)), Camera::world());
        let ran_out = |phone: bool, gpu_enabled: bool| {
            let mut app = RustGisApp::with_sample();
            if phone {
                app.chrome = Some(|_, _| {});
            }
            app.map.gpu_enabled = gpu_enabled;
            app.map.render_state = Some(rs.clone());
            app.map.hand_tilt_placer();
            let placer = app.map.tilt_drape.placer().expect("placed on the GPU");
            placer.fail_uploads(true);
            assert!(placer.shape_once_sent(&ctx, || ToPlace { id: 1, mesh: &mesh, ground: &ground, up: &up, cam }, rect, &cam).is_none());
            leave_gpu_if_out_of_memory(&mut app);
            assert!(!app.map.places_tilt_on_gpu() && app.map.gpu_enabled == gpu_enabled, "placed on the CPU, the map as it was");
            app
        };
        // The phone has no GPU switch: until the app starts again.
        let phone = ran_out(true, false);
        assert_eq!(
            phone.session.notices.last().map(|n| n.text.as_str()),
            Some(
                "The graphics card ran out of memory for the tilted map's 3D layers, so they are now placed without it (CPU), which is slower, until the app is restarted."
            )
        );
        // Desktop with GPU map rendering on: the switch already reads on, so off and on again.
        let gpu_on = ran_out(false, true);
        assert_eq!(
            gpu_on.session.notices.last().map(|n| n.text.as_str()),
            Some(
                "The graphics card ran out of memory for the tilted map's 3D layers, so they are now placed without it (CPU), which is slower, until GPU rendering is turned off and on again."
            )
        );
        let mut app = ran_out(false, false);
        assert_eq!(
            app.session.notices.last().map(|n| n.text.as_str()),
            Some(
                "The graphics card ran out of memory for the tilted map's 3D layers, so they are now placed without it (CPU), which is slower, until GPU rendering is turned on again."
            )
        );
        // The next frame: no placer, so the next mesh kept is sent nowhere.
        app.map.hand_tilt_placer();
        assert!(app.map.tilt_drape.placer().is_none(), "nothing sent to the GPU");
        // GPU rendering turned on: placed on the GPU again.
        app.run("ui.map.gpu", serde_json::json!({"on": true, "remember": false})).unwrap();
        app.map.hand_tilt_placer();
        let placer = app.map.tilt_drape.placer().expect("placed on the GPU again");
        assert!(placer.shape_once_sent(&ctx, || ToPlace { id: 2, mesh: &mesh, ground: &ground, up: &up, cam }, rect, &cam).is_some());
        // A mesh that failed on the current placer, or a late OOM report from an upload started
        // before GPU rendering is turned on, cannot undo the enable or keep that mesh on the CPU.
        let old_flag = Arc::clone(&app.map.placing_ran_out);
        placer.fail_uploads(true);
        assert!(placer.shape_once_sent(&ctx, || ToPlace { id: 20, mesh: &mesh, ground: &ground, up: &up, cam }, rect, &cam).is_none());
        app.run("ui.map.gpu", serde_json::json!({"on": true, "remember": false})).unwrap();
        assert!(app.map.tilt_drape.placer().is_none(), "retained placer dropped on enable");
        old_flag.store(true, Ordering::SeqCst);
        leave_gpu_if_out_of_memory(&mut app);
        assert!(app.map.places_tilt_on_gpu(), "late OOM from earlier enable ignored");
        app.map.hand_tilt_placer();
        let placer = app.map.tilt_drape.placer().expect("fresh placer on enable");
        assert!(placer.shape_once_sent(&ctx, || ToPlace { id: 20, mesh: &mesh, ground: &ground, up: &up, cam }, rect, &cam).is_some());
        // The placer gone while its upload runs (another project opened, or a system short of
        // memory), and the upload then running out: still said, and nothing placed on the GPU.
        for gone in ["another project", "short of memory"] {
            let mut app = RustGisApp::with_sample();
            app.map.render_state = Some(rs.clone());
            app.map.hand_tilt_placer();
            let placer = app.map.tilt_drape.placer().expect("placed on the GPU");
            placer.hold_uploads(true);
            placer.fail_uploads(true);
            let kept = ToPlace { id: 3, mesh: &mesh, ground: &ground, up: &up, cam };
            assert!(placer.shape(&ctx, kept, rect, &cam).is_none(), "{gone}: nothing on the GPU yet");
            if gone == "another project" {
                app.map.project = Some(1);
                app.map.follow_project(2);
            } else {
                app.release_memory();
            }
            drop(placer);
            assert!(app.map.tilt_drape.placer().is_none(), "{gone}: the placer let go");
            let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while !app.map.placing_ran_out.load(Ordering::SeqCst) {
                assert!(std::time::Instant::now() < end, "{gone}: the upload never ran out");
                std::thread::sleep(std::time::Duration::from_millis(2)); // test-wait: the upload's worker has no signal a test can wait on.
            }
            leave_gpu_if_out_of_memory(&mut app);
            assert!(!app.map.places_tilt_on_gpu(), "{gone}: placed on the CPU");
            assert!(app.session.notices.last().is_some_and(|n| n.text.contains("3D layers")), "{gone}: said");
            app.map.hand_tilt_placer();
            assert!(app.map.tilt_drape.placer().is_none(), "{gone}: nothing sent to the GPU");
        }
    }

    /// A map whose relief casts shadows is drawn again as the tile cache's generation moves, which
    /// the shadows' landing moves, though it fetches no tiles: a map of a DEM alone gets its
    /// shadows without being moved. Without shadows (or hidden) it isn't.
    #[test]
    fn a_relief_casting_shadows_is_drawn_again_as_they_land() {
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        use rustgis_engine::map::{Map, RasterLayer, RasterRenderer};
        let gt = GeoTransform { origin_x: 0.0, origin_y: 0.0, pixel_width: 30.0, pixel_height: -30.0 };
        let r = Raster::new("dem", 4, 4, vec![vec![0.0; 16]], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();
        let mut map = Map::new("Relief");
        let id = map.add_raster("dem", RasterLayer::from_path(r, "dem.tif"));
        let relief = |shadow| RasterRenderer::ShadedRelief {
            band: 0,
            ramp: None,
            azimuth: 315.0,
            altitude: 30.0,
            z_factor: 1.0,
            shadow,
            sky: 0.0,
            texture: 0.0,
            fill: 0.0,
            rock: None,
            ambient: None,
            balanced: false,
            shadow_softness: None,
            aerial: 0.0,
            terrain_type: 0.0,
            flats: None,
            generalize: 0.0,
            sun_color: None,
            shadow_color: None,
            adapt: 0.0,
            z_adjust: None,
            tones: None,
            rock_hachures: None,
            stops: None,
        };
        let set = |map: &mut Map, shadow: f64, visible: bool| {
            let l = map.layer_mut(id).unwrap();
            l.visible = visible;
            l.raster.as_mut().unwrap().style.renderer = relief(shadow);
        };
        set(&mut map, 0.0, true);
        assert!(!fetches_tiles(&map));
        set(&mut map, 0.8, true);
        assert!(fetches_tiles(&map));
        set(&mut map, 0.8, false);
        assert!(!fetches_tiles(&map));
    }

    /// Natural Earth is credited only where its world outline is drawn: not on a blank basemap or
    /// another body, whose sources are still credited.
    #[test]
    fn natural_earth_is_credited_only_where_drawn() {
        use rustgis_engine::map::Basemap;
        let mut map = RustGisApp::with_sample().session.map().clone();
        let tiles = ["OpenStreetMap".to_string()];
        for basemap in [Basemap::Paper, Basemap::Midnight, Basemap::Ocean, Basemap::Atlas] {
            map.basemap = basemap;
            assert_eq!(attribution(&map, &[]), "Natural Earth");
            assert_eq!(attribution(&map, &tiles), "Natural Earth | OpenStreetMap");
        }
        map.basemap = Basemap::Blank;
        assert_eq!(attribution(&map, &[]), "");
        assert_eq!(attribution(&map, &tiles), "OpenStreetMap");
        map.basemap = Basemap::Paper;
        map.body = "mars".into();
        assert_eq!(attribution(&map, &[]), "");
        assert_eq!(attribution(&map, &tiles), "OpenStreetMap");
    }

    /// The pop-up stays on the result shown as answers come and results go, the second of two
    /// identical ones too, and goes to the first when that one is left out.
    #[test]
    fn the_result_shown_stays_shown() {
        let (a, b, c) = (json!({"layer": "A"}), json!({"layer": "B"}), json!({"layer": "C"}));
        let before = [a.clone(), b.clone(), b.clone()];
        // An answer before them: each keeps its place among the identical.
        let after = [c.clone(), a.clone(), b.clone(), b.clone()];
        assert_eq!((0..3).map(|i| index_after(&before, i, &after)).collect::<Vec<_>>(), [1, 2, 3]);
        // The one shown left out; a list shorter than the index.
        assert_eq!(index_after(&before, 0, &[c.clone(), b.clone()]), 0);
        assert_eq!(index_after(&before, 5, &after), 0);
    }

    /// A pop-up asking a WMS layer waits for its answer, up to `ASK_WAIT`, before it shows what
    /// was found, so a layer drawn over the feature found doesn't take its place once shown; with
    /// nothing asked, it shows at once.
    #[test]
    fn a_popup_waits_for_the_wms_answers_a_while() {
        let found = json!({"layer": "Countries", "attributes": {"name": "Switzerland"}});
        let mut pp = Popup::new(found, Coord::new(8.6, 46.65), 0, 0);
        assert!(!pp.asking(), "nothing asked");
        pp.asks.push(Ask { layer: "Over".into(), also: Vec::new(), capabilities: false, request: None, slot: Default::default() });
        assert!(pp.asking(), "asked");
        if let Some(earlier) = web_time::Instant::now().checked_sub(ASK_WAIT) {
            pp.since = earlier;
            assert!(!pp.asking(), "waited long enough");
        }
    }

    /// The WMS requests identify lists are fetched within the layer's reach (`"public"`: only the
    /// internet), and capabilities read from the internet are recorded so the requests they name
    /// are held there; read on the local network, neither.
    #[test]
    fn identify_requests_are_fetched_within_the_layers_reach() {
        use rustgis_engine::render::rustgis_tiles::address::Origin;
        for observed in [Reach::Public, Reach::Local] {
            let _turn = crate::fetching::turn();
            let host = if observed == Reach::Public { "identify-web.example" } else { "identify-intranet.example" };
            let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let log = asked.clone();
            cache::set_fetcher_with_origin(move |url, ceiling, done, _| {
                let clean = cache::split_download_limit(&url).0.to_string();
                log.lock().unwrap().push((clean.clone(), ceiling));
                let origin = Origin::with_observed_reach(&clean, observed.narrow(ceiling)).unwrap();
                done(Ok(cache::Fetched {
                    validators: Default::default(),
                    bytes: b"<WMS_Capabilities version=\"1.3.0\"/>".to_vec(),
                    origin,
                }));
            });
            let mut s = rustgis_engine::Session::new(rustgis_engine::Project::default());
            let template = format!(
                "https://{host}/wms?SERVICE=WMS&VERSION=1.3.0&REQUEST=GetMap&LAYERS=over&STYLES=&CRS=EPSG:3857&BBOX={{bbox-epsg-3857}}&WIDTH=256&HEIGHT=256&FORMAT=image%2Fpng"
            );
            s.run("map.addTiles", &json!({"url": template, "name": "Over", "overlay": true})).unwrap();
            let caps = rustgis_engine::data::ogc::wms_layer_of(&template).unwrap().0;
            let (map, opened) = (s.project.active_map, s.opened);
            let mut app = RustGisApp::new(s);
            let request = format!("https://{host}/info?REQUEST=GetFeatureInfo");
            let info = json!({"featureInfo": [
                {"tileLayer": "Over", "url": request, "public": observed == Reach::Public},
                {"tileLayer": "Over", "capabilities": caps},
            ]});
            app.map.popup = Some(Popup::new(info, Coord::new(8.6, 46.65), map, opened));
            {
                let asked = asked.lock().unwrap();
                assert_eq!(asked.len(), 2, "{asked:?}");
                assert_eq!(asked[0], (request.clone(), observed), "the request, listed within {observed:?}");
                assert_eq!(asked[1], (caps.clone(), Reach::Local), "the capabilities of the user's own layer");
            }
            follow_asks(&mut app, &egui::Context::default());
            assert_eq!(cache::ceiling_for(&caps), observed, "capabilities observed {observed:?}");
        }
    }

    /// A layer held to the internet whose capabilities name a GetFeatureInfo request on the local
    /// network isn't asked there, and the pop-up says so, naming the request.
    #[test]
    fn a_refused_identify_request_is_said() {
        use rustgis_engine::render::rustgis_tiles::address::Origin;
        let _turn = crate::fetching::turn();
        const CAPS: &str = r#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms" xmlns:xlink="http://www.w3.org/1999/xlink">
<Service><Title>Test WMS</Title></Service>
<Capability><Request><GetMap><Format>image/png</Format><DCPType><HTTP><Get><OnlineResource xlink:href="https://identify-refused.example/wms?"/></Get></HTTP></DCPType></GetMap>
<GetFeatureInfo><Format>application/geo+json</Format><DCPType><HTTP><Get><OnlineResource xlink:href="http://192.168.7.5/info?"/></Get></HTTP></DCPType></GetFeatureInfo></Request>
<Layer queryable="1"><Title>Root</Title><CRS>EPSG:3857</CRS><Layer><Name>over</Name><Title>Over</Title></Layer></Layer></Capability></WMS_Capabilities>"#;
        cache::set_fetcher_with_origin(move |url, ceiling, done, _| {
            let origin = Origin::with_observed_reach(cache::split_download_limit(&url).0, ceiling).unwrap();
            done(Ok(cache::Fetched { validators: Default::default(), bytes: CAPS.as_bytes().to_vec(), origin }));
        });
        let mut s = pixel_app().session;
        let template = "https://identify-refused.example/wms?SERVICE=WMS&VERSION=1.3.0&REQUEST=GetMap&LAYERS=over&STYLES=&CRS=EPSG:3857&BBOX={bbox-epsg-3857}&WIDTH=256&HEIGHT=256&FORMAT=image%2Fpng";
        s.run("map.addTiles", &json!({"url": template, "name": "Over", "overlay": true})).unwrap();
        // Listed by a document read from the internet.
        cache::restrict_to_public(template);
        s.run("map.goToXY", &json!({"lon": 10.5, "lat": 45.5, "scale": 10000})).unwrap();
        let caps = rustgis_engine::data::ogc::wms_layer_of(template).unwrap().0;
        let (map, opened) = (s.project.active_map, s.opened);
        let mut app = RustGisApp::new(s);
        let info = json!({"featureInfo": [{"tileLayer": "Over", "capabilities": caps, "public": true}]});
        app.map.popup = Some(Popup::new(info, Coord::new(10.5, 45.5), map, opened));
        let mark = app.session.notice_mark();
        follow_asks(&mut app, &egui::Context::default());
        let told: Vec<_> = app.session.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert!(told.iter().any(|t| t.contains("http://192.168.7.5/info") && t.contains("local network")), "{told:?}");
        let mark = app.session.notice_mark();
        app.run("ui.identify", json!({"lon":10.5,"lat":45.5})).unwrap();
        let refused = app.session.notices_since(mark).iter().filter(|n| n.text.contains("wasn't asked what is here")).count();
        assert_eq!(refused, 1, "popup preparation must hit-test and report its WMS refusal only once");
        assert!(app.map.drawing(), "the pixel read has not landed yet");
    }

    /// Layers sharing capabilities have them asked once, within the narrowest of their reaches: one
    /// listed by a document read from the internet holds the fetch there, though the first layer
    /// asking is the user's own.
    #[test]
    fn shared_capabilities_are_asked_within_the_narrowest_reach() {
        use rustgis_engine::render::rustgis_tiles::address::Origin;
        let _turn = crate::fetching::turn();
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = asked.clone();
        cache::set_fetcher_with_origin(move |url, ceiling, done, _| {
            log.lock().unwrap().push(ceiling);
            let origin = Origin::with_observed_reach(cache::split_download_limit(&url).0, ceiling).unwrap();
            done(Ok(cache::Fetched { validators: Default::default(), bytes: b"<WMS_Capabilities version=\"1.3.0\"/>".to_vec(), origin }));
        });
        let caps = "https://shared-caps.example/wms?SERVICE=WMS&REQUEST=GetCapabilities&VERSION=1.3.0";
        let info = json!({"featureInfo": [
            {"tileLayer": "Mine", "capabilities": caps},
            {"tileLayer": "Listed", "capabilities": caps, "public": true},
        ]});
        let pp = Popup::new(info, Coord::new(8.6, 46.65), 0, 0);
        assert_eq!(pp.asks.len(), 1, "asked once for both");
        assert_eq!(asked.lock().unwrap().clone(), [Reach::Public]);
    }

    /// A service's other layers are asked whatever became of the first's request: one refused for
    /// reaching past its layer is said, and the next layer, whose request is within its own, is
    /// asked.
    #[test]
    fn a_services_other_layers_are_asked_when_the_first_is_refused() {
        use rustgis_engine::render::rustgis_tiles::address::Origin;
        let _turn = crate::fetching::turn();
        cache::set_fetcher_with_origin(move |url, ceiling, done, _| {
            let origin = Origin::with_observed_reach(cache::split_download_limit(&url).0, ceiling).unwrap();
            done(Ok(cache::Fetched { validators: Default::default(), bytes: b"{}".to_vec(), origin }));
        });
        let host = "others-asked.example";
        let caps = format!(
            r#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms" xmlns:xlink="http://www.w3.org/1999/xlink">
<Service><Title>Test WMS</Title></Service>
<Capability><Request><GetMap><Format>image/png</Format><DCPType><HTTP><Get><OnlineResource xlink:href="https://{host}/wms?"/></Get></HTTP></DCPType></GetMap>
<GetFeatureInfo><Format>application/geo+json</Format><DCPType><HTTP><Get><OnlineResource xlink:href="http://192.168.9.5/info?"/></Get></HTTP></DCPType></GetFeatureInfo></Request>
<Layer queryable="1"><Title>Root</Title><CRS>EPSG:3857</CRS><Layer><Name>a</Name><Title>A</Title></Layer><Layer><Name>b</Name><Title>B</Title></Layer></Layer></Capability></WMS_Capabilities>"#
        );
        let template = |layer: &str| {
            format!(
                "https://{host}/wms?SERVICE=WMS&VERSION=1.3.0&REQUEST=GetMap&LAYERS={layer}&STYLES=&CRS=EPSG:3857&BBOX={{bbox-epsg-3857}}&WIDTH=256&HEIGHT=256&FORMAT=image%2Fpng"
            )
        };
        let mut s = rustgis_engine::Session::new(rustgis_engine::Project::default());
        s.run("map.addTiles", &json!({"url": template("a"), "name": "A", "overlay": true})).unwrap();
        s.run("map.addTiles", &json!({"url": template("b"), "name": "B", "overlay": true})).unwrap();
        // A was listed by a document read from the internet; B is the user's own.
        cache::restrict_to_public(&template("a"));
        s.run("map.goToXY", &json!({"lon": 8.6, "lat": 46.65, "scale": 10000})).unwrap();
        let caps_url = rustgis_engine::data::ogc::wms_layer_of(&template("a")).unwrap().0;
        let (map, opened) = (s.project.active_map, s.opened);
        let mut app = RustGisApp::new(s);
        let info = json!({"featureInfo": [{"tileLayer": "A", "capabilities": caps_url}, {"tileLayer": "B", "capabilities": caps_url}]});
        let mut pp = Popup::new(info, Coord::new(8.6, 46.65), map, opened);
        // The capabilities answer as the service gives them.
        pp.asks[0].slot = std::sync::Arc::new(std::sync::Mutex::new(Some(Ok((caps.into_bytes(), Reach::Local)))));
        app.map.popup = Some(pp);
        let mark = app.session.notice_mark();
        follow_asks(&mut app, &egui::Context::default());
        let told: Vec<_> = app.session.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert!(told.iter().any(|t| t.starts_with("A: ") && t.contains("local network")), "{told:?}");
        let asked: Vec<_> = app.map.popup.as_ref().map(|pp| pp.asks.iter().map(|a| a.layer.clone()).collect()).unwrap_or_default();
        assert_eq!(asked, ["B"], "B is asked");
    }

    /// Capabilities answer only the service they were asked of: a layer replaced meanwhile by
    /// another service's, under the same name, neither learns from them nor has its own
    /// capabilities held to the internet by them.
    #[test]
    fn capabilities_answer_only_the_service_they_were_asked_of() {
        use rustgis_engine::render::rustgis_tiles::address::Origin;
        let _turn = crate::fetching::turn();
        cache::set_fetcher_with_origin(move |url, ceiling, done, _| {
            let origin = Origin::with_observed_reach(cache::split_download_limit(&url).0, ceiling.narrow(Reach::Public)).unwrap();
            done(Ok(cache::Fetched { validators: Default::default(), bytes: b"<WMS_Capabilities version=\"1.3.0\"/>".to_vec(), origin }));
        });
        let template = |host: &str| {
            format!(
                "https://{host}/wms?SERVICE=WMS&VERSION=1.3.0&REQUEST=GetMap&LAYERS=over&STYLES=&CRS=EPSG:3857&BBOX={{bbox-epsg-3857}}&WIDTH=256&HEIGHT=256&FORMAT=image%2Fpng"
            )
        };
        let (first, second) = (template("caps-asked.example"), template("caps-replacement.example"));
        let mut s = rustgis_engine::Session::new(rustgis_engine::Project::default());
        s.run("map.addTiles", &json!({"url": first, "name": "Over", "overlay": true})).unwrap();
        let (asked, replacement) =
            (rustgis_engine::data::ogc::wms_layer_of(&first).unwrap().0, rustgis_engine::data::ogc::wms_layer_of(&second).unwrap().0);
        let (map, opened) = (s.project.active_map, s.opened);
        let mut app = RustGisApp::new(s);
        app.map.popup =
            Some(Popup::new(json!({"featureInfo": [{"tileLayer": "Over", "capabilities": asked}]}), Coord::new(8.6, 46.65), map, opened));
        // The layer is replaced by another service's, with the same name, while the answer comes.
        app.session.map_mut().tiles[0].url = second.clone();
        follow_asks(&mut app, &egui::Context::default());
        assert_eq!(cache::ceiling_for(&replacement), Reach::Local, "the replacement's own capabilities aren't held by another's answer");
        assert!(app.session.map().tiles[0].feature_info.is_none(), "nor learned from it");
    }

    /// Answers that land while the pop-up waits open it on the top result, with its feature
    /// selected: drawn over Countries, Over's feature comes first, and Switzerland, selected by the
    /// click, no longer is.
    #[test]
    fn a_popup_opens_on_the_top_result_after_its_wait() {
        let mut s = rustgis_engine::Session::new(rustgis_engine::sample::world_project());
        let url = "https://wms.example.org/?SERVICE=WMS&VERSION=1.3.0&REQUEST=GetMap&LAYERS=over&STYLES=&CRS=EPSG:3857&BBOX={bbox-epsg-3857}&WIDTH=256&HEIGHT=256&FORMAT=image%2Fpng";
        s.run("map.addTiles", &json!({"url": url, "name": "Over", "overlay": true})).unwrap();
        s.run("map.popupMode", &json!({"mode": "visible"})).unwrap();
        let mut info = s.run("identify", &json!({"lon": 8.6, "lat": 46.65, "tolerancePx": 0})).unwrap();
        assert_eq!(info["layer"], "Countries");
        assert_eq!(info["featureInfo"][0]["tileLayer"], "Over", "{info}");
        s.run("select.rows", &json!({"layer": info["layerId"], "rows": [info["row"]]})).unwrap();
        // Its answer already in, not fetched.
        info.as_object_mut().unwrap().remove("featureInfo");
        let (map, opened) = (s.project.active_map, s.opened);
        let mut app = RustGisApp::new(s);
        let mut pp = Popup::new(info, Coord::new(8.6, 46.65), map, opened);
        let answer = br#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"name":"Bern"},"geometry":null}]}"#;
        let slot = std::sync::Arc::new(std::sync::Mutex::new(Some(Ok((answer.to_vec(), Reach::Local)))));
        pp.asks.push(Ask { layer: "Over".into(), also: Vec::new(), capabilities: false, request: None, slot });
        app.map.popup = Some(pp);
        follow_asks(&mut app, &egui::Context::default());
        let pp = app.map.popup.as_ref().unwrap();
        let shown: Vec<_> =
            pp.info["results"].as_array().unwrap().iter().map(|r| r["tileLayer"].as_str().or(r["layer"].as_str()).unwrap()).collect();
        assert_eq!((shown, pp.index), (vec!["Over", "Countries"], 0));
        assert!(app.session.map().layer_by_name("Countries").unwrap().selection.is_empty());
    }

    /// A blank click's WMS ask behind a pinned pop-up that comes up empty is dropped without a
    /// trace: the pinned pop-up keeps its feature and place, the selection stays, and the pin
    /// stays on (#6412).
    #[test]
    fn pinned_popup_stands_while_its_background_wms_ask_comes_up_empty() {
        let mut s = rustgis_engine::Session::new(rustgis_engine::sample::world_project());
        let url = "https://wms.example.org/?SERVICE=WMS&VERSION=1.3.0&REQUEST=GetMap&LAYERS=over&STYLES=&CRS=EPSG:3857&BBOX={bbox-epsg-3857}&WIDTH=256&HEIGHT=256&FORMAT=image%2Fpng";
        s.run("map.addTiles", &json!({"url": url, "name": "Over", "overlay": true})).unwrap();
        s.run("map.popupMode", &json!({"mode": "visible"})).unwrap();
        // The shown pop-up: a real feature at the click, its asks answered before it opens.
        let mut info = s.run("identify", &json!({"lon": 8.6, "lat": 46.65, "tolerancePx": 0})).unwrap();
        assert_eq!(info["layer"], "Countries");
        let (layer_id, row) = (info["layerId"].as_u64().unwrap(), info["row"].as_u64().unwrap());
        info.as_object_mut().unwrap().remove("featureInfo");
        // A blank click on the open sea: nothing found, only the WMS layers asked.
        let blank = s.run("identify", &json!({"lon": -30.0, "lat": 0.0, "tolerancePx": 0})).unwrap();
        assert!(blank["featureInfo"].is_array(), "the blank click only asks the WMS layer: {blank}");
        assert!(results_of(&blank).is_empty(), "the blank click found no feature");
        let (map, opened) = (s.project.active_map, s.opened);
        let mut app = RustGisApp::new(s);
        let mut pp = Popup::new(info, Coord::new(8.6, 46.65), map, opened);
        pp.capture_layers(app.session.map());
        app.map.popup = Some(pp);
        app.session.run("select.rows", &json!({"layer": layer_id, "rows": [row]})).unwrap();
        app.map.popup_pinned = true;
        app.map.popup_rev = app.session.revision;
        let selected = |app: &RustGisApp| app.session.map().layer_by_name("Countries").unwrap().selection.clone();
        assert_eq!(selected(&app).len(), 1, "the pop-up's feature is selected");
        // The blank click's ask waits in the background; its answer finds nothing. The ask is
        // pushed by hand (a real one would fetch), with its answer already in.
        let mut probe = Popup::new(json!({}), Coord::new(-30.0, 0.0), map, opened);
        let empty = br#"{"type":"FeatureCollection","features":[]}"#;
        probe.asks.push(Ask {
            layer: "Over".into(),
            also: Vec::new(),
            capabilities: false,
            request: None,
            slot: std::sync::Arc::new(std::sync::Mutex::new(Some(Ok((empty.to_vec(), Reach::Local))))),
        });
        app.map.pending_identify = Some(probe);
        follow_asks(&mut app, &egui::Context::default());
        assert!(app.map.pending_identify.is_none(), "an empty answer drops the candidate");
        let pp = app.map.popup.as_ref().expect("the pinned pop-up survives the empty answer");
        assert_eq!((pp.at.x, pp.at.y), (8.6, 46.65), "the pinned pop-up stays where it was");
        assert_eq!(pp.info["layer"], "Countries", "the pinned pop-up keeps its feature");
        assert!(app.map.popup_pinned, "the pin stays on");
        assert_eq!(selected(&app).len(), 1, "the selection is untouched");
    }

    /// When the blank click's background WMS ask finds a feature, it takes the pinned pop-up's
    /// place: the pin stays on and re-anchors to the new feature (#6412).
    #[test]
    fn pinned_popup_yields_to_the_feature_its_background_wms_ask_finds() {
        let mut s = rustgis_engine::Session::new(rustgis_engine::sample::world_project());
        let url = "https://wms.example.org/?SERVICE=WMS&VERSION=1.3.0&REQUEST=GetMap&LAYERS=over&STYLES=&CRS=EPSG:3857&BBOX={bbox-epsg-3857}&WIDTH=256&HEIGHT=256&FORMAT=image%2Fpng";
        s.run("map.addTiles", &json!({"url": url, "name": "Over", "overlay": true})).unwrap();
        s.run("map.popupMode", &json!({"mode": "visible"})).unwrap();
        let mut info = s.run("identify", &json!({"lon": 8.6, "lat": 46.65, "tolerancePx": 0})).unwrap();
        let (layer_id, row) = (info["layerId"].as_u64().unwrap(), info["row"].as_u64().unwrap());
        info.as_object_mut().unwrap().remove("featureInfo");
        let blank = s.run("identify", &json!({"lon": -30.0, "lat": 0.0, "tolerancePx": 0})).unwrap();
        assert!(results_of(&blank).is_empty(), "the blank click found no feature: {blank}");
        let (map, opened) = (s.project.active_map, s.opened);
        let mut app = RustGisApp::new(s);
        let mut pp = Popup::new(info, Coord::new(8.6, 46.65), map, opened);
        pp.capture_layers(app.session.map());
        pp.pin_pos = Some(egui::pos2(100.0, 100.0));
        app.map.popup = Some(pp);
        app.session.run("select.rows", &json!({"layer": layer_id, "rows": [row]})).unwrap();
        app.map.popup_pinned = true;
        app.map.popup_rev = app.session.revision;
        let mut probe = Popup::new(json!({}), Coord::new(-30.0, 0.0), map, opened);
        let bern = br#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"name":"Bern"},"geometry":null}]}"#;
        probe.asks.push(Ask {
            layer: "Over".into(),
            also: Vec::new(),
            capabilities: false,
            request: None,
            slot: std::sync::Arc::new(std::sync::Mutex::new(Some(Ok((bern.to_vec(), Reach::Local))))),
        });
        app.map.pending_identify = Some(probe);
        follow_asks(&mut app, &egui::Context::default());
        assert!(app.map.pending_identify.is_none(), "the promoted candidate is gone");
        let pp = app.map.popup.as_ref().expect("the answer's feature takes the pop-up's place");
        let shown: Vec<_> =
            pp.info["results"].as_array().unwrap().iter().map(|r| r["tileLayer"].as_str().or(r["layer"].as_str()).unwrap()).collect();
        assert_eq!(shown, vec!["Over"], "the found feature is what the pop-up shows");
        assert_eq!(pp.info["results"][0]["attributes"]["name"], "Bern");
        assert!(app.map.popup_pinned, "the pin stays on across the swap");
        assert!(pp.pin_pos.is_none(), "the pin re-anchors to the new feature's own place");
        assert!(
            app.session.map().layer_by_name("Countries").unwrap().selection.is_empty(),
            "browsing to a service result clears the vector selection"
        );
    }

    /// A blank click beside a pinned pop-up must not start its own pixel read on the pop-up: the
    /// pop-up keeps waiting on the read it already had (#6412).
    #[test]
    fn a_blank_click_beside_a_pinned_popup_leaves_its_pixel_read_alone() {
        use egui_kittest::kittest::Queryable;
        let mut h = selection_harness();
        h.state_mut().run("tool.set", json!({"tool": "explore"})).unwrap();
        for _ in 0..4 {
            h.step();
        }
        selection_click(&mut h, [0.5, 0.5]);
        for _ in 0..4 {
            h.step();
        }
        assert!(h.state().map.popup.is_some(), "clicking a point identifies it");
        h.get_by_label("Pin Popup").click();
        h.run_steps(2);
        assert!(h.state().map.popup_pinned, "clicking Pin activates the mode");
        // The pop-up is mid pixel read (as a raster's pixel pop-up is while it reads).
        let slot: crate::Slot<Result<rustgis_engine::cmd::reads::Read, String>> = crate::Slot::default();
        let kept = slot.clone();
        let app = h.state_mut();
        let pp = app.map.popup.as_mut().unwrap();
        pp.pixel_read = Some(slot);
        // The marker goes on the result entry the engine puts the hit in — `start_pixel_read`
        // checks the results — or its call would return without ever replacing the slot.
        pp.info["results"][0]["pixelState"] = json!("pending");
        // A blank click: with the pin on, the pop-up stays and keeps its own read.
        selection_click(&mut h, [3.5, 3.5]);
        for _ in 0..2 {
            h.step();
        }
        let app = h.state();
        let pp = app.map.popup.as_ref().expect("the pinned pop-up survives the blank click");
        assert!(
            pp.pixel_read.as_ref().is_some_and(|r| std::sync::Arc::ptr_eq(r, &kept)),
            "the blank click must not take over the pop-up's pixel read"
        );
        assert_eq!(pp.info["results"][0]["pixelState"], "pending", "the pop-up keeps waiting on its own read");
    }

    /// A selection harness with a queryable WMS layer ("Over", drawn over everything) in
    /// visible pop-up mode and the Explore tool set. Its identify fetches are held in the
    /// returned receiver until the test answers them; the caller holds a fetching turn.
    fn wms_selection_harness()
    -> (egui_kittest::Harness<'static, RustGisApp>, std::sync::mpsc::Receiver<(String, rustgis_engine::render::rustgis_tiles::cache::Done)>)
    {
        use rustgis_engine::render::rustgis_tiles::cache;
        let (send, requests) = std::sync::mpsc::channel();
        // Hold only identify requests; tile fetches fail fast and harmlessly.
        cache::set_fetcher(move |url, done| {
            let lower = url.to_ascii_lowercase();
            if lower.contains("request=getcapabilities") || lower.contains("request=getfeatureinfo") {
                send.send((url, done)).unwrap();
            } else {
                done(Err("tile fixture failure".into()));
            }
        });
        let mut h = selection_harness();
        let url = "https://wms.example.org/?SERVICE=WMS&VERSION=1.3.0&REQUEST=GetMap&LAYERS=over&STYLES=&CRS=EPSG:3857&BBOX={bbox-epsg-3857}&WIDTH=256&HEIGHT=256&FORMAT=image%2Fpng";
        h.state_mut().run("map.addTiles", json!({"url": url, "name": "Over", "overlay": true})).unwrap();
        h.state_mut().run("map.popupMode", json!({"mode": "visible"})).unwrap();
        h.state_mut().run("tool.set", json!({"tool": "explore"})).unwrap();
        for _ in 0..4 {
            h.step();
        }
        (h, requests)
    }

    /// A `ui.identify` on a real feature invalidates a blank click's still-pending WMS
    /// candidate: the late answer cannot take the newer pop-up over afterwards. The command's
    /// pinned blank behavior matches an Explore click's, too.
    #[test]
    fn ui_identify_invalidates_a_blank_clicks_pending_wms_candidate() {
        use egui_kittest::kittest::Queryable;
        let _turn = crate::fetching::turn();
        let (mut h, requests) = wms_selection_harness();
        // The pinned pop-up: the point at [0.5, 0.5].
        selection_click(&mut h, [0.5, 0.5]);
        for _ in 0..4 {
            h.step();
        }
        assert!(h.state().map.popup.is_some(), "clicking a point identifies it");
        h.get_by_label("Pin Popup").click();
        h.run_steps(2);
        assert!(h.state().map.popup_pinned, "clicking Pin activates the mode");
        // A blank click the WMS layer covers: its ask waits as a hidden candidate.
        selection_click(&mut h, [3.5, 1.5]);
        for _ in 0..2 {
            h.step();
        }
        assert!(h.state().map.pending_identify.is_some(), "the blank click's WMS ask waits in the background");
        // A `ui.identify` on the real feature at [2.0, 2.0]: the newer Identify invalidates the
        // candidate and takes the pop-up.
        h.state_mut().run("ui.identify", json!({"lon": 2.0, "lat": 2.0})).unwrap();
        for _ in 0..3 {
            h.step();
        }
        assert!(h.state().map.pending_identify.is_none(), "the newer Identify invalidates the candidate");
        let pp = h.state().map.popup.as_ref().expect("the command opens the feature's pop-up");
        assert!((pp.at.x - 2.0).abs() < 0.2 && (pp.at.y - 2.0).abs() < 0.2, "the command's pop-up is at the identified point");
        // Whatever WMS answers land late must not take the newer pop-up over.
        while let Ok((_, done)) = requests.try_recv() {
            done(Err("WMS fixture failure".into()));
        }
        for _ in 0..3 {
            h.step();
        }
        let pp = h.state().map.popup.as_ref().expect("the newer pop-up survives");
        assert!((pp.at.x - 2.0).abs() < 0.2 && (pp.at.y - 2.0).abs() < 0.2, "the late answer does not take the pop-up over");
    }

    /// A `map.remove` command that deletes the active map leaves a duplicate in its place (the
    /// same index, the same project, the same named WMS layer): a candidate asked on the
    /// removed map must not answer there, even with its answer ready for the frame. Its live
    /// instance, beside the index, is what tells the maps apart.
    #[test]
    fn removing_the_active_map_drops_a_candidates_ready_answer() {
        let mut s = rustgis_engine::Session::new(rustgis_engine::sample::world_project());
        let url = "https://wms.example.org/?SERVICE=WMS&VERSION=1.3.0&REQUEST=GetMap&LAYERS=over&STYLES=&CRS=EPSG:3857&BBOX={bbox-epsg-3857}&WIDTH=256&HEIGHT=256&FORMAT=image%2Fpng";
        s.run("map.addTiles", &json!({"url": url, "name": "Over", "overlay": true})).unwrap();
        let original = s.project.maps[s.project.active_map].name.clone();
        // The duplicate holds the same named WMS layer; ask on the original.
        s.run("map.duplicate", &json!({})).unwrap();
        s.run("map.activate", &json!({"name": original})).unwrap();
        let (map, opened) = (s.project.active_map, s.opened);
        let mut app = RustGisApp::new(s);
        // The pinned pop-up on the original map, and the blank click's candidate — whose
        // answer is already in.
        let mut pp = Popup::new(json!({"layer": "Notes", "attributes": {"name": "A"}}), Coord::new(8.6, 46.65), map, opened);
        pp.capture_layers(app.session.map());
        app.map.popup = Some(pp);
        app.map.popup_pinned = true;
        app.map.popup_rev = app.session.revision;
        let mut probe = Popup::new(json!({}), Coord::new(-30.0, 0.0), map, opened);
        probe.map_instance = Some(app.session.map().instance_id());
        probe.select_owned = true;
        let bern = br#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"name":"Bern"},"geometry":null}]}"#;
        probe.asks.push(Ask {
            layer: "Over".into(),
            also: Vec::new(),
            capabilities: false,
            request: None,
            slot: std::sync::Arc::new(std::sync::Mutex::new(Some(Ok((bern.to_vec(), Reach::Local))))),
        });
        app.map.pending_identify = Some(probe);
        // The ordinary command deletes the active map: the duplicate takes index 0, and the
        // candidate's index and project still match — its name does not.
        app.session.run("map.remove", &json!({"name": original})).unwrap();
        follow_asks(&mut app, &egui::Context::default());
        assert!(app.map.pending_identify.is_none(), "the candidate dies with its map, by instance");
        let pp = app.map.popup.as_ref().expect("the shown pop-up stays as it was");
        assert!((pp.at.x - 8.6).abs() < 0.001, "the pinned pop-up is untouched by the swap");
        assert!(
            results_of(&pp.info).iter().all(|v| v["attributes"]["name"] != "Bern"),
            "the candidate's answer never took the pop-up over"
        );
    }

    /// The `ui.identify` command keeps the selection as it always has: a local feature's pop-up
    /// opens without selecting it, and a WMS-only waiting pop-up opens without clearing — only
    /// an Explore click owns the selection (embedding pages run this command).
    #[test]
    fn ui_identify_leaves_the_selection_as_the_command_always_has() {
        let _turn = crate::fetching::turn();
        let (mut h, _requests) = wms_selection_harness();
        h.state_mut().run("select.rows", json!({"layer": "Points", "rows": [0]})).unwrap();
        // A local feature's pop-up: it opens, and the earlier selection stays.
        h.state_mut().run("ui.identify", json!({"lon": 2.0, "lat": 2.0})).unwrap();
        for _ in 0..2 {
            h.step();
        }
        let pp = h.state().map.popup.as_ref().expect("the command opens the feature's pop-up");
        assert!((pp.at.x - 2.0).abs() < 0.2 && (pp.at.y - 2.0).abs() < 0.2, "the command's pop-up is at the identified point");
        assert_eq!(selection_rows(&h), vec![0], "a local feature's pop-up opens without touching the selection");
        // A WMS-only spot: the waiting pop-up opens, and the selection still stays.
        h.state_mut().run("ui.identify", json!({"lon": 3.5, "lat": 1.5})).unwrap();
        for _ in 0..2 {
            h.step();
        }
        assert!(h.state().map.popup.is_some(), "the WMS-only spot opens the waiting pop-up");
        assert_eq!(selection_rows(&h), vec![0], "a WMS-only pop-up opens without clearing the selection");
    }

    /// Renaming the active map keeps a hidden candidate: the live instance identifies the map
    /// across a rename, so its answer still takes the pop-up over (a name binding would have
    /// dropped it).
    #[test]
    fn renaming_the_active_map_keeps_a_candidates_answer() {
        let mut s = rustgis_engine::Session::new(rustgis_engine::sample::world_project());
        let url = "https://wms.example.org/?SERVICE=WMS&VERSION=1.3.0&REQUEST=GetMap&LAYERS=over&STYLES=&CRS=EPSG:3857&BBOX={bbox-epsg-3857}&WIDTH=256&HEIGHT=256&FORMAT=image%2Fpng";
        s.run("map.addTiles", &json!({"url": url, "name": "Over", "overlay": true})).unwrap();
        let original = s.project.maps[s.project.active_map].name.clone();
        s.run("map.duplicate", &json!({})).unwrap();
        s.run("map.activate", &json!({"name": original})).unwrap();
        let (map, opened) = (s.project.active_map, s.opened);
        let mut app = RustGisApp::new(s);
        let instance = app.session.map().instance_id();
        let mut pp = Popup::new(json!({"layer": "Notes", "attributes": {"name": "A"}}), Coord::new(8.6, 46.65), map, opened);
        pp.capture_layers(app.session.map());
        app.map.popup = Some(pp);
        app.map.popup_pinned = true;
        app.map.popup_rev = app.session.revision;
        let mut probe = Popup::new(json!({}), Coord::new(-30.0, 0.0), map, opened);
        probe.map_instance = Some(instance);
        probe.select_owned = true;
        let bern = br#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"name":"Bern"},"geometry":null}]}"#;
        probe.asks.push(Ask {
            layer: "Over".into(),
            also: Vec::new(),
            capabilities: false,
            request: None,
            slot: std::sync::Arc::new(std::sync::Mutex::new(Some(Ok((bern.to_vec(), Reach::Local))))),
        });
        app.map.pending_identify = Some(probe);
        // Renaming the map the candidate was asked of keeps it: the instance still matches.
        app.session.run("map.rename", &json!({"name": "Renamed"})).unwrap();
        follow_asks(&mut app, &egui::Context::default());
        assert!(app.map.pending_identify.is_none(), "the promoted candidate is gone");
        let pp = app.map.popup.as_ref().expect("the answer lands on the renamed map");
        let shown: Vec<_> =
            pp.info["results"].as_array().unwrap().iter().map(|r| r["tileLayer"].as_str().or(r["layer"].as_str()).unwrap()).collect();
        assert_eq!(shown, vec!["Over"], "the found feature is what the pop-up shows");
        assert_eq!(pp.info["results"][0]["attributes"]["name"], "Bern");
        assert!(app.map.popup_pinned, "the pin stays on");
    }

    /// A command's hidden candidate is promoted without touching the selection: the command's
    /// Identify doesn't own it. An Explore click's candidate still selects what it found.
    #[test]
    fn a_command_candidates_promotion_leaves_the_selection_alone() {
        let mut s = rustgis_engine::Session::new(rustgis_engine::sample::world_project());
        let url = "https://wms.example.org/?SERVICE=WMS&VERSION=1.3.0&REQUEST=GetMap&LAYERS=over&STYLES=&CRS=EPSG:3857&BBOX={bbox-epsg-3857}&WIDTH=256&HEIGHT=256&FORMAT=image%2Fpng";
        s.run("map.addTiles", &json!({"url": url, "name": "Over", "overlay": true})).unwrap();
        s.run("map.popupMode", &json!({"mode": "visible"})).unwrap();
        let (map, opened) = (s.project.active_map, s.opened);
        let mut app = RustGisApp::new(s);
        let countries = app.session.map().layer_by_name("Countries").unwrap().id;
        app.session.run("select.rows", &json!({"layer": countries, "rows": [3]})).unwrap();
        // The pinned pop-up: a real feature, as a click's would be.
        let mut pp = Popup::new(
            json!({"layer": "Countries", "layerId": countries, "row": 3, "fid": 3, "attributes": {"name": "Pinned"}}),
            Coord::new(8.6, 46.65),
            map,
            opened,
        );
        pp.capture_layers(app.session.map());
        app.map.popup = Some(pp);
        app.map.popup_pinned = true;
        app.map.popup_rev = app.session.revision;
        // The command's blank click waits in the background: it does not own the selection.
        let mut probe = Popup::new(json!({}), Coord::new(-30.0, 0.0), map, opened);
        probe.map_instance = Some(app.session.map().instance_id());
        probe.select_owned = false;
        let bern = br#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"name":"Bern"},"geometry":null}]}"#;
        probe.asks.push(Ask {
            layer: "Over".into(),
            also: Vec::new(),
            capabilities: false,
            request: None,
            slot: std::sync::Arc::new(std::sync::Mutex::new(Some(Ok((bern.to_vec(), Reach::Local))))),
        });
        // A second WMS layer, whose answer comes after the first one promoted the candidate.
        let later: crate::Slot<Result<(Vec<u8>, Reach), String>> = crate::Slot::default();
        probe.asks.push(Ask { layer: "Over".into(), also: Vec::new(), capabilities: false, request: None, slot: later.clone() });
        app.map.pending_identify = Some(probe);
        follow_asks(&mut app, &egui::Context::default());
        let pp = app.map.popup.as_ref().expect("the answer's feature takes the pop-up's place");
        assert_eq!(pp.info["results"][0]["attributes"]["name"], "Bern", "the candidate was promoted");
        assert_eq!(
            app.session.map().layer_by_name("Countries").unwrap().selection.len(),
            1,
            "a command's promotion leaves the selection as it is"
        );
        let basel = br#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"name":"Basel"},"geometry":null}]}"#;
        *later.lock().unwrap() = Some(Ok((basel.to_vec(), Reach::Local)));
        follow_asks(&mut app, &egui::Context::default());
        let pp = app.map.popup.as_ref().expect("the promoted pop-up stays");
        assert_eq!(pp.info["results"].as_array().map(Vec::len), Some(2), "the later answer landed: {}", pp.info);
        assert_eq!(
            app.session.map().layer_by_name("Countries").unwrap().selection.len(),
            1,
            "a later answer leaves the selection as it is"
        );
    }

    /// With the sticky pin on but no result shown, a second WMS-only click replaces the waiting
    /// pop-up: the first click's answer must not discard the newer request.
    #[test]
    fn the_newest_wms_only_click_replaces_a_pinned_waiting_popup() {
        let _turn = crate::fetching::turn();
        let (mut h, requests) = wms_selection_harness();
        h.state_mut().map.popup_pinned = true;
        selection_click(&mut h, [3.5, 1.5]);
        h.run_steps(2);
        let (_, first) = requests.try_recv().expect("the first click asks the WMS layer");
        selection_click(&mut h, [1.5, 3.5]);
        h.run_steps(2);
        assert!(h.state().map.pending_identify.is_none(), "no candidate waits behind a pop-up without a result");
        first(Err("WMS fixture failure".into()));
        h.run_steps(3);
        let pp = h.state().map.popup.as_ref().expect("the newer request's pop-up is still open");
        assert!((pp.at.x - 1.5).abs() < 0.2 && (pp.at.y - 3.5).abs() < 0.2, "the pop-up is the newer click's: {:?}", pp.at);
        assert!(!pp.asks.is_empty(), "the newer request still waits for its answer");
    }

    /// A waiting pop-up that the user pins keeps its place when its answer comes up empty: it
    /// says so instead of closing — the pin outranks the empty answer.
    #[test]
    fn a_pinned_waiting_popup_survives_an_empty_answer() {
        let _turn = crate::fetching::turn();
        use egui_kittest::kittest::Queryable;
        let (mut h, requests) = wms_selection_harness();
        // A blank click the WMS layer covers: the waiting pop-up opens.
        selection_click(&mut h, [3.5, 1.5]);
        for _ in 0..2 {
            h.step();
        }
        assert!(h.state().map.popup.is_some(), "the blank click asks the WMS layer");
        // The user pins it while it waits.
        h.get_by_label("Pin Popup").click();
        h.run_steps(2);
        assert!(h.state().map.popup_pinned, "clicking Pin activates the mode");
        // Its answer comes up empty: the pinned pop-up stays and says so.
        let (_, done) = requests.try_recv().unwrap();
        done(Err("WMS fixture failure".into()));
        for _ in 0..3 {
            h.step();
        }
        let app = h.state();
        let pp = app.map.popup.as_ref().expect("the pinned waiting pop-up survives the empty answer");
        assert!(pp.asks.is_empty(), "the ask is done");
        assert!(
            pp.info["attributes"].get("No features found").is_some(),
            "the pop-up says the answer was empty: {:?}",
            pp.info["attributes"]
        );
        assert!(app.map.popup_pinned, "the pin stays on");
    }

    /// Browsing to a service result clears vector selection without an Undo step. A Similar
    /// read prepared before that actual pop-up gesture must not replace the user's clear.
    #[test]
    fn popup_clear_preserves_selection_intent_against_pending_similar() {
        use egui_kittest::kittest::Queryable;
        use rustgis_engine::analysis::control::Control;
        use rustgis_engine::cmd::reads::{read_ahead, read_land};
        use rustgis_engine::data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as Cell};
        let mut s = rustgis_engine::Session::new(rustgis_engine::Project::default());
        let mut data = Dataset::new("values", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
        for n in [0, 2, 10] {
            data.push(Some(Geometry::Point(Coord::new(n as f64, 0.0))), vec![Cell::Int(n)]);
        }
        let id = rustgis_engine::cmd::layer::add_dataset(&mut s, data);
        let fid = s.map().layer(id).unwrap().dataset.features[0].id;
        let url = "https://wms.example.org/?SERVICE=WMS&VERSION=1.3.0&REQUEST=GetMap&LAYERS=over&STYLES=&CRS=EPSG:3857&BBOX={bbox-epsg-3857}&WIDTH=256&HEIGHT=256&FORMAT=image%2Fpng";
        s.run("map.addTiles", &json!({"url":url,"name":"Remote","overlay":true})).unwrap();
        s.run("select.rows", &json!({"layer":id,"rows":[0]})).unwrap();
        let pending = read_ahead(&mut s, "data.similar", &json!({"layer":id,"row":0,"fields":["n"],"count":1})).unwrap();
        let depth = s.undo_depth();
        let first = json!({"layerId":id,"fid":fid,"layer":"values","attributes":{"name":"Reference"}});
        let mut info = first.clone();
        info["results"] = json!([first,{"tileLayer":"Remote","attributes":{"name":"Remote feature"}}]);
        let pp = Popup::new(info, Coord::new(0.0, 0.0), s.project.active_map, s.opened);
        let mut app = RustGisApp::new(s);
        app.map.popup = Some(pp);
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1000.0, 700.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                let rect = ui.max_rect();
                popup(app, ui, rect);
            },
            app,
        );
        h.run();
        h.get_by_role_and_label(egui::accesskit::Role::Button, "›").click();
        h.run();
        assert_eq!(h.state().map.popup.as_ref().unwrap().index, 1);
        assert!(h.state().session.map().layer(id).unwrap().selection.is_empty());
        assert_eq!(h.state().session.undo_depth(), depth, "pop-up browsing creates no Undo step");
        let mark = h.state().session.notice_mark();
        let answer = read_land(&mut h.state_mut().session, pending.run(&Control::stoppable()).unwrap()).unwrap();
        assert_eq!(answer["similar"][0]["row"], 1);
        assert!(h.state().session.map().layer(id).unwrap().selection.is_empty(), "the pending read must preserve the pop-up clear");
        assert!(h.state().session.notices_since(mark).iter().any(|n| n.text.contains("without replacing the current selection")));
    }

    /// A WMS layer's answer comes in the drawing order (#808): drawn over Countries, its feature
    /// comes first, and with topmost replaces Switzerland; drawn under the map's layers, it comes
    /// after them, and topmost keeps Switzerland.
    #[test]
    fn a_wms_answer_takes_its_place_in_the_drawing_order() {
        let mut s = rustgis_engine::Session::new(rustgis_engine::sample::world_project());
        s.run("map.addTiles", &json!({"url": "https://wms.example.org/{z}/{x}/{y}.png", "name": "Over", "overlay": true})).unwrap();
        s.run("map.addTiles", &json!({"url": "https://base.example.org/{z}/{x}/{y}.png", "name": "Under"})).unwrap();
        let answer = |layer: &str| json!({"layer": layer, "tileLayer": layer, "sourceLayer": null, "attributes": {"name": "Bern"}});
        let shown = |v: &Value| -> Vec<String> {
            v["results"].as_array().unwrap().iter().map(|r| r["tileLayer"].as_str().or(r["layer"].as_str()).unwrap().to_string()).collect()
        };
        for (mode, over, under) in
            [("topmost", vec!["Over"], vec!["Countries"]), ("visible", vec!["Over", "Countries"], vec!["Countries", "Under"])]
        {
            s.run("map.popupMode", &json!({"mode": mode})).unwrap();
            let info = s.run("identify", &json!({"lon": 8.6, "lat": 46.65, "tolerancePx": 0, "mode": mode})).unwrap();
            assert_eq!(info["layer"], "Countries", "{mode}");
            let v = with_answers(s.map(), &info, vec![answer("Over")]).unwrap();
            assert_eq!(shown(&v), over, "{mode}: drawn over");
            assert_eq!(v["layer"], over[0], "{mode}");
            let v = with_answers(s.map(), &info, vec![answer("Under")]).unwrap();
            assert_eq!(shown(&v), under, "{mode}: drawn under");
        }
        // Hidden since it answered (and took Switzerland's place): its result goes, and doesn't
        // keep out a later answer from a layer drawn under it.
        s.run("map.popupMode", &json!({"mode": "topmost"})).unwrap();
        let info = s.run("identify", &json!({"lon": 8.6, "lat": 46.65, "tolerancePx": 0})).unwrap();
        let over = with_answers(s.map(), &info, vec![answer("Over")]).unwrap();
        s.map_mut().tiles.iter_mut().filter(|t| t.name == "Over").for_each(|t| t.visible = false);
        let v = with_answers(s.map(), &over, vec![answer("Under")]).unwrap();
        assert_eq!(shown(&v), ["Under"], "hidden");
        // And with visible, which keeps everything, it isn't shown.
        s.map_mut().tiles.iter_mut().filter(|t| t.name == "Over").for_each(|t| t.visible = true);
        s.run("map.popupMode", &json!({"mode": "visible"})).unwrap();
        let info = s.run("identify", &json!({"lon": 8.6, "lat": 46.65, "tolerancePx": 0})).unwrap();
        let over = with_answers(s.map(), &info, vec![answer("Over")]).unwrap();
        s.map_mut().tiles.iter_mut().filter(|t| t.name == "Over").for_each(|t| t.visible = false);
        let v = with_answers(s.map(), &over, vec![answer("Under")]).unwrap();
        assert_eq!(shown(&v), ["Countries", "Under"], "hidden, visible");
        // Hidden with its result in the pop-up and no answer to come: the result goes at once.
        s.map_mut().tiles.iter_mut().filter(|t| t.name == "Over").for_each(|t| t.visible = true);
        let (map, opened) = (s.project.active_map, s.opened);
        let mut app = RustGisApp::new(s);
        let mut popup = Popup::new(over, Coord::new(8.6, 46.65), map, opened);
        popup.index = 1;
        app.map.popup = Some(popup);
        app.map.popup_rev = app.session.revision.wrapping_add(1);
        follow_popup(&mut app);
        assert_eq!(shown(&app.map.popup.as_ref().unwrap().info), ["Over", "Countries"], "drawn, in the pop-up");
        app.session.map_mut().tiles.iter_mut().filter(|t| t.name == "Over").for_each(|t| t.visible = false);
        app.map.popup_rev = app.session.revision.wrapping_add(1);
        follow_popup(&mut app);
        let popup = app.map.popup.as_ref().unwrap();
        assert_eq!((shown(&popup.info), popup.index), (vec!["Countries".to_string()], 0), "hidden, in the pop-up");
    }

    /// A click whose pop-up shows a raster's pixel first, drawn over a polygon, or a tile layer's
    /// feature first, selects nothing (#2488): an earlier selection doesn't stay under it, as
    /// browsing the pop-up to either clears it; a feature shown first is selected.
    #[test]
    fn a_click_showing_a_pixel_or_tile_feature_first_leaves_nothing_selected() {
        let s = rustgis_engine::Session::new(rustgis_engine::sample::world_project());
        let mut app = RustGisApp::new(s);
        let countries = app.session.map().layer_by_name("Countries").map(|l| l.id).unwrap();
        let feature = json!({"layer": "Countries", "layerId": countries, "row": 3, "fid": 3, "attributes": {}});
        select_first_found(&mut app, &feature);
        assert_eq!(app.session.map().selection_count(), 1);
        let pixel = json!({"layer": "scene", "layerId": 999, "raster": true, "attributes": {"Band 1": "7"},
            "results": [{"layer": "scene", "layerId": 999, "raster": true, "attributes": {"Band 1": "7"}}, feature]});
        select_first_found(&mut app, &pixel);
        assert_eq!(app.session.map().selection_count(), 0);
        // A vector tile layer's feature shown first (it has no row in a map layer) clears it too.
        select_first_found(&mut app, &feature);
        assert_eq!(app.session.map().selection_count(), 1);
        let tile = json!({"layer": "Roads", "tileLayer": "Roads", "sourceLayer": "roads", "attributes": {"name": "Main"},
            "results": [{"layer": "Roads", "tileLayer": "Roads", "sourceLayer": "roads", "attributes": {"name": "Main"}}, feature]});
        select_first_found(&mut app, &tile);
        assert_eq!(app.session.map().selection_count(), 0);
    }

    /// A WMS layer's answer takes its place by the depth priority too, as identify ranks the
    /// features (#2488): Countries, with a higher priority, is drawn over the WMS layer and stays
    /// first.
    #[test]
    fn a_wms_answer_goes_under_a_layer_of_higher_priority() {
        let mut s = rustgis_engine::Session::new(rustgis_engine::sample::world_project());
        s.run("map.addTiles", &json!({"url": "https://wms.example.org/{z}/{x}/{y}.png", "name": "Over", "overlay": true})).unwrap();
        s.run("layer.priority", &json!({"layer": "Countries", "value": 1})).unwrap();
        let answer = json!({"layer": "Over", "tileLayer": "Over", "sourceLayer": null, "attributes": {"name": "Bern"}});
        s.run("map.popupMode", &json!({"mode": "visible"})).unwrap();
        let info = s.run("identify", &json!({"lon": 8.6, "lat": 46.65, "tolerancePx": 0})).unwrap();
        assert_eq!(info["layer"], "Countries");
        let v = with_answers(s.map(), &info, vec![answer]).unwrap();
        let shown: Vec<&str> =
            v["results"].as_array().unwrap().iter().map(|r| r["tileLayer"].as_str().or(r["layer"].as_str()).unwrap()).collect();
        assert_eq!(shown, ["Countries", "Over"]);
        assert_eq!(v["layer"], "Countries");
    }

    fn selection_harness() -> egui_kittest::Harness<'static, RustGisApp> {
        selection_harness_of(vec2(1400.0, 860.0))
    }

    fn selection_harness_of(size: egui::Vec2) -> egui_kittest::Harness<'static, RustGisApp> {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.run("layer.template", json!({"template": "points", "name": "Points"})).unwrap();
        for point in [[0.5, 0.5], [2.0, 2.0], [2.5, 0.5], [4.0, 4.0]] {
            app.run("edit.addFeature", json!({"layer": "Points", "geometry": {"type": "Point", "coordinates": point}})).unwrap();
        }
        app.run("select.clear", Value::Null).unwrap();
        let mut h = egui_kittest::Harness::builder().with_size(size).with_step_dt(0.016).with_max_steps(10_000).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.step();
        h.state_mut().run("map.zoomToExtent", json!({"extent": [-1, -1, 5, 5]})).unwrap();
        for _ in 0..5 {
            h.step();
        }
        assert!(h.state().map.view_rect.is_some());
        h
    }

    fn selection_screen(h: &egui_kittest::Harness<'_, RustGisApp>, point: [f64; 2]) -> Pos2 {
        lonlat_to_screen(h.state(), h.state().map.view_rect.unwrap().0, Coord::new(point[0], point[1])).unwrap()
    }

    fn selection_pointer(h: &mut egui_kittest::Harness<'_, RustGisApp>, at: Pos2, pressed: Option<bool>, modifiers: egui::Modifiers) {
        h.event(egui::Event::ModifiersChanged(modifiers));
        h.event(egui::Event::PointerMoved(at));
        if let Some(pressed) = pressed {
            h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers });
        }
        h.step();
    }

    fn selection_click(h: &mut egui_kittest::Harness<'_, RustGisApp>, point: [f64; 2]) {
        let at = selection_screen(h, point);
        selection_pointer(h, at, Some(true), egui::Modifiers::NONE);
        selection_pointer(h, at, Some(false), egui::Modifiers::NONE);
    }

    fn selection_rows(h: &egui_kittest::Harness<'_, RustGisApp>) -> Vec<usize> {
        h.state().session.map().layer_by_name("Points").unwrap().selection.clone()
    }

    /// #5850: a dialog opened after the feature pop-up is drawn over it.
    #[test]
    fn a_dialog_opened_after_the_pop_up_covers_it() {
        use egui_kittest::kittest::Queryable;
        let mut h = selection_harness();
        let dialog = egui::Id::unique(("dialog", "goToXY"));
        // Twice over, as a dialog opened before keeps its place among egui's windows.
        for round in 0..2 {
            h.state_mut().run("ui.identify", json!({"lon": 2.0, "lat": 2.0})).unwrap();
            for _ in 0..4 {
                h.step();
            }
            let close = h.get_by_label("×").rect().center();
            let pop_up = h.ctx.layer_id_at(close).expect("the pop-up");
            h.state_mut().dialogs.open = Some("goToXY");
            for _ in 0..4 {
                h.step();
            }
            let areas = |id| h.ctx.memory(|m| m.area_rect(id)).expect("shown");
            let both = areas(pop_up.id).intersect(areas(dialog));
            assert!(both.is_positive(), "round {round}: they overlap");
            assert_eq!(h.ctx.layer_id_at(both.center()).map(|l| l.id), Some(dialog), "round {round}");
            h.state_mut().dialogs.open = None;
            h.state_mut().map.popup = None;
            for _ in 0..4 {
                h.step();
            }
        }
    }

    /// #5850, the other way round: a pop-up opened beside a dialog goes under it, and a click
    /// on the pop-up still brings it forward.
    #[test]
    fn a_pop_up_opened_while_a_dialog_is_up_goes_under_it() {
        use egui_kittest::kittest::Queryable;
        let mut h = selection_harness();
        let dialog = egui::Id::unique(("dialog", "goToXY"));
        h.state_mut().dialogs.open = Some("goToXY");
        for _ in 0..4 {
            h.step();
        }
        h.state_mut().run("ui.identify", json!({"lon": 2.0, "lat": 2.0})).unwrap();
        for _ in 0..6 {
            h.step();
        }
        let close = h.get_all_by_label("×").map(|n| n.rect().center()).collect::<Vec<_>>();
        let areas = |h: &egui_kittest::Harness<'_, RustGisApp>, id| h.ctx.memory(|m| m.area_rect(id)).expect("shown");
        let pop_up = close
            .iter()
            .filter_map(|at| h.ctx.layer_id_at(*at))
            .find(|l| l.id != dialog)
            .expect("the pop-up's close button clear of the dialog");
        let both = areas(&h, pop_up.id).intersect(areas(&h, dialog));
        assert!(both.is_positive(), "they overlap");
        assert_eq!(h.ctx.layer_id_at(both.center()).map(|l| l.id), Some(dialog));
        // A click on a part of the pop-up the dialog doesn't cover.
        let rect = areas(&h, pop_up.id);
        let clear = pos2(rect.center().x, rect.max.y - 4.0);
        assert!(!areas(&h, dialog).contains(clear), "{clear:?}");
        selection_pointer(&mut h, clear, Some(true), egui::Modifiers::NONE);
        selection_pointer(&mut h, clear, Some(false), egui::Modifiers::NONE);
        h.step();
        assert_eq!(h.ctx.layer_id_at(both.center()), Some(pop_up), "clicked, it comes forward and stays");
    }

    /// #5376: Escape in a text box is the box's: the outline being drawn on the map stays.
    #[test]
    fn escape_in_a_text_box_leaves_the_outline_being_drawn() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut h = selection_harness();
        h.state_mut().run("tool.set", json!({"tool": "selectPolygon"})).unwrap();
        h.step();
        for point in [[0., 0.], [3., 0.], [3., 3.]] {
            selection_click(&mut h, point);
        }
        assert_eq!(h.state().map.sketch_len(), 3);
        h.get_by_role_and_label(Role::TextInput, "Search the map").focus();
        h.step();
        h.event(egui::Event::Text("par".into()));
        h.step();
        h.key_press(egui::Key::Escape);
        h.step();
        assert_eq!(h.state().map.sketch_len(), 3, "the box's Escape");
        h.step();
        h.key_press(egui::Key::Escape);
        h.step();
        assert_eq!(h.state().map.sketch_len(), 0, "outside the box, Escape still drops the outline");

        // A click on the map takes the focus from the box, so Escape is the map's again.
        // That Escape also went back to Pan.
        h.step();
        h.state_mut().run("tool.set", json!({"tool": "selectPolygon"})).unwrap();
        h.step();
        selection_click(&mut h, [0., 0.]);
        assert_eq!(h.state().map.sketch_len(), 1);
        h.get_by_role_and_label(Role::TextInput, "Search the map").focus();
        h.step();
        selection_click(&mut h, [3., 0.]);
        assert_eq!(h.state().map.sketch_len(), 2);
        h.key_press(egui::Key::Escape);
        h.step();
        assert_eq!(h.state().map.sketch_len(), 0, "after a click on the map");
    }

    /// A drag under way keeps its Escape, whatever has the focus: letting go must select nothing.
    #[test]
    fn escape_drops_a_selection_drag_while_a_text_box_has_the_focus() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut h = selection_harness();
        h.state_mut().run("tool.set", json!({"tool": "selectLasso"})).unwrap();
        h.step();
        let from = selection_screen(&h, [0., 0.]);
        selection_pointer(&mut h, from, Some(true), egui::Modifiers::NONE);
        for point in [[3., 0.], [3., 3.], [0., 3.]] {
            let at = selection_screen(&h, point);
            selection_pointer(&mut h, at, None, egui::Modifiers::NONE);
        }
        assert!(h.state().map.drag.is_some());
        h.get_by_role_and_label(Role::TextInput, "Search the map").focus();
        h.step();
        h.key_press(egui::Key::Escape);
        h.step();
        assert!(h.state().map.drag.is_none(), "Escape drops the drag");
        let at = selection_screen(&h, [0., 3.]);
        selection_pointer(&mut h, at, Some(false), egui::Modifiers::NONE);
        h.step();
        assert!(selection_rows(&h).is_empty(), "{:?}", selection_rows(&h));
    }

    /// The dialogs with windows of their own are raised over a new pop-up too (#5850).
    #[test]
    fn a_pop_up_goes_under_the_dialogs_with_windows_of_their_own() {
        for (which, window) in [("calculateGeometry", "geometry_calculator_compact"), ("publicationWizard", "publication_wizard")] {
            let mut h = selection_harness();
            let window = egui::Id::unique(window);
            h.state_mut().run("ui.dialog", json!({"name": which})).unwrap();
            for _ in 0..4 {
                h.step();
            }
            assert_eq!(h.state().dialogs.open, Some(which), "{which} stays open");
            h.state_mut().run("ui.identify", json!({"lon": 2.0, "lat": 2.0})).unwrap();
            for _ in 0..6 {
                h.step();
            }
            let layers: Vec<_> = h.ctx.memory(|m| m.layer_ids().collect());
            let at = |id: egui::Id| layers.iter().position(|l| l.id == id);
            let pop_up = layers.iter().rposition(|l| l.id == egui::Id::unique(("identify_popup", ("Points", "<Null>", 2usize))));
            let dialog = at(window).unwrap_or_else(|| panic!("{which}: no window"));
            assert!(pop_up.expect("the pop-up") < dialog, "{which}: {layers:?}");
        }
    }

    /// Stepping to another result makes another area of the same pop-up: it stays on the side of
    /// the dialog the pop-up was on.
    #[test]
    fn a_pop_up_keeps_its_side_of_a_dialog_from_result_to_result() {
        let mut h = selection_harness();
        let dialog = egui::LayerId::new(egui::Order::Middle, egui::Id::unique(("dialog", "goToXY")));
        h.state_mut().dialogs.open = Some("goToXY");
        let result = |name: &str| json!({"layer": name, "attributes": {"name": name}});
        let info = json!({"results": [result("One"), result("Two"), result("Three")]});
        let (map, opened) = (h.state().session.project.active_map, h.state().session.opened);
        h.state_mut().map.popup = Some(Popup::new(info, Coord::new(2.0, 2.0), map, opened));
        // Whether the pop-up, showing result `index`, is over the dialog.
        let over = |h: &mut egui_kittest::Harness<'_, RustGisApp>, index: usize, layer: &str| {
            h.state_mut().map.popup.as_mut().unwrap().index = index;
            for _ in 0..5 {
                h.step();
            }
            let layers: Vec<_> = h.ctx.memory(|m| m.layer_ids().collect());
            let shown = h.state().map.popup.as_ref().unwrap().area.expect("drawn");
            let at = |id| layers.iter().position(|l| l.id == id).unwrap_or_else(|| panic!("{layer}: {layers:?}"));
            at(shown) > at(dialog.id)
        };
        assert!(!over(&mut h, 0, "One"), "opened beside the dialog");
        assert!(!over(&mut h, 1, "Two"), "still under it");
        let shown = h.state().map.popup.as_ref().unwrap().area.unwrap();
        h.ctx.move_to_top(egui::LayerId::new(egui::Order::Middle, shown));
        h.step();
        assert!(over(&mut h, 2, "Three"), "brought forward, it stays there");
    }

    #[test]
    fn annotation_points_draw_select_reclassify_and_round_trip() {
        use egui_kittest::kittest::Queryable;
        let mut h = selection_harness();
        h.state_mut().run("ui.pane.annotation", Value::Null).unwrap();
        h.state_mut().run("ui.annotationLayer", json!({"layer":"Points"})).unwrap();
        h.state_mut().run("ui.annotationCreateClassField", Value::Null).unwrap();
        h.state_mut().run("ui.annotationClass", json!({"value":"shrub"})).unwrap();
        h.state_mut().run("ui.annotationClass", json!({"value":"tree"})).unwrap();
        h.state_mut().run("map.zoomToExtent", json!({"extent":[-1,-1,5,5]})).unwrap();
        for _ in 0..6 {
            h.step();
        }
        assert!(h.query_by_label("Rotated Box").is_none());
        h.get_by_label("Point").click();
        h.step();
        assert_eq!(h.state().session.tool, Tool::CreatePoint);
        let depth = h.state().session.undo_depth();
        selection_click(&mut h, [1., 1.]);
        selection_click(&mut h, [3., 3.]);
        assert_eq!(h.state().session.undo_depth(), depth + 2);
        h.state_mut().run("tool.set", json!({"tool":"select"})).unwrap();
        selection_click(&mut h, [1., 1.]);
        assert_eq!(selection_rows(&h), [4]);
        let geojson = |app: &RustGisApp| rustgis_engine::data::io::to_geojson(&app.session.map().layer_by_name("Points").unwrap().dataset);
        let before = geojson(h.state());
        let at = selection_screen(&h, [1., 1.]);
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            h.step();
        }
        h.run();
        assert!(h.query_by_label("Convert to Shape…").is_none());
        h.get_by_label("Change class").click();
        h.run();
        h.get_by_role_and_label(egui::accesskit::Role::RadioButton, "shrub").click();
        h.run();
        assert_eq!(crate::annotation_classes::drawing_attributes(h.state()).unwrap(), json!({"class":"tree"}));
        let after = geojson(h.state());
        assert_eq!(after["features"][4]["geometry"], before["features"][4]["geometry"]);
        assert_eq!(after["features"][4]["properties"]["class"], "shrub");
        assert_eq!(after["features"][5]["properties"]["class"], "tree");
        h.state_mut().run("edit.undo", Value::Null).unwrap();
        assert_eq!(geojson(h.state()), before);
        h.state_mut().run("edit.redo", Value::Null).unwrap();
        assert_eq!(geojson(h.state()), after);
        let (loaded, _) = rustgis_engine::data::io::read_geojson(&after.to_string(), "Reopened").unwrap();
        assert_eq!(rustgis_engine::data::io::to_geojson(&loaded)["features"], after["features"]);
        h.state_mut().run("layer.template", json!({"template":"polygons","name":"Areas"})).unwrap();
        h.state_mut().run("tool.set", json!({"tool":"createPolygon"})).unwrap();
        h.state_mut().run("ui.annotationLayer", json!({"layer":"Points"})).unwrap();
        assert_eq!(h.state().session.tool, Tool::Select);
    }

    #[test]
    fn annotation_polygon_freezes_class_and_cancels_on_target_change() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        for name in ["First", "Second"] {
            app.run("layer.template", json!({"template":"polygons","name":name})).unwrap();
        }
        app.run("ui.pane.annotation", Value::Null).unwrap();
        app.run("ui.annotationLayer", json!({"layer":"First"})).unwrap();
        app.run("ui.annotationCreateClassField", Value::Null).unwrap();
        app.run("ui.annotationClass", json!({"value":"forest"})).unwrap();
        app.run("tool.set", json!({"tool":"createPolygon"})).unwrap();
        let triangle = |app: &mut RustGisApp| {
            for (x, y) in [(0., 0.), (2., 0.), (1., 2.)] {
                add_vertex(app, Tool::CreatePolygon, Coord::new(x, y));
            }
        };
        triangle(&mut app);
        app.run("ui.annotationClass", json!({"value":"lake"})).unwrap();
        let depth = app.session.undo_depth();
        finish_sketch(&mut app);
        assert_eq!(app.session.undo_depth(), depth + 1);
        let features = |app: &RustGisApp, name: &str| {
            rustgis_engine::data::io::to_geojson(&app.session.map().layer_by_name(name).unwrap().dataset)["features"].clone()
        };
        let saved = features(&app, "First");
        assert_eq!(saved[0]["properties"]["class"], "forest");
        assert_eq!(saved[0]["geometry"]["type"], "Polygon");
        triangle(&mut app);
        app.map.cancel_sketch();
        finish_sketch(&mut app);
        assert_eq!(app.session.undo_depth(), depth + 1);
        triangle(&mut app);
        app.run("ui.annotationLayer", json!({"layer":"Second"})).unwrap();
        assert!(app.map.sketch.is_empty());
        app.run("ui.annotationLayer", json!({"layer":"First"})).unwrap();
        finish_sketch(&mut app);
        assert_eq!(features(&app, "First"), saved);
        assert_eq!(features(&app, "Second"), json!([]));

        app.run("ui.annotationClass", json!({"value":"forest"})).unwrap();
        triangle(&mut app);
        app.run("edit.deleteField", json!({"field":"class"})).unwrap();
        let depth = app.session.undo_depth();
        finish_sketch(&mut app);
        assert_eq!(app.session.undo_depth(), depth);
        assert_eq!(features(&app, "First").as_array().unwrap().len(), 1);
    }

    #[test]
    fn annotation_reports_edit_sketch_handoff_and_editing_disabled() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.run("layer.template", json!({"template":"polygons","name":"Areas"})).unwrap();
        app.run("tool.set", json!({"tool":"createPolygon"})).unwrap();
        add_vertex(&mut app, Tool::CreatePolygon, Coord::new(0., 0.));
        app.run("ui.pane.annotation", Value::Null).unwrap();
        app.run("ui.annotationCreateClassField", Value::Null).unwrap();
        app.run("ui.annotationClass", json!({"value":"lake"})).unwrap();
        add_vertex(&mut app, Tool::CreatePolygon, Coord::new(1., 0.));
        add_vertex(&mut app, Tool::CreatePolygon, Coord::new(0., 1.));
        let mark = app.session.notice_mark();
        finish_sketch(&mut app);
        assert!(app.session.notices_since(mark).iter().any(|n| n.text.contains("started in Edit")));
        let data = &app.session.map().layer_by_name("Areas").unwrap().dataset;
        assert_eq!(data.features.len(), 1);
        assert!(data.value(0, data.field_index("class").unwrap()).is_null());
        add_vertex(&mut app, Tool::CreatePolygon, Coord::new(0., 0.));
        let mark = app.session.notice_mark();
        app.run("edit.enable", json!({"on":false})).unwrap();
        assert!(app.map.sketch.is_empty());
        assert!(app.session.notices_since(mark).iter().any(|n| n.text.contains("Editing was turned off")));
    }

    /// #5794: the pointer over a mark of the Georeference table emphasises its row, a click on it selects the row (and stays
    /// when the pointer leaves, or a click lands on nothing), and a click on another mark takes the selection.
    #[test]
    fn hovering_and_clicking_a_georeference_mark_emphasises_its_row() {
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let mut h = selection_harness();
        let gt = GeoTransform { origin_x: -1.0, origin_y: 5.0, pixel_width: 0.1, pixel_height: -0.1 };
        let r = Raster::new("scan", 60, 60, vec![vec![0.0; 3600]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let id = h.state_mut().session.map_mut().add_raster("scan", rustgis_engine::map::RasterLayer::from_path(r, "x.tif"));
        h.state_mut().run_ui("ui.georeference", &json!({"layer": id})).unwrap();
        h.state_mut().workflow.georef.push((true, ["20".into(), "30".into(), "1".into(), "2".into()]));
        h.state_mut().workflow.georef.push((true, ["40".into(), "30".into(), "3".into(), "2".into()]));
        for _ in 0..6 {
            h.step();
        }
        let rect = h.state().map.view_rect.unwrap().0;
        let screen = |h: &egui_kittest::Harness<'_, RustGisApp>, c| lonlat_to_screen(h.state(), rect, c).unwrap();
        let (first, second) = (screen(&h, Coord::new(1.05, 1.95)), screen(&h, Coord::new(3.05, 1.95)));
        let nothing = screen(&h, Coord::new(2.05, 3.9));
        let primary = egui::PointerButton::Primary;
        let emphasis = |h: &egui_kittest::Harness<'_, RustGisApp>| crate::analysispane::georef_emphasis(h.state());
        assert!(emphasis(&h).is_empty());
        h.event(egui::Event::PointerMoved(first));
        h.step();
        assert_eq!(emphasis(&h), [0], "the pointer over a mark");
        h.event(egui::Event::PointerMoved(nothing));
        h.step();
        assert!(emphasis(&h).is_empty(), "and off it");
        let click = |h: &mut egui_kittest::Harness<'_, RustGisApp>, at: egui::Pos2| {
            h.event(egui::Event::PointerMoved(at));
            h.event(egui::Event::PointerButton { pos: at, button: primary, pressed: true, modifiers: egui::Modifiers::NONE });
            h.step();
            h.event(egui::Event::PointerButton { pos: at, button: primary, pressed: false, modifiers: egui::Modifiers::NONE });
            h.step();
        };
        click(&mut h, first);
        h.event(egui::Event::PointerMoved(nothing));
        h.step();
        assert_eq!(emphasis(&h), [0], "a click on a mark selects its row, and it stays when the pointer leaves");
        click(&mut h, nothing);
        assert_eq!(emphasis(&h), [0], "a click on the empty map keeps it");
        click(&mut h, second);
        h.event(egui::Event::PointerMoved(nothing));
        h.step();
        assert_eq!(emphasis(&h), [1], "another mark takes it");
        // A right-button drag turns or pans the map: the hover ring of the mark it started on goes (the selection stays).
        h.event(egui::Event::PointerMoved(first));
        h.step();
        assert_eq!(emphasis(&h), [0, 1]);
        let secondary = egui::PointerButton::Secondary;
        h.event(egui::Event::PointerButton { pos: first, button: secondary, pressed: true, modifiers: egui::Modifiers::NONE });
        h.step();
        h.event(egui::Event::PointerMoved(first + vec2(30., -10.)));
        h.step();
        h.event(egui::Event::PointerMoved(first + vec2(60., -20.)));
        h.step();
        assert_eq!(emphasis(&h), [1], "no hover ring while the map is dragged");
    }

    /// #5876: with Move Scan on, a drag on the scan moves it, a drag on a corner scales it from the opposite one, Esc drops a drag
    /// and Undo takes a move back; a drag off the scan pans the map as before. Each move is one `raster.moveScan`.
    #[test]
    fn move_scan_drags_the_scan_and_its_corners() {
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let mut h = selection_harness();
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.025, pixel_height: -0.05 };
        let mut r = Raster::new("page", 40, 20, vec![vec![0.0; 800]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        r.georeferenced = false;
        r.place([0.0, 0.0, 4.0, 2.0]).unwrap();
        let mut layer = rustgis_engine::map::RasterLayer::from_path(r, "page.tif");
        layer.placement = Some([0.0, 0.0, 4.0, 2.0]);
        let id = h.state_mut().session.map_mut().add_raster("page", layer);
        // The Explore tool pans with a drag (the harness starts on a selection tool); choosing a tool ends Move Scan.
        h.state_mut().run("tool.set", json!({"tool": "explore"})).unwrap();
        h.state_mut().run_ui("ui.georeference", &json!({"layer": id})).unwrap();
        crate::analysispane::georef_toggle_move(h.state_mut());
        for _ in 0..6 {
            h.step();
        }
        let rect = h.state().map.view_rect.unwrap().0;
        let screen = |h: &egui_kittest::Harness<'_, RustGisApp>, c| lonlat_to_screen(h.state(), rect, c).unwrap();
        let placement = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            h.state().session.map().layer(id).unwrap().raster.as_ref().unwrap().placement.unwrap()
        };
        let primary = egui::PointerButton::Primary;
        let press = |h: &mut egui_kittest::Harness<'_, RustGisApp>, at: egui::Pos2| {
            h.event(egui::Event::PointerMoved(at));
            h.event(egui::Event::PointerButton { pos: at, button: primary, pressed: true, modifiers: egui::Modifiers::NONE });
            h.step();
        };
        let release = |h: &mut egui_kittest::Harness<'_, RustGisApp>, at: egui::Pos2| {
            h.event(egui::Event::PointerMoved(at));
            h.step();
            h.event(egui::Event::PointerButton { pos: at, button: primary, pressed: false, modifiers: egui::Modifiers::NONE });
            h.step();
        };
        let drag = |h: &mut egui_kittest::Harness<'_, RustGisApp>, from: egui::Pos2, to: egui::Pos2| {
            press(h, from);
            h.event(egui::Event::PointerMoved(from + (to - from) * 0.5));
            h.step();
            release(h, to);
        };
        let start = placement(&h);
        assert_eq!(start, [0.0, 0.0, 4.0, 2.0]);

        // The scan, grabbed by its middle, follows the pointer on the screen: each corner moves by what the pointer did.
        let corners_on_screen = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            let b = placement(h);
            crate::georefscan::corners(b).map(|c| screen(h, c))
        };
        let before = corners_on_screen(&h);
        let (from, to) = (screen(&h, Coord::new(2.0, 1.0)), screen(&h, Coord::new(2.0, 1.0)) + vec2(60.0, -30.0));
        drag(&mut h, from, to);
        let moved = placement(&h);
        assert!(h.state().map.drag.is_none());
        for (was, now) in before.iter().zip(corners_on_screen(&h)) {
            assert!((now - (*was + (to - from))).length() < 1.0, "{was:?} -> {now:?}");
        }
        assert_eq!(h.state().workflow.error, None);

        // Its north-east corner, pulled out, scales it from the south-west corner, which stays, and keeps its look.
        let at = corners_on_screen(&h);
        drag(&mut h, at[2], at[2] + vec2(40.0, -20.0));
        let scaled = placement(&h);
        let now = corners_on_screen(&h);
        assert!((now[0] - at[0]).length() < 1.0, "the opposite corner stays: {:?} {:?}", at[0], now[0]);
        let (was, is) = ((at[2] - at[0]), (now[2] - now[0]));
        assert!(is.length() > was.length(), "{scaled:?}");
        assert!((is.x / is.y - was.x / was.y).abs() < 1e-3, "the shape is kept on the screen");

        // One Undo step per drag.
        h.state_mut().run("edit.undo", json!({})).unwrap();
        assert_eq!(placement(&h), moved);
        h.state_mut().run("edit.undo", json!({})).unwrap();
        assert_eq!(placement(&h), start);

        // The view changing under a drag (a wheel zoom) drops it: its corners were on another screen.
        let from = screen(&h, Coord::new(2.0, 1.0));
        press(&mut h, from);
        h.event(egui::Event::PointerMoved(from + vec2(10.0, 0.0)));
        h.step();
        assert!(matches!(h.state().map.drag, Some((_, DragKind::MoveScan { .. }))));
        h.state_mut().session.map_mut().camera.res *= 0.5;
        h.step();
        assert!(h.state().map.drag.is_none(), "the view changed");
        release(&mut h, from + vec2(10.0, 0.0));
        assert_eq!(placement(&h), start, "nothing was laid anywhere");
        assert!(crate::analysispane::georef_move_active(h.state()).is_some(), "the mode stays");
        h.state_mut().session.map_mut().camera.res *= 2.0;
        h.step();

        // Esc drops a drag under way: nothing is written when the button comes up.
        let from = screen(&h, Coord::new(2.0, 1.0));
        press(&mut h, from);
        h.event(egui::Event::PointerMoved(from + vec2(50.0, 0.0)));
        h.step();
        assert!(matches!(h.state().map.drag, Some((_, DragKind::MoveScan { .. }))));
        h.event(egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
        assert!(h.state().map.drag.is_none(), "Esc drops the drag");
        release(&mut h, from + vec2(50.0, 0.0));
        assert_eq!(placement(&h), start);
        // Esc is the Explore tool's key too, so it ends Move Scan with the drag.
        assert!(crate::analysispane::georef_move_active(h.state()).is_none());
        crate::analysispane::georef_toggle_move(h.state_mut());
        h.step();

        // A drag off the scan pans the map and leaves the scan where it is.
        let center = h.state().session.map().camera.center;
        let off = screen(&h, Coord::new(-0.6, 3.5));
        drag(&mut h, off, off + vec2(40.0, 0.0));
        assert_ne!(h.state().session.map().camera.center, center, "the map pans");
        assert_eq!(placement(&h), start);

        // Turned off, a drag on the scan pans as well.
        crate::analysispane::georef_toggle_move(h.state_mut());
        assert!(crate::analysispane::georef_move_active(h.state()).is_none());
        let center = h.state().session.map().camera.center;
        let on = screen(&h, Coord::new(2.0, 1.0));
        drag(&mut h, on, on + vec2(40.0, 0.0));
        assert_ne!(h.state().session.map().camera.center, center);
        assert_eq!(placement(&h), start);
    }

    /// #5932: with Move Scan on, the handle above the scan turns it about its centre (Shift to a multiple of 15°), the turn is made
    /// from the file on a thread of its own and lands as one Undo step, Esc drops a turn under way, and a drag of the turned scan
    /// keeps its turn.
    #[test]
    fn move_scan_turns_the_scan_by_its_handle() {
        // Tall enough for the map to keep its room over the dock the control points take under it (#6340).
        let mut h = selection_harness_of(vec2(1400.0, 1300.0));
        let png = crate::georefscan::TEST_SCAN_PNG;
        h.state_mut().run("layer.addDataBytes", json!({"fileName": "plate.png", "data": png})).unwrap();
        let id = h.state().session.map().layer_by_name("plate").unwrap().id;
        h.state_mut().run("raster.moveScan", json!({"layer": id, "extent": [0.0, 0.0, 4.0, 4.0]})).unwrap();
        h.state_mut().run("tool.set", json!({"tool": "explore"})).unwrap();
        h.state_mut().run_ui("ui.georeference", &json!({"layer": id})).unwrap();
        crate::analysispane::georef_toggle_move(h.state_mut());
        for _ in 0..6 {
            h.step();
        }
        let rect = h.state().map.view_rect.unwrap().0;
        let raster = |h: &egui_kittest::Harness<'_, RustGisApp>| h.state().session.map().layer(id).unwrap().raster.clone().unwrap();
        let drawn = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            let r = raster(h);
            let quad = crate::georefscan::corners(r.placement.unwrap()).map(|c| lonlat_to_screen(h.state(), rect, c).unwrap());
            crate::georefscan::turned(quad, r.turn.unwrap_or(0.0))
        };
        let primary = egui::PointerButton::Primary;
        let drag = |h: &mut egui_kittest::Harness<'_, RustGisApp>, from: egui::Pos2, to: egui::Pos2, mods: egui::Modifiers| {
            h.event(egui::Event::PointerMoved(from));
            h.event(egui::Event::PointerButton { pos: from, button: primary, pressed: true, modifiers: egui::Modifiers::NONE });
            h.step();
            h.event(egui::Event::PointerMoved(from + (to - from) * 0.5));
            h.step();
            h.event_modifiers(egui::Event::PointerMoved(to), mods);
            h.step();
            h.event_modifiers(egui::Event::PointerButton { pos: to, button: primary, pressed: false, modifiers: mods }, mods);
            h.step();
        };
        let land = |h: &mut egui_kittest::Harness<'_, RustGisApp>, turn: Option<f64>| {
            for _ in 0..600 {
                h.step();
                if raster(h).turn == turn {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: the worker's completion is delivered by a real frame
            }
            panic!("the turn never landed: {:?} not {turn:?}", raster(h).turn);
        };
        let around = |c: egui::Pos2, degrees: f32| {
            let a = (degrees - 90.0).to_radians();
            c + vec2(a.cos(), a.sin()) * 120.0
        };
        let quad = drawn(&h);
        let centre = quad[0].lerp(quad[2], 0.5);
        let handle = crate::georefscan::turn_handle(quad).unwrap();
        // The handle taken to the right of the centre turns the scan a quarter turn clockwise, in its box.
        drag(&mut h, handle, around(centre, 90.0), egui::Modifiers::NONE);
        land(&mut h, Some(90.0));
        assert_eq!(h.state().workflow.error, None);
        assert_eq!(raster(&h).placement, Some([0.0, 0.0, 4.0, 4.0]), "the box it lies over is the same");
        // Turned again by the handle, now on its right: the angle goes on from there; Shift takes it to a multiple of 15°.
        let quad = drawn(&h);
        let handle = crate::georefscan::turn_handle(quad).unwrap();
        let centre = quad[0].lerp(quad[2], 0.5);
        let way = |at: egui::Pos2| (at - centre).angle().to_degrees();
        let target = around(centre, 90.0 + 40.0);
        drag(&mut h, handle, target, egui::Modifiers::SHIFT);
        land(&mut h, Some(135.0));
        assert_eq!(way(handle).round(), 0.0, "the handle was to the right of the centre");

        // Undo takes the second turn back, then the first.
        h.state_mut().run("edit.undo", json!({})).unwrap();
        assert_eq!(raster(&h).turn, Some(90.0));
        h.state_mut().run("edit.undo", json!({})).unwrap();
        assert_eq!(raster(&h).turn, None);

        // Esc drops a turn under way: nothing is written when the button comes up.
        let quad = drawn(&h);
        let (centre, handle) = (quad[0].lerp(quad[2], 0.5), crate::georefscan::turn_handle(quad).unwrap());
        h.event(egui::Event::PointerMoved(handle));
        h.event(egui::Event::PointerButton { pos: handle, button: primary, pressed: true, modifiers: egui::Modifiers::NONE });
        h.step();
        h.event(egui::Event::PointerMoved(around(centre, 60.0)));
        h.step();
        assert!(matches!(h.state().map.drag, Some((_, DragKind::MoveScan { grab: crate::georefscan::Grab::Turn, .. }))));
        h.event(egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
        assert!(h.state().map.drag.is_none(), "Esc drops the drag");
        h.event(egui::Event::PointerButton { pos: handle, button: primary, pressed: false, modifiers: egui::Modifiers::NONE });
        h.step();
        for _ in 0..30 {
            h.step();
        }
        assert_eq!(raster(&h).turn, None, "nothing was turned");

        // Shift held before the press still takes the handle (and snaps), not a zoom box. (Esc ended the mode: on again.)
        crate::analysispane::georef_toggle_move(h.state_mut());
        let quad = drawn(&h);
        let (centre, handle) = (quad[0].lerp(quad[2], 0.5), crate::georefscan::turn_handle(quad).unwrap());
        h.event(egui::Event::PointerMoved(handle));
        h.event_modifiers(
            egui::Event::PointerButton { pos: handle, button: primary, pressed: true, modifiers: egui::Modifiers::SHIFT },
            egui::Modifiers::SHIFT,
        );
        h.step();
        let to = around(centre, 62.0);
        h.event_modifiers(egui::Event::PointerMoved(to), egui::Modifiers::SHIFT);
        h.step();
        assert!(
            matches!(h.state().map.drag, Some((_, DragKind::MoveScan { grab: crate::georefscan::Grab::Turn, .. }))),
            "the handle turns the scan with Shift held"
        );
        h.event_modifiers(
            egui::Event::PointerButton { pos: to, button: primary, pressed: false, modifiers: egui::Modifiers::SHIFT },
            egui::Modifiers::SHIFT,
        );
        h.step();
        land(&mut h, Some(60.0));
    }

    /// #5876: only the primary button moves the scan: a drag with another button (Back, Forward) pans as before and never
    /// lays the scan anywhere.
    #[test]
    fn move_scan_ignores_a_drag_of_another_button() {
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let mut h = selection_harness();
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.025, pixel_height: -0.05 };
        let mut r = Raster::new("page", 40, 20, vec![vec![0.0; 800]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        r.georeferenced = false;
        r.place([0.0, 0.0, 4.0, 2.0]).unwrap();
        let mut layer = rustgis_engine::map::RasterLayer::from_path(r, "page.tif");
        layer.placement = Some([0.0, 0.0, 4.0, 2.0]);
        let id = h.state_mut().session.map_mut().add_raster("page", layer);
        h.state_mut().run("tool.set", json!({"tool": "explore"})).unwrap();
        h.state_mut().run_ui("ui.georeference", &json!({"layer": id})).unwrap();
        crate::analysispane::georef_toggle_move(h.state_mut());
        for _ in 0..6 {
            h.step();
        }
        let rect = h.state().map.view_rect.unwrap().0;
        let from = lonlat_to_screen(h.state(), rect, Coord::new(2.0, 1.0)).unwrap();
        let back = egui::PointerButton::Extra1;
        h.event(egui::Event::PointerMoved(from));
        h.event(egui::Event::PointerButton { pos: from, button: back, pressed: true, modifiers: egui::Modifiers::NONE });
        h.step();
        h.event(egui::Event::PointerMoved(from + vec2(30.0, 0.0)));
        h.step();
        h.event(egui::Event::PointerMoved(from + vec2(60.0, 0.0)));
        h.step();
        assert!(!matches!(h.state().map.drag, Some((_, DragKind::MoveScan { .. }))), "not a scan drag");
        h.event(egui::Event::PointerButton { pos: from + vec2(60.0, 0.0), button: back, pressed: false, modifiers: egui::Modifiers::NONE });
        h.step();
        let placed = h.state().session.map().layer(id).unwrap().raster.as_ref().unwrap().placement.unwrap();
        assert_eq!(placed, [0.0, 0.0, 4.0, 2.0], "nothing was laid anywhere");
    }

    /// #5493: an image mark of the Georeference table, grabbed and let go on another place of the scan, moves its row to
    /// the pixel there, and the map does not pan under that drag.
    #[test]
    fn dragging_a_georeference_image_mark_moves_its_row_and_not_the_map() {
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let mut h = selection_harness();
        let gt = GeoTransform { origin_x: -1.0, origin_y: 5.0, pixel_width: 0.1, pixel_height: -0.1 };
        let r = Raster::new("scan", 60, 60, vec![vec![0.0; 3600]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let id = h.state_mut().session.map_mut().add_raster("scan", rustgis_engine::map::RasterLayer::from_path(r, "x.tif"));
        h.state_mut().run_ui("ui.georeference", &json!({"layer": id})).unwrap();
        h.state_mut().workflow.georef.push((true, ["20".into(), "30".into(), "1".into(), "2".into()]));
        for _ in 0..6 {
            h.step();
        }
        let rect = h.state().map.view_rect.unwrap().0;
        let screen = |h: &egui_kittest::Harness<'_, RustGisApp>, c| lonlat_to_screen(h.state(), rect, c).unwrap();
        // Pixel (20, 30) is at (1.05, 1.95); pixel (40, 30) at (3.05, 1.95).
        let (from, to) = (screen(&h, Coord::new(1.05, 1.95)), screen(&h, Coord::new(3.05, 1.95)));
        let center = h.state().session.map().camera.center;
        let primary = egui::PointerButton::Primary;
        h.event(egui::Event::PointerMoved(from));
        h.event(egui::Event::PointerButton { pos: from, button: primary, pressed: true, modifiers: egui::Modifiers::NONE });
        h.step();
        h.event(egui::Event::PointerMoved(from + (to - from) * 0.5));
        h.step();
        h.event(egui::Event::PointerMoved(to));
        h.step();
        h.event(egui::Event::PointerButton { pos: to, button: primary, pressed: false, modifiers: egui::Modifiers::NONE });
        h.step();
        let cells = h.state().workflow.georef[0].1.clone();
        let (col, line): (f64, f64) = (cells[0].parse().unwrap(), cells[1].parse().unwrap());
        assert!((col - 40.0).abs() < 1.0 && (line - 30.0).abs() < 1.0, "{cells:?}");
        assert_eq!(h.state().session.map().camera.center, center, "the map stays");
        assert!(h.state().map.drag.is_none());
        // Esc drops a drag under way: the row stays and nothing follows the pointer.
        let kept = h.state().workflow.georef[0].1.clone();
        let from = screen(&h, Coord::new(3.05, 1.95));
        h.event(egui::Event::PointerMoved(from));
        h.event(egui::Event::PointerButton { pos: from, button: primary, pressed: true, modifiers: egui::Modifiers::NONE });
        h.step();
        h.event(egui::Event::PointerMoved(from + vec2(30.0, 0.0)));
        h.step();
        assert!(matches!(h.state().map.drag, Some((_, DragKind::GeorefMark { .. }))));
        h.event(egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
        assert!(h.state().map.drag.is_none(), "Esc drops the drag");
        h.event(egui::Event::PointerButton {
            pos: from + vec2(30.0, 0.0),
            button: primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
        assert_eq!(h.state().workflow.georef[0].1, kept, "and the release changes nothing");
        // The scan changing under a drag (an Undo of its fit makes it unfitted, or the reverse) ends the drag: the release
        // would write a place of another picture.
        let from = screen(&h, Coord::new(3.05, 1.95));
        h.event(egui::Event::PointerMoved(from));
        h.event(egui::Event::PointerButton { pos: from, button: primary, pressed: true, modifiers: egui::Modifiers::NONE });
        h.step();
        h.event(egui::Event::PointerMoved(from + vec2(30.0, 0.0)));
        h.step();
        assert!(matches!(h.state().map.drag, Some((_, DragKind::GeorefMark { .. }))));
        h.state_mut().session.map_mut().layers.iter_mut().find_map(|l| l.raster.as_mut()).unwrap().georef = Some(json!({}));
        h.step();
        assert!(h.state().map.drag.is_none(), "the scan changed under the drag");
        h.event(egui::Event::PointerButton {
            pos: from + vec2(30.0, 0.0),
            button: primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
        assert_eq!(h.state().workflow.georef[0].1, kept, "and the release changes nothing");
        // Another Apply on the same layer replaces its pixels and keeps its map, layer and fitted state: the drag ends all
        // the same.
        h.state_mut().session.map_mut().layers.iter_mut().find_map(|l| l.raster.as_mut()).unwrap().georef = None;
        h.step();
        let from = screen(&h, Coord::new(3.05, 1.95));
        h.event(egui::Event::PointerMoved(from));
        h.event(egui::Event::PointerButton { pos: from, button: primary, pressed: true, modifiers: egui::Modifiers::NONE });
        h.step();
        h.event(egui::Event::PointerMoved(from + vec2(30.0, 0.0)));
        h.step();
        assert!(matches!(h.state().map.drag, Some((_, DragKind::GeorefMark { .. }))), "the drag starts on the layer");
        let raster = h.state_mut().session.map_mut().layers.iter_mut().find_map(|l| l.raster.as_mut()).unwrap();
        raster.data =
            raster.preview_ok("test fixture").map(|d| rustgis_engine::data::raster::LayerPixels::new(std::sync::Arc::new((**d).clone())));
        h.step();
        assert!(h.state().map.drag.is_none(), "the pixels were replaced under the drag");
    }

    /// #5493: the map point (the square) of a row is dragged the same way, and its x and y follow it; the map stays.
    #[test]
    fn dragging_a_georeference_map_mark_moves_its_coordinates_and_not_the_map() {
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let mut h = selection_harness();
        let gt = GeoTransform { origin_x: -1.0, origin_y: 5.0, pixel_width: 0.1, pixel_height: -0.1 };
        let r = Raster::new("scan", 60, 60, vec![vec![0.0; 3600]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let id = h.state_mut().session.map_mut().add_raster("scan", rustgis_engine::map::RasterLayer::from_path(r, "x.tif"));
        h.state_mut().run_ui("ui.georeference", &json!({"layer": id})).unwrap();
        // The map point is far from the image point (pixel (20, 30) is at (1.05, 1.95)).
        h.state_mut().workflow.georef.push((true, ["20".into(), "30".into(), "-0.5".into(), "4.0".into()]));
        for _ in 0..6 {
            h.step();
        }
        let rect = h.state().map.view_rect.unwrap().0;
        let screen = |h: &egui_kittest::Harness<'_, RustGisApp>, c| lonlat_to_screen(h.state(), rect, c).unwrap();
        let (from, to) = (screen(&h, Coord::new(-0.5, 4.0)), screen(&h, Coord::new(2.0, 3.0)));
        let center = h.state().session.map().camera.center;
        let primary = egui::PointerButton::Primary;
        h.event(egui::Event::PointerMoved(from));
        h.event(egui::Event::PointerButton { pos: from, button: primary, pressed: true, modifiers: egui::Modifiers::NONE });
        h.step();
        h.event(egui::Event::PointerMoved(from + (to - from) * 0.5));
        h.step();
        assert!(matches!(h.state().map.drag, Some((_, DragKind::GeorefMark { map: true, .. }))));
        h.event(egui::Event::PointerMoved(to));
        h.step();
        h.event(egui::Event::PointerButton { pos: to, button: primary, pressed: false, modifiers: egui::Modifiers::NONE });
        h.step();
        let cells = h.state().workflow.georef[0].1.clone();
        let (x, y): (f64, f64) = (cells[2].parse().unwrap(), cells[3].parse().unwrap());
        assert!((x - 2.0).abs() < 0.05 && (y - 3.0).abs() < 0.05, "{cells:?}");
        assert_eq!((cells[0].as_str(), cells[1].as_str()), ("20", "30"), "its image point stays");
        assert_eq!(h.state().session.map().camera.center, center, "the map stays");
        assert!(h.state().map.drag.is_none());
    }

    #[test]
    fn annotation_navigation_pans_and_zooms_without_changing_viewing_angle() {
        let mut h = selection_harness();
        h.state_mut().run("layer.template", json!({"template":"polygons","name":"Annotations"})).unwrap();
        h.state_mut().run("edit.enable", json!({"on":true})).unwrap();
        h.state_mut().run("map.setBearing", json!({"bearing":17})).unwrap();
        h.state_mut().run("map.setPitch", json!({"pitch":12})).unwrap();
        h.state_mut().run("ui.pane.annotation", Value::Null).unwrap();
        assert_eq!(h.state().session.map().camera.pitch, 0.0);
        assert_eq!(h.state().session.map().camera.bearing, 17.0);
        let layers = serde_json::to_value(&h.state().session.map().layers).unwrap();
        let drag = |h: &mut egui_kittest::Harness<'_, RustGisApp>, button, modifiers| {
            for _ in 0..6 {
                h.step();
            }
            let start = h.state().map.view_rect.unwrap().0.center();
            h.event(egui::Event::ModifiersChanged(modifiers));
            h.event(egui::Event::PointerMoved(start));
            h.event(egui::Event::PointerButton { pos: start, button, pressed: true, modifiers });
            h.step();
            h.event(egui::Event::PointerMoved(start + vec2(40., -20.)));
            h.step();
            h.event(egui::Event::PointerButton { pos: start + vec2(40., -20.), button, pressed: false, modifiers });
            h.step();
        };
        // Every annotation mode uses the same right-drag pan. A retained shape tool
        // keeps this navigation even if the user closes the pane to inspect symbology.
        for tool in ["select", "circle", "rotatedBox"] {
            h.state_mut().run("tool.set", json!({"tool":tool})).unwrap();
            let center = h.state().session.map().camera.center;
            drag(&mut h, egui::PointerButton::Secondary, egui::Modifiers::NONE);
            assert_ne!(h.state().session.map().camera.center, center);
            assert_eq!(h.state().session.map().camera.pitch, 0.0);
            assert_eq!(h.state().session.map().camera.bearing, 17.0);
        }
        h.state_mut().run("tool.set", json!({"tool":"explore"})).unwrap();
        let center = h.state().session.map().camera.center;
        drag(&mut h, egui::PointerButton::Primary, egui::Modifiers::CTRL);
        assert_ne!(h.state().session.map().camera.center, center);
        assert_eq!(h.state().session.map().camera.pitch, 0.0);
        assert_eq!(h.state().session.map().camera.bearing, 17.0);
        let center = h.state().session.map().camera.center;
        let shift = egui::Modifiers::SHIFT;
        h.event(egui::Event::ModifiersChanged(shift));
        h.event(egui::Event::Key { key: egui::Key::ArrowUp, physical_key: None, pressed: true, repeat: false, modifiers: shift });
        h.step();
        h.event(egui::Event::Key { key: egui::Key::ArrowUp, physical_key: None, pressed: false, repeat: false, modifiers: shift });
        h.step();
        assert_ne!(h.state().session.map().camera.center, center);
        assert_eq!(h.state().session.map().camera.pitch, 0.0);
        let resolution = h.state().session.map().camera.res;
        h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
        h.event(egui::Event::Zoom(1.25));
        h.step();
        assert_ne!(h.state().session.map().camera.res, resolution, "zoom remains available");
        assert_eq!(serde_json::to_value(&h.state().session.map().layers).unwrap(), layers, "navigation never edits features");
        h.state_mut().run("ui.pane.annotation", Value::Null).unwrap();
        h.state_mut().run("tool.set", json!({"tool":"circle"})).unwrap();
        drag(&mut h, egui::PointerButton::Secondary, egui::Modifiers::NONE);
        assert_eq!(h.state().session.map().camera.pitch, 0.0);
        assert_eq!(h.state().session.map().camera.bearing, 17.0);
        h.state_mut().run("tool.set", json!({"tool":"explore"})).unwrap();
        drag(&mut h, egui::PointerButton::Secondary, egui::Modifiers::NONE);
        assert_ne!(h.state().session.map().camera.bearing, 17.0, "normal navigation returns outside annotation");
        assert_ne!(h.state().session.map().camera.pitch, 0.0);
    }

    #[test]
    fn annotation_space_click_leaves_text_graphics_unselected() {
        let mut h = selection_harness();
        let app = h.state_mut();
        let text = app.run("graphics.add", json!({"shape":"text","points":[[2.,2.]],"text":"Label"})).unwrap();
        let layer = text["layer"].as_u64().unwrap() as u32;
        app.run("ui.pane.annotation", Value::Null).unwrap();
        app.run("tool.set", json!({"tool":"select"})).unwrap();
        h.run_steps(3);
        let at = selection_screen(&h, [2., 2.]);
        h.key_down(egui::Key::Space);
        selection_pointer(&mut h, at, Some(true), egui::Modifiers::NONE);
        selection_pointer(&mut h, at, Some(false), egui::Modifiers::NONE);
        assert!(h.state().session.map().layer(layer).unwrap().selection.is_empty());
        h.key_up(egui::Key::Space);
        h.run_steps(32);
        selection_pointer(&mut h, at, Some(true), egui::Modifiers::NONE);
        selection_pointer(&mut h, at, Some(false), egui::Modifiers::NONE);
        assert_eq!(h.state().session.map().layer(layer).unwrap().selection, [0]);
    }

    #[test]
    fn annotation_selection_opens_shape_handles_instead_of_identify() {
        use egui_kittest::kittest::Queryable;
        let mut h = selection_harness();
        let app = h.state_mut();
        app.run("layer.template", json!({"template":"polygons","name":"Annotations"})).unwrap();
        app.run("edit.enable", json!({"on":true})).unwrap();
        app.run("edit.addBox", json!({"box":{"center":[111319.,-111325.],"width":50000.,"height":50000.,"angle":20.}})).unwrap();
        app.run("edit.addCircle", json!({"circle":{"center":[333958.,-111325.],"radius":25000.,"tolerance":100.}})).unwrap();
        app.run("edit.addFeature", json!({"geometry":{"type":"Polygon","coordinates":[[[0,3],[1,3],[1,4],[0,4],[0,3]]]}})).unwrap();
        app.run("tool.set", json!({"tool":"explore"})).unwrap();
        app.run("ui.pane.annotation", Value::Null).unwrap();
        assert_eq!(app.session.tool, Tool::Select, "Annotate starts with selection, not identify");
        let layer = app.session.active_layer.unwrap();
        let before = serde_json::to_value(&app.session.project).unwrap();
        for _ in 0..6 {
            h.step();
        }
        selection_click(&mut h, [1., 1.]);
        assert_eq!(h.state().session.tool, Tool::RotatedBox);
        assert_eq!(h.state().session.map().layer(layer).unwrap().selection, vec![0]);
        assert!(h.state().map.popup.is_none());
        selection_click(&mut h, [3., 1.]);
        assert_eq!(h.state().session.tool, Tool::Circle, "clicking another known shape changes its editor");
        assert_eq!(h.state().session.map().layer(layer).unwrap().selection, vec![1]);
        assert!(h.state().map.popup.is_none());
        h.state_mut().run("tool.set", json!({"tool":"explore"})).unwrap();
        selection_click(&mut h, [0.5, 3.5]);
        h.step();
        assert!(h.state().map.popup.is_none(), "Explore within Annotate also selects without a popup");
        assert_eq!(h.state().session.map().layer(layer).unwrap().selection, vec![2]);
        assert!(h.query_by_label("This is an ordinary polygon. To edit it as an exact shape, right-click it and choose Convert to Shape…; otherwise use Edit Vertices.").is_some());
        assert!(h.state().session.box_spec(layer, 2).is_none());
        assert!(h.state().session.circle_spec(layer, 2).is_none(), "plain polygons are never automatically converted");
        let mut after = serde_json::to_value(&h.state().session.project).unwrap();
        // Selection itself is saved, but no feature or construction is changed by a click.
        after["maps"][0]["layers"][0]["selection"] = before["maps"][0]["layers"][0]["selection"].clone();
        assert_eq!(after, before);
        let notices = h.state().session.notice_mark();
        selection_click(&mut h, [2.5, 0.5]);
        selection_click(&mut h, [4., 4.]);
        assert!(h.state().session.map().layer(layer).unwrap().selection.is_empty(), "other layers are not annotation targets");
        assert!(selection_rows(&h).is_empty());
        assert!(h.state().session.notices_since(notices).iter().all(|n| !n.error), "empty clicks never complain about an empty selection");
        h.state_mut().run("edit.enable", json!({"on":false})).unwrap();
        h.state_mut().run("tool.set", json!({"tool":"select"})).unwrap();
        selection_click(&mut h, [1., 1.]);
        assert_eq!(h.state().session.tool, Tool::Select, "selecting with editing disabled never activates an editor");
        assert_eq!(h.state().session.map().layer(layer).unwrap().selection, vec![0]);
        assert!(h.state().map.popup.is_none());
        let start = h.state().map.view_rect.unwrap().0.center();
        let end = start + vec2(40., -20.);
        let camera = h.state().session.map().camera.center;
        h.event(egui::Event::Key {
            key: egui::Key::Space,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        let blank = selection_screen(&h, [2.5, 0.5]);
        selection_pointer(&mut h, blank, Some(true), egui::Modifiers::NONE);
        selection_pointer(&mut h, blank, Some(false), egui::Modifiers::NONE);
        assert_eq!(h.state().session.map().layer(layer).unwrap().selection, vec![0], "Space-click does not change selection");
        selection_pointer(&mut h, start, Some(true), egui::Modifiers::NONE);
        selection_pointer(&mut h, end, None, egui::Modifiers::NONE);
        selection_pointer(&mut h, end, Some(false), egui::Modifiers::NONE);
        h.event(egui::Event::Key {
            key: egui::Key::Space,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
        assert_ne!(h.state().session.map().camera.center, camera);
        assert_eq!(h.state().session.tool, Tool::Select);
        assert!(h.state().map.popup.is_none());
        h.state_mut().run("ui.pane.annotation", Value::Null).unwrap();
        h.state_mut().run("tool.set", json!({"tool":"explore"})).unwrap();
        for _ in 0..6 {
            h.step();
        }
        selection_click(&mut h, [1., 1.]);
        assert!(h.state().map.popup.is_some(), "normal Explore still identifies outside Annotate");
    }

    /// The Move Label tool: a label dragged and let go is kept where it was put, as one undo
    /// step; Esc while dragging, or another tool, drops it where it was; Shift-click puts a moved
    /// label back and leaves one never moved (no undo step).
    #[test]
    fn move_label_drags_cancels_and_puts_back() {
        let mut h = selection_harness();
        for (i, point) in [[0.5, 0.5], [3.5, 2.0], [2.5, 0.5], [1.0, 4.0]].into_iter().enumerate() {
            let p = json!({"layer": "Labelled", "geometry": {"type": "Point", "coordinates": point}, "attributes": {"name": format!("Place {i}")}});
            if i == 0 {
                h.state_mut().run("layer.template", json!({"template": "points", "name": "Labelled"})).unwrap();
            }
            h.state_mut().run("edit.addFeature", p).unwrap();
        }
        let id = h.state().session.map().layer_by_name("Labelled").unwrap().id;
        if let Some(l) = h.state_mut().session.map_mut().layer_mut(id) {
            l.labels.enabled = true;
            l.labels.default.field = "name".into();
        }
        h.state_mut().run("tool.set", json!({"tool": "moveLabel"})).unwrap();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !h.state().map.labels.iter().any(|l| l.text == "Place 3") || h.state().map.drawing() {
            assert!(std::time::Instant::now() < end, "labels never drawn");
            std::thread::sleep(std::time::Duration::from_millis(2)); // test-wait: legacy polling for rendered labels
            h.step();
        }
        let rect = h.state().map.view_rect.unwrap().0;
        let grab = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            let l = h.state().map.labels.iter().find(|l| l.text == "Place 3").unwrap();
            rect.min + vec2(l.x, l.y)
        };
        // Hit testing follows a retained frame's origin and refuses its old source window.
        let at = grab(&h);
        let retained = h.state().map.tex_rect;
        let shift = vec2(80.0, 80.0);
        h.state_mut().map.tex_rect = retained.translate(shift);
        assert_eq!(label_at(h.state(), rect, at + shift).unwrap().text, "Place 3");
        h.state_mut().map.tex_rect = retained;
        let key = h.state().map.key;
        h.state_mut().map.key.as_mut().unwrap().sources = rustgis_engine::map::source::generation().wrapping_add(1);
        assert!(label_at(h.state(), rect, at).is_none());
        h.state_mut().map.key = key;
        let moved = |h: &egui_kittest::Harness<'_, RustGisApp>| h.state().session.map().layer(id).unwrap().labels.default.moved.clone();
        let none = egui::Modifiers::NONE;
        let drag = |h: &mut egui_kittest::Harness<'_, RustGisApp>, escape: bool| {
            // A press while a frame still settles on the worker for an older revision is dropped,
            // as it is for a user, so a slow runner waits for that frame to land first. Landing, it
            // can be followed by one for the current revision, so wait on each in turn. At most two
            // (the older revision's frame, then one for the current revision, which isn't replaced
            // once its key matches), so five is slack.
            for _ in 0..5 {
                if !h.state().map.tilt_settle.busy() {
                    break;
                }
                h.state_mut().map.tilt_settle.wait_for_result().expect("settling frame");
                h.step();
            }
            assert!(!h.state().map.tilt_settle.busy(), "no frame settles at the grab");
            let at = grab(h);
            selection_pointer(h, at, None, none);
            selection_pointer(h, at, Some(true), none);
            for i in 1..=6 {
                selection_pointer(h, at + vec2(0.0, -8.0 * i as f32), None, none);
            }
            if escape {
                h.event(egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: none });
                h.step();
            }
            selection_pointer(h, at + vec2(0.0, -48.0), Some(false), none);
        };
        // Esc mid-drag: nothing saved.
        drag(&mut h, true);
        assert!(moved(&h).is_empty(), "Esc cancels the move");
        assert!(h.state().map.moving_label.is_none());
        // Dragged and let go: kept.
        h.state_mut().run("tool.set", json!({"tool": "moveLabel"})).unwrap();
        h.step();
        drag(&mut h, false);
        assert_eq!(moved(&h).len(), 1, "the move is kept");
        if h.state().map.tilt_settle.busy() {
            h.state_mut().map.tilt_settle.wait_for_result().expect("moved label frame");
            h.step();
        }
        // Shift-click on the moved one: put back, and moved again by undo.
        let pinned = h.state().map.labels.iter().find(|l| l.collide.pinned).map(|l| rect.min + vec2(l.x, l.y));
        let shift = egui::Modifiers { shift: true, ..none };
        let at = pinned.expect("the moved label drawn");
        // A label never moved drawn over the moved one doesn't hide it from Shift-click.
        let mut over = h.state().map.labels.iter().find(|l| l.collide.pinned).cloned().expect("the moved label");
        (over.collide.pinned, over.text) = (false, "Over".into());
        h.state_mut().map.labels.push(over);
        assert_eq!(label_at(h.state(), rect, at).map(|l| l.text), Some("Over".into()), "the unmoved label is on top");
        assert!(pinned_label_at(h.state(), rect, at).is_some_and(|l| l.collide.pinned), "the moved one is still found");
        // Clicked with the unmoved label still on top: the moved one is put back.
        selection_pointer(&mut h, at, None, shift);
        selection_pointer(&mut h, at, Some(true), shift);
        selection_pointer(&mut h, at, Some(false), shift);
        assert!(moved(&h).is_empty(), "put back");
        h.state_mut().run("edit.undo", json!({})).unwrap();
        assert_eq!(moved(&h).len(), 1, "undone");
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !h.state().map.labels.iter().any(|l| l.collide.pinned) || h.state().map.drawing() {
            assert!(std::time::Instant::now() < end, "labels never drawn again");
            std::thread::sleep(std::time::Duration::from_millis(2)); // test-wait: legacy polling for restored pinned labels
            h.step();
        }
        // Shift-click on a label never moved: no undo step, so undo takes back the move.
        let other = h.state().map.labels.iter().find(|l| l.text == "Place 1" && !l.collide.pinned).map(|l| rect.min + vec2(l.x, l.y));
        let at = other.expect("another label drawn");
        selection_pointer(&mut h, at, Some(true), shift);
        selection_pointer(&mut h, at, Some(false), shift);
        h.state_mut().run("edit.undo", json!({})).unwrap();
        assert!(moved(&h).is_empty(), "the Shift-click left no step of its own");
    }

    use rustgis_engine::map::line_place::{LineSide, nearest_on_line};
    type TestUi<'a> = egui_kittest::Harness<'a, RustGisApp>;

    /// A line named Ridge labelled along it, five points off, with the Move Label tool on.
    fn trail_harness(line: &[[f64; 2]]) -> TestUi<'static> {
        let mut h = selection_harness();
        h.state_mut().run("layer.template", json!({"template": "lines", "name": "Trails"})).unwrap();
        let line = json!({"type": "LineString", "coordinates": line});
        h.state_mut().run("edit.addFeature", json!({"layer": "Trails", "geometry": line, "attributes": {"name": "Ridge"}})).unwrap();
        let id = h.state().session.map().layer_by_name("Trails").unwrap().id;
        if let Some(l) = h.state_mut().session.map_mut().layer_mut(id) {
            l.labels.enabled = true;
            l.labels.default.field = "name".into();
        }
        h.state_mut().run("labels.placement", json!({"layer": id, "position": "curved", "lineOffset": 2})).unwrap();
        h.state_mut().run("labels.class.update", json!({"layer": id, "slide": true})).unwrap();
        h.state_mut().run("tool.set", json!({"tool": "moveLabel"})).unwrap();
        h
    }

    /// Where Ridge's label is on the screen, once the map is drawn as it is now.
    fn ridge(h: &mut TestUi<'_>) -> Pos2 {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            h.step();
            let settled = !h.state().map.drawing()
                && !h.state().map.tilt_settle.busy()
                && h.state()
                    .map
                    .key
                    .is_some_and(|k| k.rev == h.state().session.revision && k.sources == rustgis_engine::map::source::generation());
            if let Some(l) = h.state().map.labels.iter().find(|l| ["Ridge", "Rg"].contains(&l.text.as_str())).filter(|_| settled) {
                return h.state().map.view_rect.unwrap().0.min + vec2(l.x, l.y);
            }
            assert!(std::time::Instant::now() < end, "the name is never drawn");
            std::thread::sleep(std::time::Duration::from_millis(2)); // test-wait: legacy polling for rendered labels
        }
    }

    fn ridge_moved(h: &TestUi<'_>) -> Option<rustgis_engine::map::symbology::MovedLabel> {
        h.state().session.map().layer_by_name("Trails").unwrap().labels.default.moved.first().copied()
    }

    /// Grabs Ridge and moves it by `by`, the button still down: where the pointer is. A background read that
    /// lands since the map was drawn makes the grab a pan ([`label_at_where`]), and one of another test's
    /// counts too: then, and only then, the view is put back and it is grabbed again, as a user would.
    fn hold_ridge(h: &mut TestUi<'_>, by: egui::Vec2, keys: egui::Modifiers) -> Pos2 {
        hold_ridge_of(h, by, keys, |l| ["Ridge", "Rg"].contains(&l.text.as_str()))
    }

    /// [`hold_ridge`], of the labels drawn the first that `is`.
    fn hold_ridge_of(h: &mut TestUi<'_>, by: egui::Vec2, keys: egui::Modifiers, is: impl Fn(&PlacedLabel) -> bool) -> Pos2 {
        for _ in 0..100 {
            ridge(h);
            let label = h.state().map.labels.iter().find(|l| is(l)).expect("drawn");
            let at = h.state().map.view_rect.unwrap().0.min + vec2(label.x, label.y);
            let drawn = h.state().map.key.unwrap().sources;
            let camera = h.state().session.map().camera;
            selection_pointer(h, at, None, keys);
            selection_pointer(h, at, Some(true), keys);
            for i in 1..=6 {
                selection_pointer(h, at + by * (i as f32 / 6.0), None, keys);
            }
            if h.state().map.moving_label.is_some() || rustgis_engine::map::source::generation() == drawn {
                return at + by;
            }
            selection_pointer(h, at + by, Some(false), keys);
            h.state_mut().session.map_mut().camera = camera;
        }
        panic!("a read landed at each of 100 grabs");
    }

    fn drag_ridge(h: &mut TestUi<'_>, by: egui::Vec2, keys: egui::Modifiers) {
        let at = hold_ridge(h, by, keys);
        selection_pointer(h, at, Some(false), keys);
    }

    /// A line's curved label dragged with the Move Label tool slides along its line, changes sides
    /// across it, moves by the arrow keys while the map stays, and leaves the line with Alt.
    #[test]
    fn move_label_slides_a_curved_label_along_its_line() {
        let mut h = trail_harness([[0.0, 2.0], [4.0, 2.0]].as_slice());
        let none = egui::Modifiers::NONE;
        let before = ridge(&mut h);
        drag_ridge(&mut h, vec2(40.0, -30.0), none);
        let first = ridge_moved(&h).expect("kept").line.expect("on its line");
        assert!(first.along > 0.5 && first.side == LineSide::Left, "{first:?}");
        let after = ridge(&mut h);
        assert!((after.x - before.x - 40.0).abs() < 2.0 && (after.y - before.y).abs() < 1.0, "beside its line: {before:?} {after:?}");
        drag_ridge(&mut h, vec2(0.0, 40.0), none);
        assert_eq!(ridge_moved(&h).unwrap().line.unwrap().side, LineSide::Right);
        // The arrow keys: along the line, one step to undo, the map where it was.
        let camera = h.state().session.map().camera;
        let was = ridge_moved(&h).unwrap().line.unwrap().along;
        ridge(&mut h);
        h.key_press(egui::Key::ArrowLeft);
        h.step();
        let nudged = ridge_moved(&h).unwrap().line.unwrap().along;
        assert!(nudged < was && nudged > was - 0.1, "{was} {nudged}");
        assert_eq!(h.state().session.map().camera, camera);
        h.state_mut().run("edit.undo", json!({})).unwrap();
        assert_eq!(ridge_moved(&h).unwrap().line.unwrap().along, was);
        // With Alt, off its line as before.
        drag_ridge(&mut h, vec2(0.0, 60.0), egui::Modifiers::ALT);
        assert!(ridge_moved(&h).unwrap().line.is_none());
        // Shift-click puts a slid one back, a step to undo.
        h.state_mut().run("edit.undo", json!({})).unwrap();
        let slid = ridge_moved(&h).unwrap();
        // (Again if a read landed at the click, as [`hold_ridge`] grabs again.)
        for _ in 0..100 {
            let at = ridge(&mut h);
            let drawn = h.state().map.key.unwrap().sources;
            for down in [None, Some(true), Some(false)] {
                selection_pointer(&mut h, at, down, egui::Modifiers::SHIFT);
            }
            if ridge_moved(&h).is_none() || rustgis_engine::map::source::generation() == drawn {
                break;
            }
            // (Past the time of a double-click, which zooms.)
            h.run_steps(30);
        }
        assert!(ridge_moved(&h).is_none());
        h.state_mut().run("edit.undo", json!({})).unwrap();
        assert_eq!(ridge_moved(&h), Some(slid));
    }

    /// Whether a drag slides a line's label or moves it off its line, by its class's slide,
    /// whether the label is off its line already, and Alt: every case.
    #[test]
    fn a_class_and_alt_say_how_a_label_moves() {
        const ALT: egui::Modifiers = egui::Modifiers::ALT;
        const NONE: egui::Modifiers = egui::Modifiers::NONE;
        let mut h = trail_harness(&[[0.0, 2.0], [4.0, 2.0]]);
        for (slide, free, keys, slides) in [
            (true, false, NONE, true),
            (true, false, ALT, false),
            (true, true, NONE, true),
            (true, true, ALT, false),
            (false, false, NONE, false),
            (false, true, NONE, false),
            (false, false, ALT, false),
            (false, true, ALT, false),
        ] {
            let case = format!("slide {slide}, free {free}, {keys:?}");
            h.state_mut()
                .run("labels.move", json!({"layer": "Trails", "row": 0, "to": if free { json!([2, 3]) } else { json!(null) }}))
                .unwrap();
            h.state_mut().run("labels.class.update", json!({"layer": "Trails", "slide": slide})).unwrap();
            let at = hold_ridge(&mut h, vec2(30.0, -20.0), keys);
            let m = h.state().map.moving_label.as_ref().unwrap();
            assert_eq!((m.along.is_some(), m.slides), (slide, slides), "as it is dragged: {case}");
            selection_pointer(&mut h, at, Some(false), keys);
            assert_eq!(ridge_moved(&h).unwrap().line.is_some(), slides, "{case}");
            ridge(&mut h);
            let l = h.state().map.labels.iter().find(|l| l.text == "Ridge").unwrap();
            assert_eq!((l.glyphs.is_empty(), l.angle), (!slides, None), "{case}");
        }
    }

    /// A line's label in a class that was never set to slide moves anywhere when dragged, as it did
    /// before labels slid, and the project needs nothing new; the same drag slides it once its
    /// class is, and then the project does.
    #[test]
    fn a_label_moves_anywhere_until_its_class_slides() {
        const NONE: egui::Modifiers = egui::Modifiers::NONE;
        for position in ["curved", "parallel"] {
            let mut h = trail_harness(&[[0.0, 2.0], [4.0, 2.0]]);
            let id = h.state().session.map().layer_by_name("Trails").unwrap().id;
            h.state_mut().run("labels.placement", json!({"layer": id, "position": position})).unwrap();
            // (As a project saved before the setting has it.)
            h.state_mut().session.map_mut().layer_mut(id).unwrap().labels.default.slide = false;
            let was = ridge(&mut h);
            let needs = |h: &mut TestUi<'_>| h.state_mut().session.project.saved_text(None).unwrap().0.contains("label-along-line");
            let at = hold_ridge(&mut h, vec2(30.0, -20.0), NONE);
            let m = h.state().map.moving_label.as_ref().unwrap();
            assert!(!m.slides && m.along.is_none(), "{position}");
            assert!(m.label.angle.is_some() || !m.label.glyphs.is_empty(), "{position}: as it was drawn until it is dropped");
            selection_pointer(&mut h, at, Some(false), NONE);
            assert_eq!(ridge_moved(&h).unwrap().line, None, "{position}");
            assert!((ridge(&mut h) - was - vec2(30.0, -20.0)).length() < 1.5, "{position}: put where it was dropped");
            assert!(!needs(&mut h), "{position}");
            h.state_mut().run("labels.class.update", json!({"layer": id, "slide": true})).unwrap();
            assert!(!needs(&mut h), "{position}: the box alone");
            let at = hold_ridge(&mut h, vec2(10.0, 0.0), NONE);
            assert!(h.state().map.moving_label.as_ref().unwrap().slides, "{position}");
            selection_pointer(&mut h, at, Some(false), NONE);
            assert!(ridge_moved(&h).unwrap().line.is_some() && needs(&mut h), "{position}");
        }
    }

    /// Alt pressed or let go in a drag changes it at once; let go just before the button, it still
    /// counts. Back on its line, a label takes the side it is then on.
    #[test]
    fn alt_changes_a_label_drag_as_it_goes() {
        const ALT: egui::Modifiers = egui::Modifiers::ALT;
        const NONE: egui::Modifiers = egui::Modifiers::NONE;
        let mut h = trail_harness(&[[0.0, 2.0], [4.0, 2.0]]);
        let slides = |h: &TestUi<'_>| h.state().map.moving_label.as_ref().unwrap().slides;
        let at = hold_ridge(&mut h, vec2(30.0, -20.0), NONE);
        assert!(slides(&h));
        selection_pointer(&mut h, at, None, ALT);
        assert!(!slides(&h));
        selection_pointer(&mut h, at, None, NONE);
        assert!(slides(&h));
        selection_pointer(&mut h, at, None, ALT);
        selection_pointer(&mut h, at, None, NONE);
        assert!(slides(&h));
        selection_pointer(&mut h, at, Some(false), NONE);
        assert!(ridge_moved(&h).unwrap().line.is_none(), "Alt let go with the button");
        h.state_mut().run("edit.undo", json!({})).unwrap();
        let at = hold_ridge(&mut h, vec2(30.0, -20.0), ALT);
        for _ in 0..16 {
            selection_pointer(&mut h, at, None, NONE);
        }
        selection_pointer(&mut h, at, Some(false), NONE);
        assert_eq!(ridge_moved(&h).unwrap().line.unwrap().side, LineSide::Left, "Alt let go before it");
        // Its middle 3 points below its line: too little to change sides, but it was off it.
        let line = selection_screen(&h, [2.0, 2.0]).y;
        for (keys, side) in [(NONE, LineSide::Left), (ALT, LineSide::Right)] {
            let by = vec2(0.0, line + 3.0 - ridge(&mut h).y);
            let at = hold_ridge(&mut h, by, keys);
            selection_pointer(&mut h, at, None, NONE);
            assert_eq!(h.state().map.moving_label.as_ref().unwrap().place.unwrap().side, side, "{keys:?}");
            let was = ridge_moved(&h);
            h.key_press(egui::Key::Escape);
            h.step();
            selection_pointer(&mut h, at, Some(false), NONE);
            assert_eq!(ridge_moved(&h), was, "Esc leaves it");
            h.state_mut().run("tool.set", json!({"tool": "moveLabel"})).unwrap();
        }
    }

    /// A label moved off its line shows as it will be drawn there: level, its callout's line and its
    /// background with it.
    #[test]
    fn a_label_dragged_off_its_line_shows_level_with_its_callout() {
        let mut h = trail_harness(&[[0.0, 1.0], [4.0, 3.0]]);
        h.state_mut().run("labels.placement", json!({"layer": "Trails", "callout": 60})).unwrap();
        for position in ["curved", "parallel"] {
            h.state_mut().run("labels.placement", json!({"layer": "Trails", "position": position})).unwrap();
            let by = vec2(60.0, -90.0);
            let at = hold_ridge(&mut h, by, egui::Modifiers::ALT);
            let m = h.state().map.moving_label.as_ref().unwrap();
            assert!(m.label.angle.is_some() || !m.label.glyphs.is_empty());
            let shown = moved_label(&level_label(h.state(), m), by);
            assert!(shown.glyphs.is_empty() && shown.angle.is_none());
            assert!(shown.collide.callout.is_some(), "{position}: its line shows");
            selection_pointer(&mut h, at, Some(false), egui::Modifiers::ALT);
            ridge(&mut h);
            let l = h.state().map.labels.iter().find(|l| l.text == "Ridge").unwrap();
            assert!((l.x - shown.x).abs() < 1.0 && (l.y - shown.y).abs() < 1.0 && l.collide.callout.is_some(), "{position}: {l:?}");
            h.state_mut().run("edit.undo", json!({})).unwrap();
        }
    }

    /// On a line that goes out and comes back the same way, a label slid stays on its leg, dragged or
    /// moved by the arrow keys.
    #[test]
    fn a_slid_label_stays_on_its_leg() {
        let mut h = trail_harness(&[[0.0, 2.0], [4.0, 2.0], [0.0, 2.0]]);
        for along in [0.3, 0.7] {
            h.state_mut().run("labels.move", json!({"layer": "Trails", "row": 0, "along": along, "side": "left"})).unwrap();
            for key in [None, Some(egui::Key::ArrowLeft), Some(egui::Key::ArrowRight)] {
                match key {
                    None => drag_ridge(&mut h, vec2(20.0, 0.0), egui::Modifiers::NONE),
                    Some(key) => {
                        ridge(&mut h);
                        h.key_press(key);
                        h.step();
                    }
                }
                let line = ridge_moved(&h).unwrap().line.unwrap();
                assert!((line.along - along).abs() < 0.1 && line.along != along, "{along} {key:?}: {line:?}");
                assert_eq!(line.side, LineSide::Left);
            }
        }
    }

    /// The arrow keys stop at a line's ends, with no step to undo there, and go on round a loop's start.
    #[test]
    fn the_arrow_keys_stop_at_a_lines_ends_but_go_round_a_loop() {
        let open: &[[f64; 2]] = &[[0.0, 2.0], [4.0, 2.0]];
        // (Round, from its top the way the clock goes.)
        let mut ring: Vec<[f64; 2]> =
            (0..36).map(|i| f64::from(i * 10).to_radians()).map(|a| [2.0 + 2.0 * a.sin(), 2.0 + 2.0 * a.cos()]).collect();
        ring.push([2.0, 4.0]);
        let ring = ring.as_slice();
        for (line, end, key, goes) in [
            (open, 1.0, egui::Key::ArrowRight, false),
            (open, 0.0, egui::Key::ArrowLeft, false),
            (open, 1.0, egui::Key::ArrowLeft, true),
            (ring, 0.0, egui::Key::ArrowLeft, true),
        ] {
            let mut h = trail_harness(line);
            ridge(&mut h);
            drag_ridge(&mut h, vec2(40.0, 0.0), egui::Modifiers::NONE);
            h.state_mut().run("labels.move", json!({"layer": "Trails", "row": 0, "along": end, "side": "left"})).unwrap();
            let was = ridge_moved(&h).unwrap();
            ridge(&mut h);
            let camera = h.state().session.map().camera;
            h.key_press(key);
            h.step();
            assert_eq!(h.state().session.map().camera, camera, "the label's key, not the map's");
            let now = ridge_moved(&h).unwrap();
            let gone = (now.line.unwrap().along - was.line.unwrap().along).abs();
            let near = gone < 0.1 || (line == ring && gone > 0.9);
            assert!((now != was) == goes && near, "{end} {key:?}: {was:?} {now:?}");
        }
    }

    /// A name slid in one map isn't moved by the arrows in another, though a copy has the same ids.
    #[test]
    fn the_arrow_keys_leave_a_copied_maps_label() {
        let mut h = trail_harness([[0.0, 2.0], [4.0, 2.0]].as_slice());
        ridge(&mut h);
        drag_ridge(&mut h, vec2(40.0, 0.0), egui::Modifiers::NONE);
        let was = ridge_moved(&h).unwrap();
        let first = h.state().session.project.active_map;
        h.state_mut().run("map.duplicate", json!({})).unwrap();
        assert_ne!(h.state().session.project.active_map, first);
        assert_eq!(ridge_moved(&h).unwrap(), was, "copied with it");
        ridge(&mut h);
        h.key_press(egui::Key::ArrowLeft);
        h.step();
        assert_eq!(ridge_moved(&h).unwrap(), was);
    }

    /// An arrow square to the line moves its label neither way, and not the map.
    #[test]
    fn an_arrow_square_to_a_line_leaves_its_label() {
        let mut h = trail_harness(&[[0.0, 2.0], [4.0, 2.0]]);
        drag_ridge(&mut h, vec2(40.0, 0.0), egui::Modifiers::NONE);
        for (key, moves) in [(egui::Key::ArrowUp, false), (egui::Key::ArrowDown, false), (egui::Key::ArrowRight, true)] {
            ridge(&mut h);
            let (was, camera) = (ridge_moved(&h), h.state().session.map().camera);
            h.key_press(key);
            h.step();
            assert_eq!((ridge_moved(&h) != was, h.state().session.map().camera), (moves, camera), "{key:?}");
        }
    }

    /// The label slid is the arrows' still once its map is moved among the project's maps.
    #[test]
    fn the_arrow_keys_keep_their_label_when_maps_are_reordered() {
        let mut h = trail_harness(&[[0.0, 2.0], [4.0, 2.0]]);
        h.state_mut().run("map.duplicate", json!({})).unwrap();
        h.state_mut().run("tool.set", json!({"tool": "moveLabel"})).unwrap();
        drag_ridge(&mut h, vec2(40.0, 0.0), egui::Modifiers::NONE);
        let (name, from) = (h.state().session.map().name.clone(), h.state().session.project.active_map);
        h.state_mut().run("map.move", json!({"name": name, "to": 0})).unwrap();
        assert_ne!(h.state().session.project.active_map, from);
        ridge(&mut h);
        let (was, camera) = (ridge_moved(&h).unwrap(), h.state().session.map().camera);
        h.key_press(egui::Key::ArrowLeft);
        h.step();
        assert_ne!(ridge_moved(&h).unwrap(), was);
        assert_eq!(h.state().session.map().camera, camera);
    }

    /// An arrow moves a label a quarter of its text's height as it is drawn, its size by an expression.
    #[test]
    fn an_arrow_steps_by_the_size_drawn() {
        let mut h = trail_harness(&[[0.0, 2.0], [4.0, 2.0]]);
        h.state_mut().run("labels.by", json!({"layer": "Trails", "size": "24"})).unwrap();
        drag_ridge(&mut h, vec2(20.0, 0.0), egui::Modifiers::NONE);
        let was = ridge(&mut h);
        h.key_press(egui::Key::ArrowRight);
        h.step();
        let step = ridge(&mut h).x - was.x;
        assert!((step - 24.0 * 1.33 / 4.0).abs() < 1.0, "{step}");
    }

    /// A held arrow is one step to undo, back to where the label was dropped.
    #[test]
    fn a_held_arrow_is_one_step_to_undo() {
        let mut h = trail_harness(&[[0.0, 2.0], [4.0, 2.0]]);
        drag_ridge(&mut h, vec2(20.0, 0.0), egui::Modifiers::NONE);
        ridge(&mut h);
        let dropped = ridge_moved(&h).unwrap();
        for _ in 0..4 {
            let was = ridge_moved(&h);
            h.key_press(egui::Key::ArrowRight);
            h.step();
            assert_ne!(ridge_moved(&h), was);
        }
        h.state_mut().run("edit.undo", json!({})).unwrap();
        assert_eq!(ridge_moved(&h).unwrap(), dropped);
    }

    /// The arrows are the attribute table's while it is in use, though a label was just slid.
    #[test]
    fn the_arrow_keys_are_the_tables_while_it_is_in_use() {
        let mut h = trail_harness(&[[0.0, 2.0], [4.0, 2.0]]);
        h.state_mut().run("table.open", json!({"layer": "Trails"})).unwrap();
        h.run_steps(3);
        drag_ridge(&mut h, vec2(20.0, 0.0), egui::Modifiers::NONE);
        ridge(&mut h);
        let moved = |h: &mut TestUi<'_>| {
            let was = ridge_moved(h);
            h.key_press(egui::Key::ArrowRight);
            h.step();
            ridge_moved(h) != was
        };
        assert!(moved(&mut h), "the map's");
        ridge(&mut h);
        crate::inuse::use_for_tests(h.state_mut(), crate::inuse::Pane::Table);
        assert_eq!(h.state().session.tool, Tool::MoveLabel);
        assert!(!moved(&mut h), "the table's");
    }

    /// On the globe, where a long line is drawn bent, a label stays where it is dropped on it and the
    /// arrow keys move it their way.
    #[test]
    fn a_label_slides_along_a_line_bent_on_the_globe() {
        let mut h = trail_harness(&[[-60.0, 50.0], [60.0, 50.0]]);
        h.state_mut().run("map.projection", json!({"type": "globe"})).unwrap();
        h.state_mut().run("map.zoomToExtent", json!({"extent": [-60, 20, 60, 80]})).unwrap();
        let from = ridge(&mut h);
        let by = vec2(70.0, 0.0);
        drag_ridge(&mut h, by, egui::Modifiers::NONE);
        let on_arc = |h: &TestUi<'_>, p: Pos2| {
            let rect = h.state().map.view_rect.unwrap().0;
            let line = [Coord::new(-60.0, 50.0), Coord::new(60.0, 50.0)];
            let runs = rustgis_engine::render::globe_line_on_screen(&globe(h.state(), rect).unwrap(), &line);
            let p = p - rect.min;
            rustgis_engine::map::line_place::nearest_on_line(&runs, (f64::from(p.x), f64::from(p.y)), None, 0.0).unwrap().point
        };
        let dropped = ridge(&mut h);
        let (want, got) = (on_arc(&h, from + by), on_arc(&h, dropped));
        assert!((want.0 - got.0).hypot(want.1 - got.1) < 2.0, "{want:?} {got:?}");
        h.key_press(egui::Key::ArrowLeft);
        h.step();
        let nudged = ridge(&mut h);
        assert!(nudged.x < dropped.x && nudged.x > dropped.x - 10.0, "{dropped:?} {nudged:?}");
    }

    /// On a line that goes out and comes back, a label keeps its leg and its side, and that share of the
    /// whole line, where the globe hides the line's start or a tilted view stretches its near part.
    #[test]
    fn a_slid_label_keeps_its_leg_where_the_view_changes_the_lines_lengths() {
        let globe: (&[[f64; 2]], _, _, _) =
            (&[[-150.0, 0.0], [-60.0, 0.0], [40.0, 0.0], [0.0, 0.0]], "map.projection", json!({"type": "globe"}), 230.0);
        let tilted: (&[[f64; 2]], _, _, _) = (&[[2.0, -8.0], [2.0, 6.0], [2.0, 0.0]], "map.setPitch", json!({"pitch": 60}), 20.0);
        for (i, (line, view, how, _)) in [globe, tilted].into_iter().enumerate() {
            let along = [0.739, 0.5][i];
            let mut h = trail_harness(line);
            h.state_mut().run(view, how).unwrap();
            let extent = [json!([-60, -50, 60, 50]), json!([-4, -4, 8, 8])][i].clone();
            h.state_mut().run("map.zoomToExtent", json!({"extent": extent})).unwrap();
            h.state_mut().run("labels.move", json!({"layer": "Trails", "row": 0, "along": along, "side": "left"})).unwrap();
            let on_left = |h: &mut TestUi<'_>| {
                let at = ridge(h);
                let kept = ridge_moved(h).unwrap();
                let on = lonlat_to_screen(h.state(), h.state().map.view_rect.unwrap().0, Coord::new(kept.at[0], kept.at[1])).unwrap();
                // (Out east on the globe, out north on the tilted map: left of the way out is up, or west.)
                (if i == 0 { at.y < on.y } else { at.x < on.x }, kept.line.unwrap())
            };
            assert!(on_left(&mut h).0, "placed");
            let (by, key) = [(vec2(12.0, 0.0), egui::Key::ArrowLeft), (vec2(0.0, -12.0), egui::Key::ArrowDown)][i];
            drag_ridge(&mut h, by, egui::Modifiers::NONE);
            let (left, dragged) = on_left(&mut h);
            assert!(
                left && dragged.side == LineSide::Left && dragged.along > along && dragged.along < along + 0.08,
                "dragged: {dragged:?}"
            );
            h.key_press(key);
            h.step();
            let (left, nudged) = on_left(&mut h);
            assert!(
                left && nudged.side == LineSide::Left && nudged.along < dragged.along && nudged.along > along - 0.03,
                "nudged: {nudged:?}"
            );
        }
    }

    /// Dropped near where a line turns back, its start out of sight round the globe, a label stays on the leg it was
    /// on, though its share of the part in view is nearer the other leg's of the whole line.
    #[test]
    fn a_label_dropped_by_a_turn_keeps_its_leg_on_the_globe() {
        let mut h = trail_harness(&[[-179.0, 0.0], [-90.0, 0.0], [40.0, 0.0], [0.0, 0.0]]);
        h.state_mut().run("map.projection", json!({"type": "globe"})).unwrap();
        h.state_mut().run("map.zoomToExtent", json!({"extent": [-60, -50, 60, 50]})).unwrap();
        let along = 224.0 / 259.0;
        h.state_mut().run("labels.move", json!({"layer": "Trails", "row": 0, "along": along, "side": "left"})).unwrap();
        ridge(&mut h);
        drag_ridge(&mut h, vec2(-12.0, 0.0), egui::Modifiers::NONE);
        let kept = ridge_moved(&h).unwrap();
        let line = kept.line.unwrap();
        assert!(kept.at[0] < 35.0 && line.side == LineSide::Left && line.along > along && line.along < along + 0.04, "{kept:?}");
    }

    /// Dropped in a tilted view, a label is drawn where the drag showed it.
    #[test]
    fn a_label_dropped_in_a_tilted_view_is_where_it_was_shown() {
        for pitch in [60, 80] {
            for position in ["curved", "parallel"] {
                let mut h = trail_harness(&[[-2.0, 2.0], [6.0, 2.0]]);
                h.state_mut().run("labels.placement", json!({"layer": "Trails", "position": position, "lineOffset": 8})).unwrap();
                h.state_mut().run("map.setPitch", json!({"pitch": pitch})).unwrap();
                let from = ridge(&mut h);
                drag_ridge(&mut h, vec2(50.0, 0.0), egui::Modifiers::NONE);
                let to = ridge(&mut h);
                assert!((to.x - from.x - 50.0).abs() < 2.0 && (to.y - from.y).abs() < 2.0, "{pitch} {position}: {from:?} {to:?}");
            }
        }
    }

    /// An arrow never moves a label the other way, nor over a gap between its line's parts: it stops there, and
    /// where the line turns back. On over parts that meet, and back from any of them.
    #[test]
    fn an_arrow_stops_at_a_gap_or_a_turn_back() {
        let parts = |next: Value| json!({"type": "MultiLineString", "coordinates": [[[0, 2], [4, 2]], next]});
        for (shape, along, stops) in [
            (parts(json!([[-3, 1], [-1, 1]])), 0.62, true),
            (parts(json!([[7, 1], [9, 1]])), 0.62, true),
            (parts(json!([[4, 2], [8, 2]])), 0.46, false),
            (json!({"type": "LineString", "coordinates": [[0, 2], [4, 2], [0, 2.02]]}), 0.47, true),
        ] {
            let mut h = trail_harness(&[[0.0, 2.0], [4.0, 2.0]]);
            h.state_mut().run("edit.setGeometry", json!({"layer": "Trails", "row": 0, "geometry": shape})).unwrap();
            h.state_mut().run("map.zoomToExtent", json!({"extent": [-6, -4, 12, 8]})).unwrap();
            h.state_mut().run("labels.move", json!({"layer": "Trails", "row": 0, "along": along, "side": "left"})).unwrap();
            ridge(&mut h);
            drag_ridge(&mut h, vec2(12.0, 0.0), egui::Modifiers::NONE);
            let mut press = |key| {
                h.key_press(key);
                h.step();
                ridge_moved(&h).unwrap().at[0]
            };
            let mut was = f64::NEG_INFINITY;
            for _ in 0..12 {
                let x = press(egui::Key::ArrowRight);
                assert!(x >= was && (x <= 4.0 + 1e-6 || !stops), "{shape}: {was} {x}");
                was = x;
            }
            assert!(was > if stops { 3.9 } else { 4.2 }, "{shape}: {was}");
            let back = press(egui::Key::ArrowLeft);
            assert!(back < was && back > was - 0.2, "{shape}: {was} {back}");
        }
    }

    /// A gap shorter than an arrow's step stops the label too, from either side of it. Parts that meet, to within
    /// rounding, have none, whatever part of no length is between them, or short spur where they meet.
    #[test]
    fn an_arrow_stops_at_a_gap_shorter_than_its_step() {
        for (next, between, stops) in [
            ([-1.0, 1.0], None, true),
            ([-2.0, 0.0], None, true),
            ([1.0, 0.0], None, true),
            ([0.0, 0.0], None, false),
            ([1e-6, -1e-6], None, false),
            ([0.0, 0.0], Some([[30.0, 30.0]; 2]), false),
            ([0.0, 0.0], Some([[0.0, 0.0], [0.0, 2.0]]), false),
            ([1.0, 0.0], Some([[0.0, 0.0], [0.0, 2.0]]), true),
        ] {
            let mut h = trail_harness(&[[0.0, 2.0], [4.0, 2.0]]);
            let id = h.state().session.map().layer_by_name("Trails").unwrap().id;
            h.state_mut().session.map_mut().layer_mut(id).unwrap().labels.default.size = 10.0;
            // Two parts 100 points long, the second from `next`, in points from the end of the first.
            let end = selection_screen(&h, [2.0, 2.0]);
            let (rect, map) = (h.state().map.view_rect.unwrap().0, h.state().session.map());
            let place = |x: f64, y: f64| {
                let (x, y) = (f64::from(end.x - rect.min.x) + x, f64::from(end.y - rect.min.y) + y);
                let at = map.camera.try_to_map(x, y, f64::from(rect.width()), f64::from(rect.height()));
                at.and_then(|at| map.to_lonlat(at)).map(|c| [c.x, c.y]).unwrap()
            };
            let mut parts = vec![vec![place(-100.0, 0.0), place(0.0, 0.0)]];
            parts.extend(between.map(|spur| spur.map(|[x, y]| place(x, y)).to_vec()));
            parts.push(vec![place(next[0], next[1]), place(next[0] + 100.0, next[1])]);
            let shape = json!({"type": "MultiLineString", "coordinates": parts});
            h.state_mut().run("edit.setGeometry", json!({"layer": id, "row": 0, "geometry": shape})).unwrap();
            ridge(&mut h);
            drag_ridge(&mut h, vec2(12.0, 0.0), egui::Modifiers::NONE);
            for (from, key) in [(-0.5, egui::Key::ArrowRight), (0.5, egui::Key::ArrowLeft)] {
                // (The spur is before the second part.)
                let spur = between.map_or(0.0, |[a, b]| (b[0] - a[0]).hypot(b[1] - a[1]));
                let along = (100.0 + from + if from > 0.0 { spur } else { 0.0 }) / (200.0 + spur);
                h.state_mut().run("labels.move", json!({"layer": id, "row": 0, "along": along, "side": "left"})).unwrap();
                let was = ridge_moved(&h).unwrap();
                ridge(&mut h);
                h.key_press(key);
                h.step();
                let now = ridge_moved(&h).unwrap();
                assert_eq!(now == was, stops, "{next:?} {between:?} {key:?}: {was:?} {now:?}");
            }
        }
    }

    /// Its line turned out of sight round the globe in a drag, and back, a label is still on the side it was:
    /// just past its line is too little to change sides.
    #[test]
    fn a_label_keeps_its_side_while_its_line_is_out_of_sight() {
        let mut h = trail_harness(&[[0.0, 2.0], [4.0, 2.0]]);
        h.state_mut().run("map.projection", json!({"type": "globe"})).unwrap();
        h.state_mut().run("map.zoomToExtent", json!({"extent": [-1, -1, 5, 5]})).unwrap();
        let at = hold_ridge(&mut h, vec2(20.0, 0.0), egui::Modifiers::NONE);
        let under = pos2(at.x, selection_screen(&h, [2.0, 2.0]).y + 3.0);
        let side = |h: &TestUi<'_>| h.state().map.moving_label.as_ref().unwrap().place.map(|p| p.side);
        selection_pointer(&mut h, under, None, egui::Modifiers::NONE);
        assert_eq!(side(&h), Some(LineSide::Left));
        let camera = h.state().session.map().camera;
        h.state_mut().session.map_mut().camera.center = rustgis_engine::geom::lonlat_to_merc(Coord::new(-178.0, 2.0));
        selection_pointer(&mut h, under, None, egui::Modifiers::NONE);
        let rect = h.state().map.view_rect.unwrap().0;
        assert!(lonlat_to_screen(h.state(), rect, Coord::new(2.0, 2.0)).is_none(), "out of sight");
        h.state_mut().session.map_mut().camera = camera;
        selection_pointer(&mut h, under, None, egui::Modifiers::NONE);
        assert_eq!(side(&h), Some(LineSide::Left));
    }

    /// A drag keeps its line's runs on the screen from frame to frame, and makes them again once the map is
    /// panned, zoomed, turned, tilted, projected otherwise or resized: always what they would be made now.
    #[test]
    fn a_label_drag_keeps_its_lines_runs_while_the_view_stays() {
        let mut h = trail_harness(&[[-60.0, 2.0], [4.0, 2.0], [80.0, 30.0]]);
        let at = hold_ridge(&mut h, vec2(20.0, 0.0), egui::Modifiers::NONE);
        let runs = |h: &TestUi<'_>| {
            let (app, line) = (h.state(), h.state().map.moving_label.as_ref().unwrap().along.as_ref().unwrap());
            assert_eq!(line.runs, line.on_screen(app, app.map.view_rect.unwrap().0));
            (line.runs.as_ptr(), line.runs.clone())
        };
        let mut was = runs(&h);
        type Change = fn(&mut TestUi<'_>);
        let changes: [(&str, Change); 7] = [
            ("panned", |h| h.state_mut().session.map_mut().camera.center.x += 1e5),
            ("zoomed", |h| h.state_mut().session.map_mut().camera.res *= 2.0),
            ("turned", |h| h.state_mut().session.map_mut().camera.bearing = 30.0),
            ("tilted", |h| h.state_mut().session.map_mut().camera.pitch = 60.0),
            ("on the globe", |h| h.state_mut().session.map_mut().projection = rustgis_engine::map::Projection::Globe),
            ("flat again", |h| h.state_mut().session.map_mut().projection = rustgis_engine::map::Projection::WebMercator),
            ("resized", |h| _ = h.set_size(vec2(1100.0, 700.0))),
        ];
        for (what, change) in changes {
            selection_pointer(&mut h, at + vec2(5.0, 0.0), None, egui::Modifiers::NONE);
            let same = runs(&h);
            assert_eq!(same.0, was.0, "kept before the map is {what}");
            change(&mut h);
            selection_pointer(&mut h, at, None, egui::Modifiers::NONE);
            was = runs(&h);
            assert_ne!(was.1, same.1, "made again once the map is {what}");
        }
    }

    /// On one of two legs that run one way over the same ground, `line`'s start out of sight, a label stays on
    /// its own: picked up, shown as it is dragged, dropped, drawn there, picked up again and moved by an arrow
    /// key. Each leg's label is taken `from` a place `to` another where both legs pass; `res` is the map's.
    fn check_a_label_keeps_its_leg_of_two_that_run_one_way(
        (view, how): (&str, Value),
        res: f64,
        line: &[Vec<[f64; 2]>],
        moves: [([f64; 2], [f64; 2]); 2],
    ) {
        let on_plane = |p: &[f64; 2]| rustgis_engine::geom::lonlat_to_merc_unclamped(Coord::new(p[0], p[1]));
        let ground: Vec<Vec<_>> = line.iter().map(|part| part.iter().map(on_plane).map(|m| (m.x, m.y)).collect()).collect();
        // The first (0) or the last (1) of the legs that pass a place, and whether that is the one it is on.
        let leg = |parts: &[Vec<(f64, f64)>], at, which, same| nearest_on_line(parts, at, Some(which), same).unwrap();
        let is_on = |parts: &[Vec<(f64, f64)>], on: &OnLine, which, same| {
            let [own, other] = [which, 1.0 - which].map(|k| leg(parts, on.point, k, same));
            assert!(own.part != other.part || (own.at - other.at).abs() > 4.0 * same, "both legs pass: {on:?}");
            own.part == on.part && (own.at - on.at).abs() <= 2.0 * same
        };
        let globe = view == "map.projection";
        let mut wrong = Vec::new();
        for (which, (from, to)) in [0.0, 1.0].into_iter().zip(moves) {
            let mut h = trail_harness(&[[0.0, 2.0], [4.0, 2.0]]);
            h.state_mut().run("labels.placement", json!({"layer": "Trails", "position": "curved", "lineOffset": 5})).unwrap();
            let shape = json!({"type": "MultiLineString", "coordinates": line});
            h.state_mut().run("edit.setGeometry", json!({"layer": "Trails", "row": 0, "geometry": shape})).unwrap();
            h.state_mut().run(view, how.clone()).unwrap();
            let pitch = h.state().session.map().camera.pitch;
            h.state_mut().session.map_mut().camera = Camera { pitch, ..Camera::new(on_plane(&to), res) };
            let start = on_plane(&from);
            let along = leg(&ground, (start.x, start.y), which, 1.0).share;
            h.state_mut().run("labels.move", json!({"layer": "Trails", "row": 0, "along": along, "side": "left"})).unwrap();
            let was = ridge(&mut h);
            let by = selection_screen(&h, to) - was;
            let at = hold_ridge(&mut h, by, egui::Modifiers::NONE);
            let rect = h.state().map.view_rect.unwrap().0;
            assert!(lonlat_to_screen(h.state(), rect, Coord::new(line[0][0][0], line[0][0][1])).is_none(), "its start is in sight");
            // The leg it is shown on, and the label there.
            let shown = |h: &TestUi<'_>| {
                let m = h.state().map.moving_label.as_ref().unwrap();
                let held = m.along.as_ref().unwrap();
                let runs = held.on_screen(h.state(), rect);
                let on = share_on_line(&runs, m.place.unwrap().along).unwrap();
                let label = rustgis_engine::render::slide_label(&m.label, &runs, held.how, m.place, on.point).unwrap().label;
                (is_on(&runs, &on, which, 0.5), on, label)
            };
            let (right, on, label) = shown(&h);
            if !right {
                wrong.push(format!("{which} picked up as another: {on:?}"));
            }
            selection_pointer(&mut h, at, Some(false), egui::Modifiers::NONE);
            let kept = |h: &TestUi<'_>| share_on_line(&ground, ridge_moved(h).unwrap().line.unwrap().along).unwrap();
            let dropped = kept(&h);
            if !is_on(&ground, &dropped, which, 1.0) {
                wrong.push(format!("{which} dropped on another: {dropped:?}, from {on:?}"));
            }
            // (A tilted view draws it nearer its line than a drag shows it: there, only as straight or as curved.)
            ridge(&mut h);
            let drawn = h.state().map.labels.iter().find(|l| l.text == "Ridge").unwrap();
            let off = vec2(drawn.x - label.x, drawn.y - label.y).length();
            if label.angle.is_some() != drawn.angle.is_some() || (globe && off > 1.0) {
                wrong.push(format!("{which} shown as {label:?}, drawn as {drawn:?}"));
            }
            // As picked up again, and where other legs aren't nearer than the name is long, dragged again.
            let was = ridge(&mut h);
            let (_, layer, feature, class) = h.state().map.slid_label.clone().unwrap();
            let held = labelled_line(h.state(), layer, feature, &class).unwrap();
            let runs = held.on_screen(h.state(), rect);
            let on = held.place_of(h.state(), rect, &runs, &ridge_moved(&h).unwrap()).unwrap();
            if !is_on(&runs, &on, which, 0.5) {
                wrong.push(format!("{which} picked up again as another: {on:?}"));
            }
            if res < 5000.0 {
                // (Less than a few points is no drag.)
                let by = selection_screen(&h, to) - was;
                let at = hold_ridge(&mut h, by * (8.0 / by.length()).max(1.0), egui::Modifiers::NONE);
                let (right, on, _) = shown(&h);
                if !right {
                    wrong.push(format!("{which} dragged again on another: {on:?}"));
                }
                selection_pointer(&mut h, at, Some(false), egui::Modifiers::NONE);
            }
            let dropped = kept(&h);
            ridge(&mut h);
            h.key_press(egui::Key::ArrowLeft);
            h.step();
            let nudged = kept(&h);
            if !is_on(&ground, &nudged, which, 1.0) || nudged.at >= dropped.at {
                wrong.push(format!("{which} nudged from {dropped:?} to {nudged:?}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// The legs as two parts of a line, after one that is `hidden`.
    fn legs_after(hidden: [[f64; 2]; 2]) -> [Vec<[f64; 2]>; 3] {
        [hidden.to_vec(), vec![[1.0, 2.0], [3.0, 2.0]], vec![[1.0, 2.0], [3.0, 2.0], [3.0, 6.0]]]
    }

    /// The legs in one part of a line that starts `hidden` and goes over itself, and moves to where both pass:
    /// on the first time round, and from `south` on the last leg back onto the second.
    fn laps_after(hidden: [[f64; 2]; 2], south: f64) -> ([Vec<[f64; 2]>; 1], [([f64; 2], [f64; 2]); 2]) {
        let round = [[-1.0, 60.0], [-1.0, 0.0], [1.0, 0.0], [1.0, 10.0], [-1.0, 10.0], [-1.0, 0.0], [1.0, 0.0], [1.0, -10.0]];
        ([hidden.into_iter().chain(round).collect()], [([-0.5, 0.0], [0.0, 0.0]), ([1.0, south], [0.0, 0.0])])
    }

    #[test]
    fn a_label_keeps_its_leg_of_two_that_run_one_way_on_the_globe() {
        let globe = || ("map.projection", json!({"type": "globe"}));
        let res = rustgis_engine::geom::MERCATOR_R / 4000.0;
        let legs = legs_after([[-178.0, -60.0], [-178.0, 60.0]]);
        check_a_label_keeps_its_leg_of_two_that_run_one_way(globe(), res, &legs, [([2.0, 2.0], [2.9, 2.0]); 2]);
        for (res, south) in [(res, -2.0), (res * 10.0, -10.0)] {
            let (laps, moves) = laps_after([[-150.0, 0.0], [-150.0, 60.0]], south);
            check_a_label_keeps_its_leg_of_two_that_run_one_way(globe(), res, &laps, moves);
        }
    }

    #[test]
    fn a_label_keeps_its_leg_of_two_that_run_one_way_in_a_tilted_view() {
        let tilted = || ("map.setPitch", json!({"pitch": 60}));
        let res = rustgis_engine::geom::MERCATOR_R / 4000.0;
        let legs = legs_after([[2.0, -60.0], [2.0, -40.0]]);
        check_a_label_keeps_its_leg_of_two_that_run_one_way(tilted(), res, &legs, [([2.0, 2.0], [2.9, 2.0]); 2]);
        let (laps, moves) = laps_after([[-40.0, -60.0], [-40.0, 60.0]], -2.0);
        check_a_label_keeps_its_leg_of_two_that_run_one_way(tilted(), res, &laps, moves);
    }

    /// On a line stored over the 180th meridian (past 180 or before -180), a label slid on the globe is kept at
    /// its place on the line, not a turn away at its nearest end, dropped or moved by an arrow key.
    #[test]
    fn a_label_slid_over_the_180th_meridian_on_the_globe_is_kept_on_its_line() {
        for (from, to) in [(170.0, 190.0), (-190.0, -170.0)] {
            let middle = f64::midpoint(from, to);
            for by in [-5.0, 5.0] {
                let mut h = trail_harness(&[[from, 0.0], [to, 0.0]]);
                h.state_mut().run("map.projection", json!({"type": "globe"})).unwrap();
                let center = rustgis_engine::geom::lonlat_to_merc_unclamped(Coord::new(middle, 0.0));
                h.state_mut().session.map_mut().camera = Camera::new(center, rustgis_engine::geom::MERCATOR_R / 1500.0);
                h.state_mut().run("labels.move", json!({"layer": "Trails", "row": 0, "along": 0.5, "side": "left"})).unwrap();
                ridge(&mut h);
                let along = selection_screen(&h, [middle + by, 0.0]).x - selection_screen(&h, [middle, 0.0]).x;
                drag_ridge(&mut h, vec2(along, 0.0), egui::Modifiers::NONE);
                let is_at = |h: &TestUi<'_>, x: f64, near: f64| {
                    let m = ridge_moved(h).unwrap();
                    let share = (x - from) / (to - from);
                    assert!(
                        (m.at[0] - x).abs() < near && (m.line.unwrap().along - share).abs() < near / 20.0,
                        "{from} {by}: {m:?}, not {x}"
                    );
                    m.at[0]
                };
                let was = is_at(&h, middle + by, 0.05);
                ridge(&mut h);
                h.key_press(if by > 0.0 { egui::Key::ArrowRight } else { egui::Key::ArrowLeft });
                h.step();
                let now = is_at(&h, middle + by, 0.5);
                assert!((now - was) * by > 0.0, "{from} {by}: {was} {now}");
            }
        }
    }

    /// So is one on a line there and back over it: just short of the meridian, on the leg it was on.
    #[test]
    fn a_label_beside_the_180th_meridian_on_the_globe_keeps_its_leg_there_and_back() {
        for (along, kept) in [(0.125, 0.24975), (0.875, 0.75025)] {
            let mut h = trail_harness(&[[170.0, 0.0], [190.0, 0.0], [170.0, 0.0]]);
            h.state_mut().run("map.projection", json!({"type": "globe"})).unwrap();
            let center = rustgis_engine::geom::lonlat_to_merc_unclamped(Coord::new(180.0, 0.0));
            h.state_mut().session.map_mut().camera = Camera::new(center, rustgis_engine::geom::MERCATOR_R / 1500.0);
            h.state_mut().run("labels.move", json!({"layer": "Trails", "row": 0, "along": along, "side": "left"})).unwrap();
            ridge(&mut h);
            // (Less than a point short of it.)
            let by = selection_screen(&h, [179.99, 0.0]).x - selection_screen(&h, [175.0, 0.0]).x;
            drag_ridge(&mut h, vec2(by, 0.0), egui::Modifiers::NONE);
            let m = ridge_moved(&h).unwrap();
            assert!((m.at[0] - 179.99).abs() < 0.02 && (m.line.unwrap().along - kept).abs() < 0.001, "{along}: {m:?}");
        }
    }

    /// On a line that ends at the 180th meridian, a label slid to that end on the globe is kept there, whichever way
    /// round the globe gives it (each view here gives the other line's). On a line split there it stays on its part,
    /// and the arrow keys take it over to the other and back.
    #[test]
    fn a_label_slid_to_the_180th_meridian_on_the_globe_is_kept_at_its_lines_end() {
        let (east, west) = (json!([[170, 0], [180, 0]]), json!([[-180, 0], [-170, 0]]));
        let (left, right) = (egui::Key::ArrowLeft, egui::Key::ArrowRight);
        let mut wrong = Vec::new();
        // Each label's place on its line and how far it is dragged (degrees), then where it is: there, and moved
        // by the arrow keys, each about an eighth of a degree.
        for (view, line, along, by, on, moves) in [
            (180.0, json!([east]), 0.5, -2.0, [173.0, 0.3], vec![(right, [173.13, 0.313]), (left, [173.0, 0.3])]),
            (180.0, json!([east]), 0.5, 5.0, [180.0, 1.0], vec![(right, [180.0, 1.0]), (left, [179.87, 0.987])]),
            (-180.0, json!([west]), 0.5, 2.0, [-173.0, 0.7], vec![(right, [-172.87, 0.713]), (left, [-173.0, 0.7])]),
            (-180.0, json!([west]), 0.5, -5.0, [-180.0, 0.0], vec![(left, [-180.0, 0.0]), (right, [-179.87, 0.013])]),
            (180.0, json!([east, west]), 0.25, 4.9, [179.9, 0.495], vec![(right, [-179.97, 0.5015]), (left, [179.9, 0.495])]),
            (-180.0, json!([east, west]), 0.75, -4.9, [-179.9, 0.505], vec![(left, [179.97, 0.4985]), (right, [-179.9, 0.505])]),
        ] {
            let mut h = trail_harness(&[[0.0, 0.0], [4.0, 0.0]]);
            let shape = json!({"type": "MultiLineString", "coordinates": line});
            h.state_mut().run("edit.setGeometry", json!({"layer": "Trails", "row": 0, "geometry": shape})).unwrap();
            h.state_mut().run("map.projection", json!({"type": "globe"})).unwrap();
            let center = rustgis_engine::geom::lonlat_to_merc_unclamped(Coord::new(view, 0.0));
            h.state_mut().session.map_mut().camera = Camera::new(center, rustgis_engine::geom::MERCATOR_R / 1500.0);
            h.state_mut().run("labels.move", json!({"layer": "Trails", "row": 0, "along": along, "side": "left"})).unwrap();
            ridge(&mut h);
            let was = ridge_moved(&h).unwrap().at[0];
            let by = selection_screen(&h, [was + by, 0.0]).x - selection_screen(&h, [was, 0.0]).x;
            drag_ridge(&mut h, vec2(by, 0.0), egui::Modifiers::NONE);
            let mut check = |h: &TestUi<'_>, [x, share]: [f64; 2], how: &str| {
                let m = ridge_moved(h).unwrap();
                if (m.at[0] - x).abs() > 0.01 || (m.line.unwrap().along - share).abs() > 0.001 {
                    wrong.push(format!("{line} {how}: {m:?}, not {x} {share}"));
                }
            };
            check(&h, on, "dropped");
            for (key, on) in moves {
                ridge(&mut h);
                h.key_press(key);
                h.step();
                check(&h, on, &format!("{key:?}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// An arrow never sticks on a short spur between two parts that meet, wherever its steps land, from either
    /// side; nor at a part drawn the other way. Parts that meet elsewhere, round a ring, still have their gap.
    #[test]
    fn an_arrow_passes_a_short_spur_it_lands_on() {
        let mut h = trail_harness(&[[0.0, 2.0], [4.0, 2.0]]);
        let id = h.state().session.map().layer_by_name("Trails").unwrap().id;
        h.state_mut().session.map_mut().layer_mut(id).unwrap().labels.default.size = 10.0;
        // In points from here.
        let origin = selection_screen(&h, [2.0, 2.0]);
        let place = |h: &TestUi<'_>, (x, y): (f64, f64)| {
            let c = screen_to_lonlat(h.state(), h.state().map.view_rect.unwrap().0, origin + vec2(x as f32, y as f32)).unwrap();
            [c.x, c.y]
        };
        ridge(&mut h);
        drag_ridge(&mut h, vec2(12.0, 0.0), egui::Modifiers::NONE);
        let long = |parts: &[Vec<(f64, f64)>]| -> f64 {
            parts.iter().flat_map(|p| p.windows(2)).map(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1)).sum()
        };
        let (before, after) = (vec![(-100.0, 0.0), (0.0, 0.0)], |x: f64| vec![(x, 0.0), (100.0, 0.0)]);
        let ring = vec![(1.0, 0.0), (100.0, 0.0), (100.0, -60.0), (-100.0, -60.0), (-100.0, 0.0)];
        let spur = |l: f64| vec![before.clone(), vec![(0.0, 0.0), (0.0, l)], after(0.0)];
        let mut wrong = Vec::new();
        for (parts, passes) in [
            (spur(2.0), true),
            (spur(3.0), true),
            (vec![before.clone(), vec![(2.0, 0.0), (0.0, 0.0)], after(2.0)], true),
            (vec![before.clone(), ring], false),
        ] {
            let shape: Vec<Vec<_>> = parts.iter().map(|part| part.iter().map(|p| place(&h, *p)).collect()).collect();
            let shape = json!({"type": "MultiLineString", "coordinates": shape});
            h.state_mut().run("edit.setGeometry", json!({"layer": id, "row": 0, "geometry": shape})).unwrap();
            let (whole, second) = (long(&parts), long(&parts[..parts.len() - 1]));
            for (key, way) in [(egui::Key::ArrowRight, 1.0), (egui::Key::ArrowLeft, -1.0)] {
                for k in 0..4 {
                    let off = 4.0 + 3.325 * f64::from(k) / 4.0;
                    let along = if way > 0.0 { 100.0 - off } else { second + off } / whole;
                    h.state_mut().run("labels.move", json!({"layer": id, "row": 0, "along": along, "side": "left"})).unwrap();
                    ridge(&mut h);
                    for _ in 0..6 {
                        h.key_press(key);
                        h.step();
                    }
                    let at = f64::from(selection_screen(&h, ridge_moved(&h).unwrap().at).x - origin.x) * way;
                    if (at > 4.0) != passes {
                        wrong.push(format!("{parts:?} {key:?} from {off}: at {at}"));
                    }
                }
            }
        }
        assert!(wrong.is_empty(), "{} {wrong:#?}", wrong.len());
    }

    /// On the globe an arrow takes a label past its loop's start, where the loop's ends, one of them reached by
    /// a long edge, are only the same to within rounding.
    #[test]
    fn an_arrow_passes_a_loops_start_on_the_globe() {
        let mut stuck = Vec::new();
        for lon in [0.731, 1.462, 2.924, 3.655, 4.386] {
            let lat = 0.137;
            let mut h = trail_harness(&[[lon, lat], [lon + 10.0, lat], [lon + 10.0, lat + 9.0], [lon - 9.0, lat + 7.0], [lon, lat]]);
            h.state_mut().run("map.projection", json!({"type": "globe"})).unwrap();
            let center = rustgis_engine::geom::lonlat_to_merc_unclamped(Coord::new(lon + 0.3, lat + 0.7));
            h.state_mut().session.map_mut().camera = Camera::new(center, rustgis_engine::geom::MERCATOR_R / 6000.0);
            let put = |h: &mut TestUi<'_>, along: f64| {
                h.state_mut().run("labels.move", json!({"layer": "Trails", "row": 0, "along": along, "side": "left"})).unwrap();
                ridge(h);
            };
            put(&mut h, 0.02);
            drag_ridge(&mut h, vec2(12.0, 0.0), egui::Modifiers::NONE);
            // (The last edge comes back to the start from the north-west.)
            for (key, along, past) in [(egui::Key::ArrowLeft, 0.0001, 0.9..1.0), (egui::Key::ArrowRight, 0.9999, 0.0..0.1)] {
                put(&mut h, along);
                h.key_press(key);
                h.step();
                let now = ridge_moved(&h).unwrap().line.unwrap().along;
                if !past.contains(&now) || (now - along).abs() < 0.5 {
                    stuck.push(format!("{lon} {key:?}: {now}"));
                }
            }
        }
        assert!(stuck.is_empty(), "{stuck:#?}");
    }

    /// Where a projection's edge cuts a line, a label slid along either piece is kept on the line, dropped at the
    /// piece's end or short of it, is drawn there, and moves by the arrow keys as far as the edge.
    #[test]
    fn a_label_slides_along_a_line_its_maps_edge_cuts() {
        let robinson = json!({"type": "robinson"});
        let turned = json!({"type": "robinson +lon_0=180"});
        let over_180 = [[170.0, 10.0], [175.0, 11.0], [180.0, 12.0], [185.0, 13.0], [190.0, 14.0]];
        let back_over_180 = over_180.map(|[x, y]| [x - 360.0, y]);
        let over_0 = [[-10.0, 50.0], [-5.0, 51.0], [1.0, 52.0], [5.0, 53.0]];
        let mut wrong = Vec::new();
        for (projection, line, edge) in
            [(&robinson, &over_180[..], 180.0), (&robinson, &back_over_180[..], -180.0), (&turned, &over_0[..], 0.0)]
        {
            let (first, last) = (line[0][0], line[line.len() - 1][0]);
            for (along, by) in
                [(0.3, -10.0), (0.3, 10.0), (0.3, -300.0), (0.3, 300.0), (0.8, -10.0), (0.8, 10.0), (0.8, -300.0), (0.8, 300.0)]
            {
                let mut h = trail_harness(line);
                h.state_mut().run("map.projection", projection.clone()).unwrap();
                h.state_mut().run("labels.move", json!({"layer": "Trails", "row": 0, "along": along, "side": "left"})).unwrap();
                let at = ridge_moved(&h).unwrap().at;
                let center = h.state().session.map().to_map(Coord::new(at[0], at[1])).unwrap();
                h.state_mut().session.map_mut().camera = Camera::new(center, 25_000.0);
                h.state_mut().run("labels.move", json!({"layer": "Trails", "row": 0, "along": along, "side": "left"})).unwrap();
                // The place on the line it is drawn beside: short of its own near an end, by as much as its font is wide.
                let drawn = ridge(&mut h);
                let leg = line.windows(2).find(|w| (w[0][0]..=w[1][0]).contains(&at[0])).unwrap();
                let slope = (leg[1][1] - leg[0][1]) / (leg[1][0] - leg[0][0]);
                let (on, next) = (selection_screen(&h, at), selection_screen(&h, [at[0] + 0.5, at[1] + 0.5 * slope]));
                let way = (next - on).normalized();
                let short = (drawn - on).dot(way);
                if short.abs() > 20.0 {
                    wrong.push(format!("{first} {along} {by}: drawn at {drawn:?}, {short} points from its place at {on:?}"));
                }
                let was = on.x + way.x * short;
                drag_ridge(&mut h, vec2(by, 0.0), egui::Modifiers::NONE);
                // The ends of the piece it is on.
                let piece = if along < 0.5 { [first, edge] } else { [edge, last] };
                let mut check = |h: &mut TestUi<'_>, how: &str| {
                    let m = ridge_moved(h).unwrap();
                    let (x, y) = (m.at[0], m.at[1]);
                    let on = line.windows(2).find(|w| (w[0][0] - 1e-4..=w[1][0] + 1e-4).contains(&x));
                    let off = on.map(|w| y - w[0][1] - (w[1][1] - w[0][1]) * (x - w[0][0]) / (w[1][0] - w[0][0]));
                    let share = (x - first) / (last - first);
                    let place = selection_screen(h, m.at);
                    let label = ridge(h);
                    if off.is_none_or(|off| off.abs() > 0.05)
                        || x < piece[0] - 1e-4
                        || x > piece[1] + 1e-4
                        || (m.line.unwrap().along - share).abs() > 0.01
                        || (label - place).length() > 60.0
                    {
                        wrong.push(format!("{first} {along} {by} {how}: {m:?}, drawn at {label:?}, its place at {place:?}"));
                    }
                    (x, place.x)
                };
                let (x, now) = check(&mut h, "dropped");
                let end = if by > 0.0 { piece[1] } else { piece[0] };
                let there = if by.abs() > 100.0 { (x - end).abs() < 0.01 } else { (now - was - by).abs() < 3.0 };
                let mut missed = Vec::new();
                for (key, way) in [(egui::Key::ArrowLeft, -1.0), (egui::Key::ArrowRight, 1.0)] {
                    let before = ridge_moved(&h).unwrap().at[0];
                    h.key_press(key);
                    h.step();
                    let (after, _) = check(&mut h, &format!("{key:?}"));
                    // (Less than a step from the edge, it stays.)
                    let end = if way > 0.0 { piece[1] } else { piece[0] };
                    let (moved, left) = ((after - before) * way, (end - before) * way);
                    if moved < -0.01 || (left > 1.4 && moved < 0.5) {
                        missed.push(format!("{first} {along} {by} {key:?}: from {before} to {after}"));
                    }
                }
                if !there {
                    missed.push(format!("{first} {along} {by}: dropped at {x}, {} points along", now - was));
                }
                wrong.append(&mut missed);
            }
        }
        assert!(wrong.is_empty(), "{} {wrong:#?}", wrong.len());
    }

    /// A label far off its line is the arrow keys' while it is in view, though its place on the line isn't.
    #[test]
    fn an_arrow_moves_a_label_in_view_whose_line_is_not() {
        let mut h = trail_harness(&[[0.0, 2.0], [4.0, 2.0]]);
        h.state_mut().run("labels.placement", json!({"layer": "Trails", "lineOffset": 40})).unwrap();
        h.state_mut().run("labels.move", json!({"layer": "Trails", "row": 0, "along": 0.5, "side": "right"})).unwrap();
        drag_ridge(&mut h, vec2(10.0, 0.0), egui::Modifiers::NONE);
        ridge(&mut h);
        let line = |h: &TestUi<'_>| {
            let (m, rect) = (ridge_moved(h).unwrap(), h.state().map.view_rect.unwrap().0);
            lonlat_to_screen(h.state(), rect, Coord::new(m.at[0], m.at[1])).unwrap().y - rect.min.y
        };
        let up = f64::from(line(&h)) + 15.0;
        let camera = &mut h.state_mut().session.map_mut().camera;
        camera.center.y -= up * camera.res;
        let rect = h.state().map.view_rect.unwrap().0;
        assert!(line(&h) < 0.0 && rect.contains(ridge(&mut h)), "the line out of view, its label in it");
        let (was, moved) = (h.state().session.map().camera, ridge_moved(&h));
        // Held, it is pressed again before the map is drawn with the step before.
        for step in 0..4 {
            h.key_press(egui::Key::ArrowRight);
            h.step();
            assert_eq!(h.state().session.map().camera, was, "the map stays, step {step}");
        }
        assert_ne!(ridge_moved(&h), moved);
    }

    /// Once its class's labels don't slide, the label last slid is let go of: the arrow keys are the map's.
    #[test]
    fn the_arrow_keys_are_the_maps_once_sliding_is_off() {
        let mut h = trail_harness(&[[0.0, 2.0], [4.0, 2.0]]);
        drag_ridge(&mut h, vec2(20.0, 0.0), egui::Modifiers::NONE);
        h.state_mut().run("labels.class.update", json!({"layer": "Trails", "slide": false})).unwrap();
        ridge(&mut h);
        let (was, moved) = (h.state().session.map().camera, ridge_moved(&h));
        h.key_press(egui::Key::ArrowRight);
        h.step();
        assert!(h.state().session.map().camera != was && ridge_moved(&h) == moved);
    }

    /// A drag that doesn't slide its label is recorded as it was before labels could, for an older reader to run.
    #[test]
    fn only_a_drag_along_the_line_is_recorded_with_its_place_there() {
        let mut h = trail_harness(&[[0.0, 2.0], [4.0, 2.0]]);
        h.state_mut().ws.recording = Some(Vec::new());
        for (slide, keys) in [(false, egui::Modifiers::NONE), (true, egui::Modifiers::ALT), (true, egui::Modifiers::NONE)] {
            h.state_mut().run("labels.class.update", json!({"layer": "Trails", "slide": slide})).unwrap();
            drag_ridge(&mut h, vec2(20.0, -20.0), keys);
            let slid = slide && keys.is_none();
            assert_eq!(ridge_moved(&h).unwrap().line.is_some(), slid);
            let step = h.state().ws.recording.as_ref().unwrap().last().unwrap();
            assert_eq!(step.command, "labels.move");
            let given = ["along", "side"].map(|k| step.params.get(k).is_some());
            assert_eq!(given, [slid; 2], "{}", step.params);
        }
    }

    /// An arrow pressed as soon as the label classes are put in another order still steps by its own label's size.
    #[test]
    fn an_arrow_steps_by_its_own_labels_size_as_classes_are_reordered() {
        let mut h = trail_harness(&[[0.0, 2.0], [4.0, 2.0]]);
        h.state_mut().run("labels.class.add", json!({"layer": "Trails", "name": "Small", "where": "name = 'Ridge'"})).unwrap();
        h.state_mut().run("labels.placement", json!({"layer": "Trails", "class": "Small", "position": "curved"})).unwrap();
        h.state_mut().run("labels.class.update", json!({"layer": "Trails", "class": "Small", "slide": true})).unwrap();
        h.state_mut().run("labels.class.add", json!({"layer": "Trails", "name": "Large", "where": "name = 'Ridge'"})).unwrap();
        h.state_mut().run("labels.placement", json!({"layer": "Trails", "class": "Large", "position": "above"})).unwrap();
        let id = h.state().session.map().layer_by_name("Trails").unwrap().id;
        for c in &mut h.state_mut().session.map_mut().layer_mut(id).unwrap().labels.classes {
            c.field = "name".into();
            c.show_all = true;
            c.size = if c.name == "Small" { 8.0 } else { 40.0 };
        }
        let at = |h: &TestUi<'_>| {
            let m = h.state().session.map().layer(id).unwrap().labels.class("Small").unwrap().moved_label(1).copied().unwrap();
            lonlat_to_screen(h.state(), h.state().map.view_rect.unwrap().0, Coord::new(m.at[0], m.at[1])).unwrap().x
        };
        h.state_mut().run("labels.move", json!({"layer": id, "class": "Small", "row": 0, "along": 0.5, "side": "right"})).unwrap();
        ridge(&mut h);
        let to = hold_ridge_of(&mut h, vec2(18.0, 0.0), egui::Modifiers::NONE, |l| (l.size - 8.0).abs() < 0.1);
        selection_pointer(&mut h, to, Some(false), egui::Modifiers::NONE);
        ridge(&mut h);
        let was = at(&h);
        h.state_mut().run("labels.class.move", json!({"layer": id, "class": "Large", "to": 0})).unwrap();
        h.key_press(egui::Key::ArrowRight);
        h.step();
        let step = at(&h) - was;
        assert!((step - 8.0 * 1.33 / 4.0).abs() < 0.3, "{step}");
    }

    /// In a tilted view a label slides along a line that runs on behind the camera.
    #[test]
    fn a_label_slides_along_a_line_that_passes_the_camera() {
        let mut h = trail_harness(&[[2.0, -60.0], [2.0, 30.0]]);
        h.state_mut().run("map.setPitch", json!({"pitch": 60})).unwrap();
        ridge(&mut h);
        let rect = h.state().map.view_rect.unwrap().0;
        assert!(lonlat_to_screen(h.state(), rect, Coord::new(2.0, -60.0)).is_none(), "behind the camera");
        for (along, by) in [(None, 30.0), (Some(egui::Key::ArrowUp), 0.0)] {
            let was = ridge(&mut h);
            match along {
                None => drag_ridge(&mut h, vec2(0.0, by), egui::Modifiers::NONE),
                Some(key) => {
                    h.key_press(key);
                    h.step();
                }
            }
            assert!(ridge_moved(&h).expect("kept").line.is_some(), "{along:?}");
            let now = ridge(&mut h);
            assert!((now.y > was.y) == along.is_none() && now.y != was.y, "{along:?}: {was:?} {now:?}");
        }
    }

    /// A name its class puts short to fit is dragged as it is drawn once moved: in full.
    #[test]
    fn a_name_put_short_to_fit_is_dragged_in_full() {
        let scale = {
            let h = selection_harness();
            f64::from(selection_screen(&h, [1.0, 2.0]).x - selection_screen(&h, [0.0, 2.0]).x)
        };
        let mut h = trail_harness(&[[2.0, 2.0], [2.0 + 24.0 / scale, 2.0]]);
        let fit = json!({"layer": "Trails", "overrun": 0, "fit": "auto", "abbreviations": {"Ridge": "Rg"}});
        h.state_mut().run("labels.placement", fit).unwrap();
        let at = ridge(&mut h);
        let drawn = |h: &TestUi<'_>| h.state().map.labels.iter().map(|l| l.text.clone()).find(|t| t.starts_with('R'));
        assert_eq!(drawn(&h).as_deref(), Some("Rg"));
        for keys in [egui::Modifiers::NONE, egui::Modifiers::ALT] {
            let to = hold_ridge(&mut h, vec2(4.0, -8.0), keys);
            assert_eq!(h.state().map.moving_label.as_ref().unwrap().label.text, "Ridge", "{keys:?}");
            selection_pointer(&mut h, to, Some(false), keys);
            ridge(&mut h);
            assert_eq!(drawn(&h).as_deref(), Some("Ridge"), "{keys:?}");
            h.state_mut().run("edit.undo", json!({})).unwrap();
            ridge(&mut h);
        }
        assert!(at.is_finite());
    }

    /// The arrow keys are the map's but while a label just slid is in view: none pressed, with Shift,
    /// once it is out of view, and after a click on the map or another tool.
    #[test]
    fn the_arrow_keys_are_the_maps_without_a_slid_label_in_view() {
        let mut h = trail_harness(&[[0.0, 2.0], [4.0, 2.0]]);
        let camera = |h: &TestUi<'_>| h.state().session.map().camera;
        let press = |h: &mut TestUi<'_>, keys: egui::Modifiers| {
            ridge(h);
            let (was, moved) = (camera(h), ridge_moved(h));
            let key =
                |pressed| egui::Event::Key { key: egui::Key::ArrowRight, physical_key: None, pressed, repeat: false, modifiers: keys };
            h.event(egui::Event::ModifiersChanged(keys));
            h.event(key(true));
            h.step();
            h.event(key(false));
            h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
            h.step();
            (camera(h) != was, ridge_moved(h) != moved)
        };
        const NONE: egui::Modifiers = egui::Modifiers::NONE;
        drag_ridge(&mut h, vec2(20.0, 0.0), NONE);
        assert_eq!(press(&mut h, NONE), (false, true), "the label's");
        assert_eq!(press(&mut h, egui::Modifiers::SHIFT), (true, false), "Shift turns the map");
        h.state_mut().run("map.resetNorth", json!({})).unwrap();
        // A click on the map lets go of it.
        let away = ridge(&mut h) + vec2(0.0, 150.0);
        selection_pointer(&mut h, away, Some(true), NONE);
        selection_pointer(&mut h, away, Some(false), NONE);
        assert_eq!(press(&mut h, NONE), (true, false), "let go of");
        // So does another tool.
        drag_ridge(&mut h, vec2(20.0, 0.0), NONE);
        for tool in ["explore", "moveLabel"] {
            h.state_mut().run("tool.set", json!({"tool": tool})).unwrap();
            h.step();
        }
        assert_eq!(press(&mut h, NONE), (true, false), "another tool");
        // Out of view, it isn't moved.
        drag_ridge(&mut h, vec2(20.0, 0.0), NONE);
        ridge(&mut h);
        h.state_mut().run("map.goToXY", json!({"lon": 60, "lat": 2})).unwrap();
        for _ in 0..30 {
            h.step();
        }
        let (was, moved) = (camera(&h), ridge_moved(&h));
        h.event(egui::Event::Key { key: egui::Key::ArrowRight, physical_key: None, pressed: true, repeat: false, modifiers: NONE });
        h.step();
        assert!(camera(&h) != was && ridge_moved(&h) == moved, "out of view");
    }

    /// #1321: the double-click delay applies to the map too, and its 1.2 s ceiling holds however
    /// slow the frames: two clicks 1.5 s apart at 0.75 s a frame stay two, and don't zoom.
    #[test]
    fn map_clicks_past_the_double_click_ceiling_do_not_zoom() {
        let app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 860.0)).with_step_dt(0.75).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(6);
        let at = h.state().map.view_rect.unwrap().0.center();
        let res = h.state().session.map().camera.res;
        crate::click_in_one_frame(&mut h, at, 0.75);
        crate::click_in_one_frame(&mut h, at, 1.5);
        assert_eq!(h.state().session.map().camera.res, res, "two separate clicks");
        crate::click_in_one_frame(&mut h, at, 1.0);
        assert_eq!(h.state().session.map().camera.res, res / 2.0, "a double-click inside the ceiling zooms in");
    }

    #[test]
    fn selection_tools_polygon_menu_repeat_and_fixed_default() {
        use egui_kittest::kittest::Queryable;
        let mut h = selection_harness();
        h.get_by_label("Select options").click();
        h.run();
        h.get_by_label("Select by Polygon").click();
        h.run();
        assert_eq!(h.state().session.tool, Tool::SelectPolygon);
        let camera = h.state().session.map().camera;
        let layers = h.state().session.map().layers.len();
        for _ in 0..2 {
            for point in [[0., 0.], [3., 0.], [3., 1.], [1., 1.], [1., 3.], [0., 3.]] {
                selection_click(&mut h, point);
            }
            selection_click(&mut h, [0., 0.]);
            assert_eq!(selection_rows(&h), vec![0, 2]);
            assert_eq!(h.state().session.tool, Tool::SelectPolygon);
            assert!(h.state().map.sketch.is_empty());
            assert!(h.state().map.selection_gesture.is_none());
            assert_eq!(h.state().session.map().camera, camera);
            assert_eq!(h.state().session.map().layers.len(), layers);
            assert_eq!(h.state().session.map().layer_by_name("Points").unwrap().dataset.features.len(), 4);
        }
        h.get_by_label("Select").click();
        h.run();
        assert_eq!(h.state().session.tool, Tool::Select);
        selection_click(&mut h, [2., 2.]);
        assert_eq!(selection_rows(&h), vec![1]);
    }

    /// An Explore click on empty map clears a selection, and with nothing selected gives no
    /// "nothing is selected" error notice.
    #[test]
    fn explore_click_on_empty_map_clears_without_a_notice() {
        let mut h = selection_harness();
        h.state_mut().run("tool.set", json!({"tool": "explore"})).unwrap();
        let mark = h.state().session.notice_mark();
        selection_click(&mut h, [3.5, 1.5]);
        assert!(selection_rows(&h).is_empty());
        h.state_mut().run("select.rows", json!({"layer": "Points", "rows": [1]})).unwrap();
        // A second empty click, elsewhere, with a row selected: it clears the selection.
        selection_click(&mut h, [1.0, 3.5]);
        assert!(selection_rows(&h).is_empty(), "an empty click clears the selection");
        let errors: Vec<_> = h.state().session.notices_since(mark).iter().filter(|n| n.error).map(|n| n.text.clone()).collect();
        assert!(errors.is_empty(), "no error notice: {errors:?}");
    }

    /// An Explore click on empty map that only asks a WMS layer clears a selection too, and with
    /// nothing selected gives no "nothing is selected" error notice.
    #[test]
    fn explore_click_asking_only_wms_clears_without_a_notice() {
        let _turn = crate::fetching::turn();
        use rustgis_engine::render::rustgis_tiles::cache;
        let (send, requests) = std::sync::mpsc::channel();
        // Hold only identify requests: a fast network failure used to close the popup in the
        // release frame, before the assertion. Tile fetches never reach a real server either.
        cache::set_fetcher(move |url, done| {
            let lower = url.to_ascii_lowercase();
            if lower.contains("request=getcapabilities") || lower.contains("request=getfeatureinfo") {
                send.send((url, done)).unwrap();
            } else {
                done(Err("tile fixture failure".into()));
            }
        });
        let mut h = selection_harness();
        let url = "https://wms.example.org/?SERVICE=WMS&VERSION=1.3.0&REQUEST=GetMap&LAYERS=over&STYLES=&CRS=EPSG:3857&BBOX={bbox-epsg-3857}&WIDTH=256&HEIGHT=256&FORMAT=image%2Fpng";
        h.state_mut().run("map.addTiles", json!({"url": url, "name": "Over", "overlay": true})).unwrap();
        h.state_mut().run("map.popupMode", json!({"mode": "visible"})).unwrap();
        h.state_mut().run("tool.set", json!({"tool": "explore"})).unwrap();
        let mark = h.state().session.notice_mark();
        selection_click(&mut h, [3.5, 1.5]);
        assert!(h.state().map.popup.is_some(), "the click asks the WMS layer");
        assert!(selection_rows(&h).is_empty());
        let (asked, done) = requests.try_recv().unwrap();
        assert!(asked.to_ascii_lowercase().contains("request=getcapabilities"));
        done(Err("WMS fixture failure".into()));
        h.step();
        assert!(h.state().map.popup.is_none(), "the completed failure closes the empty popup");
        h.state_mut().run("select.rows", json!({"layer": "Points", "rows": [1]})).unwrap();
        selection_click(&mut h, [1.0, 3.5]);
        assert!(selection_rows(&h).is_empty(), "the click clears the selection");
        assert!(h.state().map.popup.is_some(), "the second click asks the WMS layer");
        let (_, done) = requests.try_recv().unwrap();
        done(Err("WMS fixture failure".into()));
        h.step();
        assert!(h.state().map.popup.is_none());
        assert!(selection_rows(&h).is_empty());
        let failures = h.state().session.notices_since(mark).iter().filter(|n| n.error && n.text.contains("WMS fixture failure")).count();
        assert_eq!(failures, 2, "both WMS failures completed before checking notices");
        let refused = h.state().session.notices_since(mark).iter().any(|n| n.error && n.text.contains("nothing is selected"));
        assert!(!refused, "no \"nothing is selected\" notice");
    }

    #[test]
    fn selection_tools_polygon_survives_camera_and_viewport_changes() {
        let mut h = selection_harness();
        h.state_mut().run("tool.set", json!({"tool": "selectPolygon"})).unwrap();
        for point in [[0., 0.], [3., 0.], [3., 1.]] {
            selection_click(&mut h, point);
        }
        let sketch = h.state().map.sketch.clone();
        h.state_mut().session.map_mut().camera.center.x += 1000.0;
        h.step();
        assert_eq!(h.state().map.sketch, sketch, "camera movement preserves polygon vertices");
        assert!(h.state().map.selection_gesture.is_some());

        let rect = h.state().map.view_rect.unwrap().0;
        cancel_changed_selection(h.state_mut(), rect.translate(vec2(8.0, 0.0)));
        assert_eq!(h.state().map.sketch, sketch, "viewport movement preserves polygon vertices");
        assert!(h.state().map.selection_gesture.is_some());

        for point in [[1., 1.], [1., 3.], [0., 3.], [0., 0.]] {
            selection_click(&mut h, point);
        }
        assert_eq!(selection_rows(&h), vec![0, 2]);
        assert!(h.state().map.sketch.is_empty());
        assert!(h.state().map.selection_gesture.is_none());
    }

    #[test]
    fn selection_tools_lasso_release_and_modifiers() {
        let mut h = selection_harness();
        h.state_mut().run("tool.set", json!({"tool": "selectLasso"})).unwrap();
        let points = [[0., 0.], [3., 0.], [3., 1.], [1., 1.], [1., 3.], [0., 3.]];
        for modifiers in [
            egui::Modifiers::NONE,
            egui::Modifiers { shift: true, ..egui::Modifiers::NONE },
            egui::Modifiers { ctrl: true, command: true, ..egui::Modifiers::NONE },
        ] {
            let at = selection_screen(&h, points[0]);
            selection_pointer(&mut h, at, Some(true), modifiers);
            for point in &points[1..5] {
                let at = selection_screen(&h, *point);
                selection_pointer(&mut h, at, None, modifiers);
            }
            // The final corner appears only in the release frame.
            let at = selection_screen(&h, points[5]);
            selection_pointer(&mut h, at, Some(false), modifiers);
            assert_eq!(selection_rows(&h), if modifiers.ctrl { vec![] } else { vec![0, 2] });
            assert!(h.state().map.sketch.is_empty());
            assert!(h.state().map.drag.is_none());
            assert_eq!(h.state().session.tool, Tool::SelectLasso);
        }
    }

    /// Map-only relay captures hide the editor; ordinary and later frames retain it.
    /// Set the capture flag after logic, as the relay does, without opening a listener.
    #[test]
    fn radius_entry_respects_map_only_capture() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.run("tool.set", json!({"tool":"selectRadius"})).unwrap();
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 860.0)).build_ui_state(
            |ui, (app, hide): &mut (RustGisApp, bool)| {
                app.logic(ui.ctx());
                app.map.hide_overlays = *hide;
                app.ui(ui);
            },
            (app, false),
        );
        h.run();
        assert!(h.query_by_label("Radius").is_some());
        h.state_mut().0.map.radius_text = "1000".into();
        h.state_mut().0.ui.measurement_imperial = true;
        h.state_mut().1 = true;
        h.run();
        assert!(h.query_by_label("Radius").is_none(), "map-only snapshots hide the radius editor");
        assert_eq!(
            crate::measure_units::parse_distance(&h.state().0.map.radius_text, true).unwrap(),
            Some(1000.0),
            "hidden controls preserve the entered physical distance"
        );
        h.state_mut().1 = false;
        h.run();
        assert!(h.query_by_label("Radius").is_some(), "normal selection keeps its editor");
    }

    #[test]
    fn explore_identify_preparation_failure_is_reported_once() {
        let mut h = selection_harness();
        h.state_mut().run("tool.set", json!({"tool":"explore"})).unwrap();
        h.state_mut().session.registry.commands.retain(|c| c.id != "identify");
        let mark = h.state().session.notice_mark();
        selection_click(&mut h, [0.5, 0.5]);
        let errors: Vec<_> = h.state().session.notices_since(mark).iter().filter(|n| n.error).collect();
        assert_eq!(errors.len(), 1, "an Explore preparation failure must produce one error notice");
        assert!(errors[0].text.contains("identify"), "the notice names the refused command");
        assert!(h.state().map.popup.is_none());
    }

    /// A command refused after UI validation is reported once by the app dispatcher.
    #[test]
    fn typed_radius_command_failure_is_reported_once() {
        let mut h = selection_harness();
        h.state_mut().run("tool.set", json!({"tool":"selectRadius"})).unwrap();
        h.state_mut().map.radius_text = "1 km".into();
        h.state_mut().session.registry.commands.retain(|c| c.id != "select.byRadius");
        let mark = h.state().session.notice_mark();
        selection_click(&mut h, [0.5, 0.5]);
        let errors: Vec<_> = h.state().session.notices_since(mark).iter().filter(|n| n.error).collect();
        assert_eq!(errors.len(), 1, "a command refusal must produce one error notice");
        assert!(errors[0].text.contains("select.byRadius"), "the notice names the refused command");
        assert!(selection_rows(&h).is_empty());
    }

    /// A double-click with a typed radius selects once: the second click of the pair is the
    /// double-click, which the tool takes without selecting again.
    #[test]
    fn typed_radius_double_click_selects_once() {
        let mut h = selection_harness();
        h.state_mut().run("tool.set", json!({"tool":"selectRadius"})).unwrap();
        h.state_mut().map.radius_text = "1000".into();
        h.run();
        let depth = h.state().session.undo_depth();
        selection_click(&mut h, [0.5, 0.5]);
        selection_click(&mut h, [0.5, 0.5]);
        assert_eq!(h.state().session.undo_depth(), depth + 1, "one selection step for the pair");
    }

    /// A click whose radius was refused keeps no mode: a quick same-mode click after the radius is
    /// fixed still selects.
    #[test]
    fn typed_radius_refused_click_keeps_no_mode() {
        let mut h = selection_harness();
        h.state_mut().run("tool.set", json!({"tool":"selectRadius"})).unwrap();
        h.state_mut().map.radius_text = "99999 km".into();
        h.run();
        let at = selection_screen(&h, [0.5, 0.5]);
        selection_pointer(&mut h, at, Some(true), egui::Modifiers::NONE);
        selection_pointer(&mut h, at, Some(false), egui::Modifiers::NONE);
        assert!(selection_rows(&h).is_empty(), "over 5,000 km is refused");
        h.state_mut().map.radius_text = "1000".into();
        selection_pointer(&mut h, at, Some(true), egui::Modifiers::NONE);
        selection_pointer(&mut h, at, Some(false), egui::Modifiers::NONE);
        assert_eq!(selection_rows(&h), vec![0]);
    }

    /// Another tool in between ends a radius click's mode: a quick same-mode radius click after
    /// switching back still selects.
    #[test]
    fn typed_radius_mode_ends_with_another_tool() {
        let mut h = selection_harness();
        h.state_mut().run("tool.set", json!({"tool":"selectRadius"})).unwrap();
        h.state_mut().map.radius_text = "1000".into();
        h.run();
        let at = selection_screen(&h, [0.5, 0.5]);
        selection_pointer(&mut h, at, Some(true), egui::Modifiers::NONE);
        selection_pointer(&mut h, at, Some(false), egui::Modifiers::NONE);
        assert_eq!(selection_rows(&h), vec![0]);
        h.state_mut().run("select.clear", json!({})).unwrap();
        h.state_mut().run("tool.set", json!({"tool":"explore"})).unwrap();
        h.step();
        assert!(h.state().map.radius_click.is_none(), "another tool ends it");
        h.state_mut().run("tool.set", json!({"tool":"selectRadius"})).unwrap();
        selection_pointer(&mut h, at, Some(true), egui::Modifiers::NONE);
        selection_pointer(&mut h, at, Some(false), egui::Modifiers::NONE);
        assert_eq!(selection_rows(&h), vec![0], "the quick click after switching back selects");
    }

    /// A quick second click with another mode (Ctrl to remove) is its own selection, though egui
    /// reads the pair as a double-click.
    #[test]
    fn typed_radius_quick_click_with_another_mode_selects_again() {
        let mut h = selection_harness();
        h.state_mut().run("tool.set", json!({"tool":"selectRadius"})).unwrap();
        h.state_mut().map.radius_text = "1000".into();
        h.run();
        let at = selection_screen(&h, [0.5, 0.5]);
        selection_pointer(&mut h, at, Some(true), egui::Modifiers::NONE);
        selection_pointer(&mut h, at, Some(false), egui::Modifiers::NONE);
        assert_eq!(selection_rows(&h), vec![0]);
        selection_pointer(&mut h, at, Some(true), egui::Modifiers::COMMAND);
        selection_pointer(&mut h, at, Some(false), egui::Modifiers::COMMAND);
        assert!(selection_rows(&h).is_empty(), "the Ctrl click removed it: {:?}", selection_rows(&h));
    }

    /// A circle near a local projection's boundary has valid extrema but an invalid arc.
    #[test]
    fn typed_radius_rejects_the_same_projection_boundary_as_drag() {
        let mut h = selection_harness();
        h.state_mut().run("tool.set", json!({"tool":"selectRadius"})).unwrap();
        h.state_mut().run("select.rows", json!({"layer":"Points", "rows":[0]})).unwrap();
        h.state_mut().run("map.projection", json!({"type":"local:0,45"})).unwrap();
        h.state_mut().run("map.zoomToExtent", json!({"extent":[4,-61,6,-59]})).unwrap();
        h.run();
        let center = Coord::new(5.0, -60.0);
        let rect = h.state().map.view_rect.unwrap().0;
        assert!(validate_radius(h.state(), center, 2_250_000.0).is_ok(), "four extrema alone miss the projection boundary crossing");
        assert!(radius_outline(h.state(), rect, center, 2_250_000.0).is_err(), "dragging rejects the sampled arc");
        h.state_mut().map.radius_text = "2250 km".into();
        let mark = h.state().session.notice_mark();
        selection_click(&mut h, [5.0, -60.0]);
        let errors: Vec<_> = h.state().session.notices_since(mark).iter().filter(|n| n.error).collect();
        assert_eq!(errors.len(), 1, "typed circles must reject the same unsupported arc as a drag");
        assert_eq!(errors[0].text, invalid_selection());
        assert_eq!(selection_rows(&h), vec![0], "invalid input preserves selection");
    }

    /// Typed distances reach the real map handler in metres, preserve fractional values,
    /// and obey the same add/remove modifiers as dragged radii.
    #[test]
    fn selection_tools_typed_radius_clicks_and_validation() {
        use egui_kittest::kittest::Queryable;
        let mut h = selection_harness();
        h.state_mut().run("tool.set", json!({"tool":"selectRadius"})).unwrap();
        h.run();
        h.get_by_label("Radius").click();
        h.run();
        h.event(egui::Event::Text("120.125 km".into()));
        h.step();
        selection_click(&mut h, [0.5, 0.5]);
        assert_eq!(selection_rows(&h), vec![0]);
        assert_eq!(crate::measure_units::parse_distance(&h.state().map.radius_text, false).unwrap(), Some(120125.0));
        let at = selection_screen(&h, [2.5, 0.5]);
        let add = egui::Modifiers { shift: true, ..egui::Modifiers::NONE };
        selection_pointer(&mut h, at, Some(true), add);
        selection_pointer(&mut h, at, Some(false), add);
        assert_eq!(selection_rows(&h), vec![0, 2]);
        let remove = egui::Modifiers { ctrl: true, command: true, ..egui::Modifiers::NONE };
        selection_pointer(&mut h, at, Some(true), remove);
        selection_pointer(&mut h, at, Some(false), remove);
        assert_eq!(selection_rows(&h), vec![0]);
        h.state_mut().map.radius_text = "NaN".into();
        let mark = h.state().session.notice_mark();
        selection_click(&mut h, [2., 2.]);
        assert_eq!(selection_rows(&h), vec![0]);
        assert_eq!(h.state().session.notices_since(mark).iter().filter(|n| n.error && n.text.contains("positive distance")).count(), 1);
        h.state_mut().map.radius_text = "1000".into();
        h.state_mut().ui.measurement_imperial = true;
        h.step();
        assert_eq!(crate::measure_units::parse_distance(&h.state().map.radius_text, true).unwrap(), Some(1000.0));
    }

    /// Steps frames until the read queue is idle, for a search that lands on the frame after its thread ends.
    fn radius_search_settles(h: &mut egui_kittest::Harness<'_, RustGisApp>) {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        h.step();
        while crate::readjob::under_way(h.state()).is_some() {
            assert!(std::time::Instant::now() < end, "the radius search never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the worker's completion is delivered by a real frame
            h.step();
        }
    }

    /// Select by Radius searches off the frame (#3241): by the drag and by the typed centre, Cancel keeps
    /// the selection, a layer changed meanwhile refuses the result, and otherwise it lands.
    #[test]
    fn radius_selection_runs_off_the_frame_and_cancel_keeps_the_selection() {
        for typed in [false, true] {
            for outcome in ["land", "cancel", "stale"] {
                let mut h = selection_harness();
                h.state_mut().reads_off_frame = true;
                h.state_mut().run("select.rows", json!({"layer": "Points", "rows": [3]})).unwrap();
                h.state_mut().run("tool.set", json!({"tool": "selectRadius"})).unwrap();
                let mark = h.state().session.notice_mark();
                let label = format!("{typed} {outcome}");
                if typed {
                    h.state_mut().map.radius_text = "100 km".into();
                    selection_click(&mut h, [0.5, 0.5]);
                } else {
                    let center = selection_screen(&h, [0.5, 0.5]);
                    selection_pointer(&mut h, center, Some(true), egui::Modifiers::NONE);
                    let end = selection_screen(&h, [1.5, 0.5]);
                    selection_pointer(&mut h, end, None, egui::Modifiers::NONE);
                    selection_pointer(&mut h, end, Some(false), egui::Modifiers::NONE);
                }
                // The search is under way, not done on the frame that asked for it.
                assert!(crate::readjob::showing(h.state()), "{label}: no read under way");
                assert_eq!(selection_rows(&h), vec![3], "{label}: selected on the frame");
                let mut kept = vec![3];
                match outcome {
                    "cancel" => h.state().reads.cancel_for_tests(),
                    "stale" => {
                        let point = json!({"type": "Point", "coordinates": [0.5, 0.5]});
                        h.state_mut().run("edit.addFeature", json!({"layer": "Points", "geometry": point})).unwrap();
                        // The new feature is the selection now: the refused result leaves it.
                        kept = selection_rows(&h);
                    }
                    _ => {}
                }
                radius_search_settles(&mut h);
                let said: Vec<String> = h.state().session.notices_since(mark).iter().map(|n| n.text.clone()).collect();
                let has = |text: &str| said.iter().any(|n| n.contains(text));
                match outcome {
                    "land" => assert_eq!(selection_rows(&h), vec![0], "{label}: {said:?}"),
                    "cancel" => {
                        assert_eq!(selection_rows(&h), kept, "{label}");
                        assert!(has("Select by Radius was cancelled"), "{label}: {said:?}");
                    }
                    _ => {
                        assert_eq!(selection_rows(&h), kept, "{label}");
                        assert!(has("changed while Select by Radius searched"), "{label}: {said:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn selection_tools_radius_release_metric_and_plain_clicks() {
        let mut h = selection_harness();
        h.state_mut().run("tool.set", json!({"tool": "selectRadius"})).unwrap();
        let camera = h.state().session.map().camera;
        for _ in 0..2 {
            let center = selection_screen(&h, [0.5, 0.5]);
            selection_pointer(&mut h, center, Some(true), egui::Modifiers::NONE);
            let intermediate = selection_screen(&h, [3., 0.5]);
            selection_pointer(&mut h, intermediate, None, egui::Modifiers::NONE);
            let preview = h.state().map.radius_preview.as_ref().expect("live radius outline");
            assert!(!preview.2.is_empty());
            let sketch = &h.state().map.sketch;
            let expected = radius_distance_m(sketch[0], sketch[1]).unwrap();
            assert!((preview.1 - expected).abs() < 0.01);
            let end = selection_screen(&h, [1.5, 0.5]);
            selection_pointer(&mut h, end, Some(false), egui::Modifiers::NONE);
            assert_eq!(selection_rows(&h), vec![0]);
            assert_eq!(h.state().session.tool, Tool::SelectRadius);
            assert!(h.state().map.radius_preview.is_none());
            assert!(crate::measure_units::parse_distance(&h.state().map.radius_text, false).unwrap().is_some());
        }
        h.state_mut().map.radius_text.clear();
        for tool in ["selectLasso", "selectRadius"] {
            h.state_mut().run("tool.set", json!({"tool": tool})).unwrap();
            selection_click(&mut h, [2., 2.]);
            selection_click(&mut h, [2., 2.]);
            assert_eq!(selection_rows(&h), vec![0]);
            assert_eq!(h.state().session.map().camera, camera);
        }
    }

    #[test]
    fn selection_tools_cancelled_drag_cannot_commit_on_release() {
        let mut h = selection_harness();
        h.state_mut().run("select.rows", json!({"layer": "Points", "rows": [3]})).unwrap();
        for tool in ["selectLasso", "selectRadius"] {
            for cancel in ["same", "direct", "camera", "projection", "escape"] {
                h.state_mut().run("tool.set", json!({"tool": tool})).unwrap();
                let start = selection_screen(&h, [0., 0.]);
                let end = selection_screen(&h, [3., 3.]);
                selection_pointer(&mut h, start, Some(true), egui::Modifiers::NONE);
                selection_pointer(&mut h, end, None, egui::Modifiers::NONE);
                assert!(h.state().map.selection_gesture.is_some());
                assert!(h.state_mut().run("tool.set", json!({"tool": "not-a-tool"})).is_err());
                assert!(h.state().map.selection_gesture.is_some());
                match cancel {
                    "same" => {
                        h.state_mut().run("tool.set", json!({"tool": tool})).unwrap();
                    }
                    "direct" => h.state_mut().session.tool = Tool::Select,
                    "camera" => h.state_mut().session.map_mut().camera.center.x += 1.0,
                    "projection" => {
                        h.state_mut().run("map.projection", json!({"type": "robinson"})).unwrap();
                    }
                    _ => h.event(egui::Event::Key {
                        key: egui::Key::Escape,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    }),
                }
                h.step();
                selection_pointer(&mut h, end, Some(false), egui::Modifiers::NONE);
                assert_eq!(selection_rows(&h), vec![3], "{tool}: {cancel}");
                assert!(h.state().map.selection_gesture.is_none());
                assert!(h.state().map.drag.is_none());
                h.state_mut().run("map.projection", json!({"type": "mercator"})).unwrap();
                h.step();
            }
        }
    }

    #[test]
    fn a_globe_visibility_preview_drops_the_old_labels() {
        let mut app = RustGisApp::with_sample();
        app.run("map.body", json!({"name": "moon", "basemap": false})).expect("Moon");
        app.run("map.projection", json!({"type": "globe"})).expect("globe");
        let mut h = egui_kittest::Harness::builder().with_size(vec2(900.0, 550.0)).with_max_steps(10_000).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while h.state().map.key.is_none() || h.state().map.drawing() {
            assert!(std::time::Instant::now() < end, "exact globe frame did not arrive");
            std::thread::sleep(std::time::Duration::from_millis(2)); // test-wait: legacy polling for the exact globe frame
            h.step();
        }
        assert!(!h.state().map.labels.is_empty(), "the sample has labels");
        h.state_mut().run("layer.visibility", json!({"layer": "Countries", "visible": false})).expect("hide countries");
        h.step();
        assert!(h.state().map.labels.is_empty(), "the preview kept labels from the old visibility state");
    }

    /// A frame is kept only through changes that leave the same layers shown in the same order.
    #[test]
    fn the_shown_layers_change_with_visibility_order_and_tile_placement_not_style() {
        let mut app = RustGisApp::with_sample();
        app.run("map.addTiles", json!({"url": "http://127.0.0.1:9/{z}/{x}/{y}.png", "name": "Offline"})).expect("tile layer");
        let before = shown_layers(&app.session);
        app.run("layer.transparency", json!({"layer": "Countries", "value": 50})).expect("transparency");
        assert_eq!(shown_layers(&app.session), before, "a style change");
        let top = app.session.map().layers.first().map(|l| l.id);
        app.session.map_mut().tiles[0].over = top;
        assert_ne!(shown_layers(&app.session), before, "a tile layer moved over a map layer");
        app.session.map_mut().tiles[0].over = None;
        app.session.map_mut().tiles[0].time_hidden = true;
        assert_ne!(shown_layers(&app.session), before, "a tile layer hidden by the time slider");
        app.session.map_mut().tiles[0].time_hidden = false;
        app.session.map_mut().graticule = !app.session.map().graticule;
        assert_ne!(shown_layers(&app.session), before, "the graticule turned on or off");
        app.session.map_mut().graticule = !app.session.map().graticule;
        app.session.map_mut().layers.swap(0, 1);
        assert_ne!(shown_layers(&app.session), before, "layers reordered");
        app.session.map_mut().layers.swap(0, 1);
        assert_eq!(shown_layers(&app.session), before, "back as they were");
        app.run("layer.visibility", json!({"layer": "Countries", "visible": false})).expect("hide");
        assert_ne!(shown_layers(&app.session), before, "a layer hidden");

        // Pixels read again, though the new ones lie where the old ones did.
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 1.0, pixel_height: -1.0 };
        let image = Raster::new("image", 1, 1, vec![vec![1.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Byte").unwrap();
        let id = app.session.map_mut().add_raster("image", rustgis_engine::map::RasterLayer::from_path(image, "image.tif"));
        let before = shown_layers(&app.session);
        app.session.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().reset_replacement_read();
        assert_ne!(shown_layers(&app.session), before, "a raster read again");
    }

    /// A flat map's exact frame after a pan or zoom is drawn off the UI thread (#1750): its last
    /// frame stays on screen (no preview) while the worker draws, moving again stops the worker,
    /// and the frame for where the map rests arrives.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_flat_maps_settled_frame_is_drawn_off_the_ui_thread() {
        let _turn = crate::fetching::turn();
        let app = RustGisApp::with_sample();
        let mut h =
            egui_kittest::Harness::builder().with_size(vec2(900.0, 550.0)).with_step_dt(0.000_05).with_max_steps(10_000).build_ui_state(
                |ui, app: &mut RustGisApp| {
                    let ctx = ui.ctx().clone();
                    app.logic(&ctx);
                    app.ui(ui);
                },
                app,
            );
        let cam_of = |st: &RustGisApp| {
            let c = st.session.map().camera;
            ((c.center.x * 100.0) as i64, (c.center.y * 100.0) as i64)
        };
        let exact = |h: &mut egui_kittest::Harness<'_, RustGisApp>, what: &str| {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
            loop {
                h.step();
                let st = h.state();
                if st.map.key.is_some_and(|k| k.rev == st.session.revision && !k.draft && (k.cam.0, k.cam.1) == cam_of(st))
                    && !st.map.tilt_settle.busy()
                {
                    break;
                }
                assert!(std::time::Instant::now() < end, "{what}");
                std::thread::sleep(std::time::Duration::from_millis(2)); // test-wait: legacy polling for the settled flat frame
            }
        };
        exact(&mut h, "the first frame did not arrive");
        assert!(h.state().session.map().tiles.is_empty(), "the sample has no tile layers");
        // A pan (the camera moved as a drag moves it, not by a command, which changes the map's
        // revision) come to rest: the frame is drawn on the worker, the last one stays meanwhile.
        let before = h.state().map.key.expect("a frame");
        let shift = |h: &mut egui_kittest::Harness<'_, RustGisApp>, px: f64| {
            let cam = &mut h.state_mut().session.map_mut().camera;
            cam.center.x += cam.res * px;
        };
        shift(&mut h, 200.0);
        h.step();
        assert!(h.state().map.tilt_settle.busy(), "the pan's frame is drawn on the worker");
        assert_eq!(h.state().map.key, Some(before), "the last frame stays on screen, no preview");
        // Moving again stops it; once the map rests, the frame for where it is arrives.
        h.state_mut().map.last_interaction = f64::MAX;
        shift(&mut h, 150.0);
        h.step();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while h.state().map.tilt_settle.busy() {
            assert!(std::time::Instant::now() < end, "the stopped frame never came back");
            std::thread::sleep(std::time::Duration::from_millis(2)); // test-wait: legacy polling for the stopped frame
            h.step();
        }
        h.state_mut().map.last_interaction = -10.0;
        exact(&mut h, "the frame of the resting map did not arrive");
        assert_eq!(h.state().map.key.map(|k| k.rev), Some(before.rev));
    }

    /// #1750: zooming a flat map out uncovers the edges of its last frame, and the frame that
    /// fills them was drawn on the UI thread, stopping the window every few steps of the zoom
    /// (a detailed layer takes tens of milliseconds a frame). It is drawn on a worker: the last
    /// frame stays, shrunk, and the new one is swapped in mid-motion when it lands.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_moving_flat_maps_gap_frame_is_drawn_off_the_ui_thread() {
        let _turn = crate::fetching::turn();
        let app = RustGisApp::with_sample();
        // Give the map widget a fixed viewport so changes in surrounding UI cannot request a redraw.
        let mut h = egui_kittest::Harness::builder()
            .with_size(vec2(900.0, 550.0))
            .with_context_setup(|ctx| crate::theme::install_fonts(ctx, &[], None))
            .build_ui_state(|ui, app| show(app, ui), app);
        let before = h.state().map.key.expect("the first frame");
        assert!(!before.draft && !h.state().map.drawing());
        // The wheel zooming out, mid-gesture (the camera moved as the wheel moves it, not by a
        // command, which changes the map's revision): the frame no longer covers the view.
        h.state_mut().map.last_interaction = f64::MAX;
        h.state_mut().session.map_mut().camera.res *= 2.0;
        let res = h.state().session.map().camera.res;
        h.step();
        let gap = h.state().map.motion_frame.key().expect("the gap's frame is drawn on the worker");
        assert!(gap.draft && gap.rev == before.rev, "the worker draws a draft for the same map: {gap:?}");
        assert_eq!(h.state().map.key, Some(before), "the last frame stays on screen meanwhile");
        // It lands while the map still moves, drawn for the zoomed-out camera.
        h.state_mut().map.motion_frame.wait_for_result().expect("the gap frame worker must return a result");
        h.step();
        let st = h.state();
        assert_eq!(st.map.key, Some(gap), "the worker's draft is shown mid-motion");
        assert_eq!(st.map.tex_camera.res, res, "it was drawn for the camera the map had zoomed out to");
        assert!(st.map.tex_size.0 > st.session.view_size.0 * 1.2, "and over more than the view, for the next steps");
        // One still being drawn when the map comes to rest is stopped and dropped; the exact frame
        // follows.
        h.state_mut().session.map_mut().camera.res *= 2.0;
        h.step();
        assert!(h.state().map.motion_frame.busy(), "the next gap's frame is drawn on the worker");
        h.state_mut().map.last_interaction = -10.0;
        h.step();
        let st = h.state_mut();
        if st.map.motion_frame.busy() {
            st.map.motion_frame.wait_for_result().expect("the obsolete gap frame worker must return a result");
        }
        let exact = st.map.tilt_settle.key().expect("the resting map draws an exact frame on the worker");
        assert!(!exact.draft && exact.rev == before.rev && exact.cam.2 == (st.session.map().camera.res * 1000.0) as i64);
        st.map.tilt_settle.wait_for_result().expect("the exact frame worker must return a result");
        h.step();
        assert_eq!(h.state().map.key, Some(exact), "the worker's exact frame is shown at rest");
        assert!(!h.state().map.drawing() && !h.state().map.motion_dropped);
    }

    /// #1750: where frames are drawn on the UI thread (the browser), a slow map's gap frame
    /// isn't drawn mid-motion at all: zooming out of a detailed layer froze the window for each
    /// one, every few steps. The last frame stays, shrunk, until the map rests; a quick map's gap
    /// is still filled at once.
    #[test]
    fn a_slow_maps_gap_frame_waits_for_the_map_to_rest_on_the_ui_thread() {
        let _turn = crate::fetching::turn();
        let mut app = RustGisApp::with_sample();
        app.map.inline_frames = true;
        let mut h =
            egui_kittest::Harness::builder().with_size(vec2(900.0, 550.0)).with_step_dt(0.000_05).with_max_steps(10_000).build_ui_state(
                |ui, app: &mut RustGisApp| {
                    let ctx = ui.ctx().clone();
                    app.logic(&ctx);
                    app.ui(ui);
                },
                app,
            );
        for _ in 0..5 {
            h.step();
        }
        let before = h.state().map.key.expect("a frame");
        assert!(!before.draft && !h.state().map.drawing(), "the first frame is drawn at once");
        // The wheel zooming out, mid-gesture, on a map whose frames take long.
        h.state_mut().map.last_interaction = f64::MAX;
        h.state_mut().map.motion_cost = 400.0;
        h.state_mut().session.map_mut().camera.res *= 2.0;
        for _ in 0..5 {
            h.step();
            assert_eq!(h.state().map.key, Some(before), "a slow gap frame froze the window mid-motion");
        }
        assert!(!h.state().map.drawing(), "nothing is drawn off the UI thread here");
        // A quick map's gap is filled at once, over more than the view.
        h.state_mut().map.motion_cost = 5.0;
        h.step();
        let st = h.state();
        assert!(st.map.key.is_some_and(|k| k.draft && k != before), "a quick gap frame is drawn at once");
        assert!(st.map.tex_size.0 > st.session.view_size.0 * 1.2);
        // At rest the exact frame is drawn.
        h.state_mut().map.last_interaction = -10.0;
        h.step();
        assert!(h.state().map.key.is_some_and(|k| !k.draft), "the exact frame of the resting map");
    }

    /// #1051: changing a layer's transparency over a tiled basemap kept the exact frame on
    /// screen until the next one arrived; it showed a coarse preview of the whole map, basemap
    /// included, so every step of a slider drag made the map flicker.
    #[test]
    fn a_style_change_over_tiles_keeps_the_frame_instead_of_a_preview() {
        let _turn = crate::fetching::turn();
        let mut app = RustGisApp::with_sample();
        // Nothing listens there: the tiles fail, the map still draws.
        app.run("map.addTiles", json!({"url": "http://127.0.0.1:9/{z}/{x}/{y}.png", "name": "Offline"})).expect("tile layer");
        // Short steps: a kept frame gives way to a preview after `KEEP_FRAME_S` of the harness's time,
        // 6000 steps here (at least 12 s with the waits below), far longer than a debug frame takes.
        let mut h =
            egui_kittest::Harness::builder().with_size(vec2(900.0, 550.0)).with_step_dt(0.000_05).with_max_steps(10_000).build_ui_state(
                |ui, app: &mut RustGisApp| {
                    let ctx = ui.ctx().clone();
                    app.logic(&ctx);
                    app.ui(ui);
                },
                app,
            );
        let exact = |h: &mut egui_kittest::Harness<'_, RustGisApp>, what: &str| {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
            loop {
                h.step();
                let st = h.state();
                if st.map.key.is_some_and(|k| k.rev == st.session.revision) && !st.map.tilt_settle.busy() {
                    break;
                }
                assert!(std::time::Instant::now() < end, "{what}");
                std::thread::sleep(std::time::Duration::from_millis(2)); // test-wait: legacy polling for the styled frame
            }
        };
        exact(&mut h, "the first exact frame did not arrive");
        // A quick map (a debug build may draw slower than a release one).
        h.state_mut().map.render_ms = 20;
        let before = h.state().map.key.expect("a frame");
        h.state_mut().run("layer.transparency", json!({"layer": "Countries", "value": 50})).expect("transparency");
        h.step();
        let kept = h.state().map.key.expect("a frame");
        assert_eq!((kept.rev, kept.draft), (before.rev, before.draft), "a coarse preview replaced the frame on screen");
        exact(&mut h, "the exact frame of the change did not arrive");
        // Changed again while the exact frame of a change is drawn: that frame, of an earlier
        // change, is shown when it finishes, before the frame of the latest.
        h.state_mut().map.render_ms = 20;
        let shown = h.state().map.key.expect("a frame").rev;
        h.state_mut().run("layer.transparency", json!({"layer": "Countries", "value": 20})).expect("transparency");
        h.step();
        let first = h.state().session.revision;
        assert!(h.state().map.tilt_settle.busy(), "the exact frame of the change is being drawn");
        h.state_mut().run("layer.transparency", json!({"layer": "Countries", "value": 30})).expect("transparency");
        let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while h.state().map.key.is_some_and(|k| k.rev == shown) {
            assert!(std::time::Instant::now() < end, "no frame of the changes arrived");
            std::thread::sleep(std::time::Duration::from_millis(2)); // test-wait: legacy polling for the changed style revision
            h.step();
        }
        assert_eq!(h.state().map.key.map(|k| k.rev), Some(first), "the earlier change's frame was shown first");
        exact(&mut h, "the exact frame of the latest change did not arrive");
        // Hiding a layer draws no coarse preview either: the frame stands in until the exact one
        // lands, drawn off the UI thread.
        h.state_mut().map.render_ms = 20;
        let shown = h.state().map.key.expect("a frame");
        h.state_mut().run("layer.visibility", json!({"layer": "Countries", "visible": false})).expect("hide");
        h.step();
        assert_eq!(h.state().map.key, Some(shown), "a coarse preview replaced the frame on screen");
        exact(&mut h, "the exact frame of the hidden layer did not arrive");
        // Nor does a selection: the frame stands in while the worker draws it.
        h.state_mut().map.render_ms = 20;
        let shown = h.state().map.key.expect("a frame");
        h.state_mut().run("select.rows", json!({"layer": "Cities", "rows": [0, 1, 2]})).expect("select");
        h.step();
        assert_eq!(h.state().map.key, Some(shown), "a coarse preview replaced the frame on screen for a selection");
        exact(&mut h, "the exact frame of the selection did not arrive");
    }

    /// A style change on a flat map without tile layers settles off the UI thread, keeping the
    /// frame on screen until the worker finishes, and still honours `inline_frames`.
    #[test]
    fn a_style_change_without_tiles_settles_off_frame() {
        let app = RustGisApp::with_sample();
        assert!(app.session.map().tiles.is_empty());
        let mut h =
            egui_kittest::Harness::builder().with_size(vec2(900.0, 550.0)).with_step_dt(0.000_05).with_max_steps(10_000).build_ui_state(
                |ui, app: &mut RustGisApp| {
                    let ctx = ui.ctx().clone();
                    app.logic(&ctx);
                    app.ui(ui);
                },
                app,
            );
        h.step();
        let before = h.state().map.key.expect("initial frame");
        assert!(!h.state().map.tilt_settle.busy());

        // Restyling a layer starts the worker and keeps the existing frame on screen.
        h.state_mut().run("layer.color", json!({"layer": "Countries", "color": "#336699"})).expect("color");
        h.step();
        assert_eq!(h.state().map.key.map(|k| k.rev), Some(before.rev), "restyle kept the previous frame while drawing");
        assert!(h.state().map.tilt_settle.busy(), "restyle runs on the worker thread");
        let target = h.state().session.revision;
        h.state_mut().map.tilt_settle.wait_for_result().expect("restyle worker finished");
        h.step();
        assert_eq!(h.state().map.key.map(|k| (k.rev, k.draft)), Some((target, false)));
        assert!(!h.state().map.tilt_settle.busy());

        // Changing again while the worker is busy shows the earlier finished frame before the latest.
        let shown = h.state().map.key.expect("frame").rev;
        h.state_mut().run("layer.color", json!({"layer": "Countries", "color": "#4477aa"})).expect("color 2");
        h.step();
        let first = h.state().session.revision;
        assert!(h.state().map.tilt_settle.busy(), "first drag restyle is running");
        h.state_mut().run("layer.color", json!({"layer": "Countries", "color": "#5588bb"})).expect("color 3");
        let second = h.state().session.revision;
        h.state_mut().map.tilt_settle.wait_for_result().expect("first drag restyle finished");
        h.step();
        assert_eq!(h.state().map.key.map(|k| k.rev), Some(first), "the earlier finished frame shows immediately");
        assert_ne!(first, shown);
        assert!(h.state().map.tilt_settle.busy(), "the latest restyle starts immediately");
        h.state_mut().map.tilt_settle.wait_for_result().expect("latest restyle finished");
        h.step();
        assert_eq!(h.state().map.key.map(|k| (k.rev, k.draft)), Some((second, false)));

        // A selection or visibility change settles off the UI thread too, the frame on screen
        // standing in meanwhile (see `a_change_to_what_is_drawn_settles_off_frame`).
        for (command, params) in [
            ("select.rows", json!({"layer": "Cities", "rows": [0]})),
            ("layer.visibility", json!({"layer": "Countries", "visible": false})),
        ] {
            let shown = h.state().map.key.expect("frame").rev;
            h.state_mut().run(command, params).expect(command);
            h.step();
            assert_eq!(h.state().map.key.map(|k| k.rev), Some(shown), "{command}: drawn on the UI thread");
            assert!(h.state().map.tilt_settle.busy(), "{command}: not drawn on the worker");
            h.state_mut().map.tilt_settle.wait_for_result().expect(command);
            h.step();
            assert_eq!(h.state().map.key.map(|k| (k.rev, k.draft)), Some((h.state().session.revision, false)), "{command}");
        }

        // `inline_frames` keeps restyles synchronous for tests and headless screenshots.
        h.state_mut().map.inline_frames = true;
        h.state_mut().run("layer.color", json!({"layer": "Countries", "color": "#6699cc"})).expect("inline color");
        h.step();
        assert_eq!(h.state().map.key.map(|k| k.rev), Some(h.state().session.revision));
        assert!(!h.state().map.tilt_settle.busy());
    }

    /// A harness over `app` that runs the app's logic and draws its window, as the app does.
    #[cfg(not(target_arch = "wasm32"))]
    fn app_harness(app: RustGisApp) -> egui_kittest::Harness<'static, RustGisApp> {
        egui_kittest::Harness::builder().with_size(vec2(900.0, 550.0)).with_step_dt(0.000_05).with_max_steps(10_000).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        )
    }

    /// Lets the frame the worker draws land: waits for it and steps, while one is being drawn
    /// (a landing refused or shown can start the next at once), at most five times.
    #[cfg(not(target_arch = "wasm32"))]
    fn land(h: &mut egui_kittest::Harness<'_, RustGisApp>) {
        for _ in 0..5 {
            if h.state().map.tilt_settle.busy() {
                h.state_mut().map.tilt_settle.wait_for_result().expect("the worker's frame");
            }
            h.step();
            if !h.state().map.tilt_settle.busy() {
                return;
            }
        }
    }

    /// #4607: Labeling > Lock on a flat, north-up map without tile layers: its first frame is
    /// drawn on a worker's copy of the map (#1750), which took the lock and was dropped, so the
    /// live map never held it and every pan placed the labels again. The landing takes it back
    /// where a settled frame is shown, never from one drawn while the map moves (#5115) or one it
    /// doesn't show (drained as a gesture starts or once the map rests, drawn for a view or size
    /// the user has left), and not from a copy drawn before a later change.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_lock_taken_on_the_worker_holds_in_the_live_map() {
        let app = RustGisApp::with_sample();
        assert!(app.session.map().tiles.is_empty());
        let mut h = app_harness(app);
        h.step();
        h.state().map.key.expect("initial frame");
        assert!(!h.state().map.tilt_settle.busy());
        h.state_mut().run("labels.enable", json!({"layer": "Cities", "on": true})).expect("labels");
        h.step();
        land(&mut h);
        assert!(!h.state().map.tilt_settle.busy(), "the labels' frame landed");
        let lock_of = |h: &egui_kittest::Harness<'_, RustGisApp>| h.state().session.map().label_lock.clone();

        // Lock's frame is drawn on the worker, and its lock is the live map's once it lands.
        h.state_mut().run("labels.lock", json!({"on": true})).expect("lock");
        h.step();
        assert_eq!(h.state().map.tilt_settle.key().map(|k| k.rev), Some(h.state().session.revision), "Lock's frame is drawn on the worker");
        land(&mut h);
        let locked = lock_of(&h);
        assert!(locked.is_some(), "the lock the worker took is in the live map");
        let placed: Vec<String> = h.state().map.labels.iter().map(|l| l.text.clone()).collect();
        assert!(!placed.is_empty(), "labels were placed");

        // A later change keeps the lock, and only its labels are drawn.
        let home = h.state().session.map().camera;
        h.state_mut().run("map.zoomOut", json!({})).expect("zoom out");
        h.step();
        land(&mut h);
        assert_eq!(lock_of(&h), locked, "the lock holds after a later frame");
        let now: Vec<String> = h.state().map.labels.iter().map(|l| l.text.clone()).collect();
        assert!(now.len() <= placed.len() && now.iter().all(|t| placed.contains(t)), "only locked labels are drawn: {now:?}");

        // Lock off empties it at once; on again, at rest.
        let relock = |h: &mut egui_kittest::Harness<'_, RustGisApp>| {
            h.state_mut().session.map_mut().camera = home;
            h.state_mut().run("labels.lock", json!({"on": false})).expect("unlock");
            assert!(h.state().session.map().label_lock.is_none(), "Lock off empties the lock");
            h.step();
            land(h);
            if h.state().map.motion_frame.busy() {
                h.state_mut().map.motion_frame.wait_for_result().expect("the motion frame");
            }
            h.step();
            land(h);
            assert!(!h.state().map.motion_frame.busy() && !h.state().map.motion_dropped);
            // No frame of the view is kept: Lock takes a frame drawn after it is pressed.
            h.state_mut().map.lock_candidate = None;
            h.state_mut().run("labels.lock", json!({"on": true})).expect("lock");
        };

        // A: the settle drained when a gesture starts isn't shown: its lock isn't taken.
        relock(&mut h);
        h.step();
        assert_eq!(h.state().map.tilt_settle.key().map(|k| k.rev), Some(h.state().session.revision));
        h.state_mut().map.tilt_settle.wait_for_result().expect("Lock's frame");
        h.state_mut().map.last_interaction = f64::MAX;
        h.state_mut().session.map_mut().camera.res *= 2.0;
        h.step();
        assert!(!h.state().map.tilt_settle.busy(), "the settle was drained as the gesture started");
        assert!(lock_of(&h).is_none(), "the lock of a settle drained mid-gesture, never shown, was taken");
        h.state_mut().map.last_interaction = -10.0;

        // B: a motion frame landing while the map moves.
        relock(&mut h);
        h.state_mut().map.last_interaction = f64::MAX;
        h.state_mut().session.map_mut().camera.res *= 2.0;
        h.step();
        assert_eq!(h.state().map.motion_frame.key().map(|k| k.rev), Some(h.state().session.revision), "a motion frame is drawn");
        h.state_mut().map.motion_frame.wait_for_result().expect("the motion frame");
        let moving = h.state().map.motion_frame.key();
        h.step();
        assert_eq!(h.state().map.key, moving, "the motion frame landed while the map moves");
        assert!(lock_of(&h).is_none(), "a motion frame landing mid-motion brought a lock");
        h.state_mut().map.last_interaction = -10.0;
        h.step();
        land(&mut h);
        assert!(lock_of(&h).is_some(), "the first frame at rest takes the lock");

        // C: a motion frame drained once the map rests isn't shown: the settle job started in that
        // pass, copied without the lock, is the frame shown next, and the lock is its own.
        relock(&mut h);
        h.state_mut().map.last_interaction = f64::MAX;
        h.state_mut().session.map_mut().camera.res *= 2.0;
        h.step();
        assert_eq!(h.state().map.motion_frame.key().map(|k| k.rev), Some(h.state().session.revision), "a motion frame is drawn");
        h.state_mut().map.motion_frame.wait_for_result().expect("the motion frame");
        h.state_mut().map.last_interaction = -10.0;
        h.step();
        assert!(!h.state().map.motion_frame.busy() && h.state().map.tilt_settle.busy(), "drained at rest, the settle drawing");
        assert!(lock_of(&h).is_none(), "the lock of a motion frame drained at rest, never shown, was taken");
        land(&mut h);
        let lock = lock_of(&h).expect("the settled frame's lock is the live map's");
        assert!(!h.state().map.labels.is_empty(), "labels are shown");
        assert_eq!(h.state().map.labels.len(), lock.len(), "the frame shown was drawn with this lock");

        // D: Lock's frame drawn for a view the user has left (a pan by hand, no command) or for the
        // map's old size isn't shown, and brings no lock: the frame drawn for the view shown takes it.
        for change in ["pan", "resize"] {
            relock(&mut h);
            h.step();
            let job = h.state().map.tilt_settle.key().expect("Lock's frame is drawn on the worker");
            assert_eq!(job.rev, h.state().session.revision);
            h.state_mut().map.tilt_settle.wait_for_result().expect("Lock's frame");
            if change == "pan" {
                let camera = &mut h.state_mut().session.map_mut().camera;
                camera.center.x += 200.0 * camera.res;
            } else {
                h.set_size(vec2(1000.0, 620.0));
            }
            h.step();
            assert_ne!(h.state().map.key, Some(job), "Lock's frame isn't shown after the {change}");
            assert!(lock_of(&h).is_none(), "the lock of a frame not shown after the {change} was taken");
            land(&mut h);
            let lock = lock_of(&h).unwrap_or_else(|| panic!("the frame shown after the {change} takes the lock"));
            assert_eq!(h.state().map.labels.len(), lock.len(), "the frame shown after the {change} was drawn with this lock");
        }

        // A frame drawn before a later change brings no lock: the next frame takes it.
        h.state_mut().session.map_mut().camera = home;
        h.state_mut().run("labels.lock", json!({"on": false})).expect("unlock");
        assert!(lock_of(&h).is_none(), "Lock off empties the lock");
        h.step();
        land(&mut h);
        h.state_mut().map.lock_candidate = None;
        h.state_mut().run("labels.lock", json!({"on": true})).expect("lock");
        h.step();
        let job = h.state().map.tilt_settle.key().expect("Lock's frame is drawn on the worker");
        assert_eq!(job.rev, h.state().session.revision);
        h.state_mut().run("labels.placement", json!({"layer": "Cities", "position": "right"})).expect("placement");
        h.state_mut().map.tilt_settle.wait_for_result().expect("Lock's frame");
        h.step();
        assert_eq!(h.state().map.key, Some(job), "Lock's frame landed and is shown");
        assert!(lock_of(&h).is_none(), "a frame drawn before a later change brought its lock");
        assert_eq!(h.state().map.tilt_settle.key().map(|k| k.rev), Some(h.state().session.revision), "the change's frame is drawn");
        land(&mut h);
        assert!(lock_of(&h).is_some(), "the change's frame took the lock");
    }

    /// #4607: Lock on a globe or a tiled flat map: their exact frames are drawn on a worker's copy
    /// too (in the browser as well), and the lock that copy took is the live map's.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_lock_taken_on_a_tiled_or_globe_map_holds() {
        use rustgis_engine::render::rustgis_tiles::cache;
        let _turn = crate::fetching::turn();
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(256, 256, image::Rgba([90, 140, 90, 255])).write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        let tile = bytes.into_inner();
        cache::set_fetcher(move |_, done| done(Ok(tile.clone())));
        for setup in [
            |app: &mut RustGisApp| {
                app.run("map.projection", json!({"type": "globe"})).expect("globe");
            },
            |app: &mut RustGisApp| {
                app.run("map.addTiles", json!({"url": "https://lock-tiles.test/{z}/{x}/{y}.png", "name": "Tiles"})).expect("tiles");
            },
        ] {
            let mut app = RustGisApp::with_sample();
            app.run("labels.enable", json!({"layer": "Cities", "on": true})).expect("labels");
            setup(&mut app);
            let mut h = app_harness(app);
            h.step();
            land(&mut h);
            let mark = h.state().session.notice_mark();
            // No frame of the view is kept: Lock takes a frame drawn after it is pressed.
            h.state_mut().map.lock_candidate = None;
            h.state_mut().run("labels.lock", json!({"on": true})).expect("lock");
            h.step();
            assert_eq!(
                h.state().map.tilt_settle.key().map(|k| k.rev),
                Some(h.state().session.revision),
                "Lock's frame is drawn on the worker"
            );
            assert!(h.state().session.map().label_lock.is_none(), "not drawn on the live map");
            land(&mut h);
            assert!(h.state().session.map().label_lock.is_some(), "the lock the worker took is in the live map");
            assert_eq!(said_with(h.state(), mark, LossCode::DroppedLockedTileLabel), Vec::<String>::new(), "raster tiles draw no labels");
        }
    }

    /// #4607: Lock over a vector tile layer that shows labels: the lock takes them with the layers'
    /// own, a frame drawn with a lock draws none of them, and a notice names the tile layer.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_lock_over_tile_labels_says_it_hides_them() {
        use rustgis_engine::render::rustgis_tiles::{cache, mvt};
        let _turn = crate::fetching::turn();
        // A place's name in the middle of every tile.
        let place = mvt::Feature {
            id: Some(1),
            kind: mvt::GeomKind::Point,
            geometry: vec![vec![[2048.0, 2048.0]]],
            props: vec![("name".into(), mvt::Value::String("Tileville".into()))],
        };
        let tile =
            mvt::encode(&mvt::Tile { layers: vec![mvt::Layer { name: "place_labels".into(), extent: 4096, features: vec![place] }] });
        cache::set_fetcher(move |_, done| done(Ok(tile.clone())));
        let mut app = RustGisApp::with_sample();
        // The sample's own labels off: a tile label gives way to every layer's.
        for layer in &mut app.session.map_mut().layers {
            layer.labels.enabled = false;
        }
        // Web Mercator: the tiles' own plane, where their labels are placed.
        app.run("map.projection", json!({"type": "mercator"})).expect("mercator");
        // On the label in tile 1/1/0: lon 90°, lat 66.51° (the middle of a tile at level 1).
        app.run("map.goToXY", json!({"lon": 90.0, "lat": 66.513_26})).expect("go to the label");
        app.run("map.addTiles", json!({"url": "https://lock-vector.test/{z}/{x}/{y}.pbf", "kind": "vector", "name": "Places"}))
            .expect("vector tiles");
        let mut h = app_harness(app);
        let tileville = |h: &egui_kittest::Harness<'_, RustGisApp>| h.state().map.labels.iter().any(|l| l.text == "Tileville");
        // The tiles are fetched on threads of their own: each turn waits for those under way to land.
        for _ in 0..50 {
            if tileville(&h) && !h.state().map.key.is_some_and(|k| k.draft) {
                break;
            }
            h.step();
            land(&mut h);
            cache::wait(std::time::Duration::from_secs(5)); // test-wait: the tile fetches under way land (a completion wait, bounded)
        }
        assert!(tileville(&h), "the tile layer's labels show");
        let mark = h.state().session.notice_mark();
        h.state_mut().run("labels.lock", json!({"on": true})).expect("lock");
        h.step();
        assert_eq!(h.state().map.tilt_settle.key().map(|k| k.rev), Some(h.state().session.revision), "Lock's frame is drawn on the worker");
        land(&mut h);
        let lock = h.state().session.map().label_lock.clone().expect("the lock the worker took is in the live map");
        // Tile labels are keyed with no layer of the map's (`u32::MAX`).
        assert!(lock.iter().any(|((layer, ..), _)| *layer == u32::MAX), "the lock took the tile layer's labels: {lock:?}");
        let said = said_with(h.state(), mark, LossCode::DroppedLockedTileLabel);
        assert!(said.len() == 1 && said[0].contains("Places"), "{said:?}");
        assert_eq!(said_with(h.state(), mark, LossCode::DroppedLockedLabel), Vec::<String>::new(), "nothing was loading");
        // The next frame, drawn with the lock, draws them no more.
        h.state_mut().run("map.zoomOut", json!({})).expect("zoom out");
        h.step();
        land(&mut h);
        assert!(!tileville(&h), "the tile labels are hidden while Lock holds");
    }

    /// #4607: Lock taken where a vector tile layer shows no label (open sea, its labels still on their
    /// way): the lock holds none of its labels, but frames drawn with it draw none of those that come,
    /// so the notice is given all the same.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_lock_taken_where_tiles_show_no_label_still_says_it_hides_them() {
        use rustgis_engine::render::rustgis_tiles::{cache, mvt};
        let _turn = crate::fetching::turn();
        let empty =
            mvt::encode(&mvt::Tile { layers: vec![mvt::Layer { name: "place_labels".into(), extent: 4096, features: Vec::new() }] });
        cache::set_fetcher(move |_, done| done(Ok(empty.clone())));
        let mut app = RustGisApp::with_sample();
        app.run("map.projection", json!({"type": "mercator"})).expect("mercator");
        app.run("map.addTiles", json!({"url": "https://lock-vector-empty.test/{z}/{x}/{y}.pbf", "kind": "vector", "name": "Sea"}))
            .expect("vector tiles");
        let mut h = app_harness(app);
        for _ in 0..50 {
            h.step();
            land(&mut h);
            cache::wait(std::time::Duration::from_secs(5)); // test-wait: the tile fetches under way land (a completion wait, bounded)
            if cache::in_flight() == 0 && !h.state().map.key.is_some_and(|k| k.draft) {
                break;
            }
        }
        let mark = h.state().session.notice_mark();
        h.state_mut().run("labels.lock", json!({"on": true})).expect("lock");
        h.step();
        assert_eq!(h.state().map.tilt_settle.key().map(|k| k.rev), Some(h.state().session.revision), "Lock's frame is drawn on the worker");
        land(&mut h);
        let lock = h.state().session.map().label_lock.clone().expect("the lock the worker took is in the live map");
        assert!(lock.iter().all(|((layer, ..), _)| *layer != u32::MAX), "no tile label was placed: {lock:?}");
        let said = said_with(h.state(), mark, LossCode::DroppedLockedTileLabel);
        assert!(said.len() == 1 && said[0].contains("Sea"), "{said:?}");
    }

    /// #4607: tile layers draw their own labels only on a flat Web Mercator map, and only when drawn.
    /// On a flat map in another projection, on the globe, and for a layer at opacity 0 (on the
    /// sample's Web Mercator map), Lock hides none, so no notice says so.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_lock_where_tiles_never_draw_labels_says_nothing_of_them() {
        use rustgis_engine::render::rustgis_tiles::{cache, mvt};
        let _turn = crate::fetching::turn();
        let empty =
            mvt::encode(&mvt::Tile { layers: vec![mvt::Layer { name: "place_labels".into(), extent: 4096, features: Vec::new() }] });
        cache::set_fetcher(move |_, done| done(Ok(empty.clone())));
        for case in ["another projection", "globe", "opacity 0"] {
            let mut app = RustGisApp::with_sample();
            app.run("labels.enable", json!({"layer": "Cities", "on": true})).expect("labels");
            match case {
                "another projection" => {
                    app.run("map.projection", json!({"type": "EPSG:2056"})).expect("Swiss LV95");
                }
                "globe" => {
                    app.run("map.projection", json!({"type": "globe"})).expect("globe");
                }
                _ => {}
            }
            app.run("map.addTiles", json!({"url": "https://lock-vector-elsewhere.test/{z}/{x}/{y}.pbf", "kind": "vector", "name": "Sea"}))
                .expect("vector tiles");
            if case == "opacity 0" {
                for t in &mut app.session.map_mut().tiles {
                    t.opacity = 0.0;
                }
            }
            let mut h = app_harness(app);
            h.step();
            land(&mut h);
            let mark = h.state().session.notice_mark();
            h.state_mut().run("labels.lock", json!({"on": true})).expect("lock");
            h.step();
            assert_eq!(
                h.state().map.tilt_settle.key().map(|k| k.rev),
                Some(h.state().session.revision),
                "Lock's frame is drawn on the worker"
            );
            land(&mut h);
            assert!(h.state().session.map().label_lock.is_some(), "the lock the worker took is in the live map ({case})");
            assert_eq!(said_with(h.state(), mark, LossCode::DroppedLockedTileLabel), Vec::<String>::new(), "{case}");
        }
    }

    /// #4607: a lock taken on the globe, where tile layers draw no labels of their own, is let go
    /// when the map turns flat Web Mercator (by its projection or Planar Navigation): the next
    /// frame takes one afresh and says it hides the tile layer's labels.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_lock_taken_on_the_globe_is_let_go_on_a_switch_to_a_flat_map() {
        use rustgis_engine::render::rustgis_tiles::{cache, mvt};
        let _turn = crate::fetching::turn();
        let empty =
            mvt::encode(&mvt::Tile { layers: vec![mvt::Layer { name: "place_labels".into(), extent: 4096, features: Vec::new() }] });
        cache::set_fetcher(move |_, done| done(Ok(empty.clone())));
        for (id, params) in [("map.projection", json!({"type": "mercator"})), ("map.navigation", json!({"mode": "planar"}))] {
            let mut app = RustGisApp::with_sample();
            app.run("labels.enable", json!({"layer": "Cities", "on": true})).expect("labels");
            app.run("map.projection", json!({"type": "globe"})).expect("globe");
            app.run("map.addTiles", json!({"url": "https://lock-vector-switch.test/{z}/{x}/{y}.pbf", "kind": "vector", "name": "Sea"}))
                .expect("vector tiles");
            let mut h = app_harness(app);
            h.step();
            land(&mut h);
            h.state_mut().run("labels.lock", json!({"on": true})).expect("lock");
            h.step();
            land(&mut h);
            assert!(h.state().session.map().label_lock.is_some(), "the globe's lock is in the live map ({id})");
            let mark = h.state().session.notice_mark();
            h.state_mut().run(id, params).expect("to a flat map");
            assert!(!h.state().session.map().projection.is_globe(), "{id} turned the map flat");
            assert!(h.state().session.map().label_lock.is_none(), "the globe's lock is let go ({id})");
            h.step();
            assert_eq!(
                h.state().map.tilt_settle.key().map(|k| k.rev),
                Some(h.state().session.revision),
                "the flat map's frame is drawn on the worker ({id})"
            );
            land(&mut h);
            assert!(h.state().session.map().label_lock.is_some(), "the flat map's lock is in the live map ({id})");
            let said = said_with(h.state(), mark, LossCode::DroppedLockedTileLabel);
            assert!(said.len() == 1 && said[0].contains("Sea") && said[0].contains("flat Web Mercator"), "{id}: {said:?}");
        }
    }

    /// #4607: a frame stopped part-way brings no lock. A Cancel while its labels were pushed apart
    /// (`repel`) still leaves the lock it took, of places placed one at a time, and the frame comes
    /// back without a picture: it isn't shown, and the frame drawn again, shown, takes the lock.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_frame_stopped_part_way_brings_no_lock() {
        let mut app = RustGisApp::with_sample();
        app.run("labels.enable", json!({"layer": "Cities", "on": true})).expect("labels");
        let mut h = app_harness(app);
        h.step();
        land(&mut h);
        // No frame of the view is kept: Lock takes a frame drawn after it is pressed.
        h.state_mut().map.lock_candidate = None;
        h.state_mut().run("labels.lock", json!({"on": true})).expect("lock");
        h.step();
        let job = h.state().map.tilt_settle.key().expect("Lock's frame is drawn on the worker");
        assert_eq!(job.rev, h.state().session.revision);
        h.state_mut().map.tilt_settle.wait_for_result().expect("Lock's frame");
        // As a frame stopped after its lock was taken comes back.
        h.state_mut()
            .map
            .tilt_settle
            .edit_result(|done| {
                assert!(done.map.label_lock.is_some(), "the copy took a lock");
                done.rendered = None;
                done.cancelled = true;
            })
            .expect("Lock's frame");
        h.step();
        assert_ne!(h.state().map.key, Some(job), "a stopped frame isn't shown");
        assert!(h.state().session.map().label_lock.is_none(), "a stopped frame's lock was taken");
        land(&mut h);
        assert_eq!(h.state().map.key.map(|k| k.rev), Some(job.rev), "the frame drawn again is shown");
        assert!(h.state().session.map().label_lock.is_some(), "the frame drawn again, shown, takes the lock");
    }

    /// #4607: a globe draft (in the browser, a frame with tile pictures still to draw) keeps the
    /// labels already on screen, so it brings no lock: the complete frame drawn next takes it.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_globe_draft_brings_no_lock() {
        let mut app = RustGisApp::with_sample();
        app.run("labels.enable", json!({"layer": "Cities", "on": true})).expect("labels");
        app.run("map.projection", json!({"type": "globe"})).expect("globe");
        let mut h = app_harness(app);
        h.step();
        land(&mut h);
        // No frame of the view is kept: Lock takes a frame drawn after it is pressed.
        h.state_mut().map.lock_candidate = None;
        h.state_mut().run("labels.lock", json!({"on": true})).expect("lock");
        h.step();
        let job = h.state().map.tilt_settle.key().expect("Lock's frame is drawn on the worker");
        assert_eq!(job.rev, h.state().session.revision);
        h.state_mut().map.tilt_settle.wait_for_result().expect("Lock's frame");
        // As the browser's frame comes back with tile pictures still to draw.
        h.state_mut()
            .map
            .tilt_settle
            .edit_result(|done| {
                assert!(done.map.label_lock.is_some(), "the copy took a lock");
                done.incomplete = true;
            })
            .expect("Lock's frame");
        h.step();
        assert_eq!(h.state().map.key, Some(Key { draft: true, ..job }), "the draft is shown");
        assert!(h.state().session.map().label_lock.is_none(), "a globe draft's lock was taken");
        land(&mut h);
        assert!(h.state().map.key.is_some_and(|k| k.rev == job.rev && !k.draft), "the complete frame is shown");
        assert!(h.state().session.map().label_lock.is_some(), "the complete frame takes the lock");
    }

    /// #4607: the tile labels a held lock hides are named whenever they start drawing, however the
    /// lock was taken: here a frame drawn on the live map takes it with no tile layer, then a vector
    /// tile layer is added while it holds, and another of the same name from another address. Each
    /// is named once for the lock; Lock off and on names them again.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn tile_labels_a_held_lock_hides_are_named_as_they_start() {
        use rustgis_engine::render::rustgis_tiles::{cache, mvt};
        let _turn = crate::fetching::turn();
        let empty = mvt::encode(&mvt::Tile { layers: Vec::new() });
        cache::set_fetcher(move |_, done| done(Ok(empty.clone())));
        let mut app = RustGisApp::with_sample();
        app.run("labels.enable", json!({"layer": "Cities", "on": true})).expect("labels");
        // Web Mercator: the tiles' own plane, where their labels are placed.
        app.run("map.projection", json!({"type": "mercator"})).expect("mercator");
        // Frames drawn on the live map, as the browser's flat map without tiles is.
        app.map.inline_frames = true;
        let mut h = app_harness(app);
        h.step();
        land(&mut h);
        let mark = h.state().session.notice_mark();
        h.state_mut().run("labels.lock", json!({"on": true})).expect("lock");
        h.step();
        land(&mut h);
        assert!(h.state().session.map().label_lock.is_some(), "a frame drawn on the live map took the lock");
        assert_eq!(said_with(h.state(), mark, LossCode::DroppedLockedTileLabel), Vec::<String>::new(), "no tile layer yet");
        h.state_mut()
            .run("map.addTiles", json!({"url": "https://held-lock.test/{z}/{x}/{y}.pbf", "kind": "vector", "name": "Places"}))
            .expect("vector tiles");
        h.step();
        assert!(h.state().session.map().label_lock.is_some(), "the lock holds with the tile layer added");
        let said = said_with(h.state(), mark, LossCode::DroppedLockedTileLabel);
        assert!(said.len() == 1 && said[0].contains("Places"), "the tile layer added is named: {said:?}");
        for _ in 0..3 {
            h.step();
            land(&mut h);
        }
        assert_eq!(said_with(h.state(), mark, LossCode::DroppedLockedTileLabel).len(), 1, "named once for the lock");
        h.state_mut()
            .run("map.addTiles", json!({"url": "https://held-lock-2.test/{z}/{x}/{y}.pbf", "kind": "vector", "name": "Places"}))
            .expect("more vector tiles");
        h.step();
        let said = said_with(h.state(), mark, LossCode::DroppedLockedTileLabel);
        assert!(said.len() == 2 && said[1].contains("Places") && said[1].contains("(1)"), "another layer of the name: {said:?}");
        h.state_mut().run("labels.lock", json!({"on": false})).expect("unlock");
        h.step();
        h.state_mut().run("labels.lock", json!({"on": true})).expect("lock again");
        h.step();
        land(&mut h);
        assert!(h.state().session.map().label_lock.is_some(), "Lock took a lock again");
        let said = said_with(h.state(), mark, LossCode::DroppedLockedTileLabel);
        assert!(said.len() == 3 && said[2].contains("(2)"), "the new lock names both again: {said:?}");
    }

    /// #4607: the tile layers a held lock hides are looked for again when the frame shown changes,
    /// not only the revision: a layer that comes to draw labels with no command run (an archive
    /// or style read at last, its tiles drawn) is named with the next frame shown.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_tile_notice_looks_again_when_the_frame_shown_changes() {
        use rustgis_engine::map::tiles::{TileKind, TileLayer};
        let mut app = RustGisApp::with_sample();
        app.run("map.projection", json!({"type": "mercator"})).expect("mercator");
        let mut h = app_harness(app);
        h.step();
        land(&mut h);
        assert!(h.state().map.key.is_some(), "a frame is shown");
        let mark = h.state().session.notice_mark();
        let app = h.state_mut();
        app.session.map_mut().label_lock = Some(Vec::new());
        say_locked_tile_labels(app);
        // As a layer comes to draw labels with no command run.
        app.session.map_mut().tiles.push(TileLayer::new("Places", TileKind::Vector, "https://looked-again.test/{z}/{x}/{y}.pbf"));
        say_locked_tile_labels(app);
        assert_eq!(said_with(app, mark, LossCode::DroppedLockedTileLabel), Vec::<String>::new(), "not looked for again yet");
        if let Some(k) = app.map.key.as_mut() {
            k.tiles += 1;
        }
        say_locked_tile_labels(app);
        let said = said_with(app, mark, LossCode::DroppedLockedTileLabel);
        assert!(said.len() == 1 && said[0].contains("Places"), "named with the next frame shown: {said:?}");
    }

    /// #4607: the names said belong to the map that was active: another map made active while it
    /// already holds a lock (taken as the second map of a side-by-side view) names its own tile
    /// layers, even one of the same name and address as a layer already named for the map active
    /// before it.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_map_made_active_with_a_lock_names_its_own_tile_layers() {
        use rustgis_engine::map::tiles::{TileKind, TileLayer};
        let places = || TileLayer::new("Places", TileKind::Vector, "https://two-maps.test/{z}/{x}/{y}.pbf");
        let mut app = RustGisApp::with_sample();
        app.run("map.projection", json!({"type": "mercator"})).expect("mercator");
        let first = app.session.project.active_map;
        app.run("map.new", json!({"name": "Second"})).expect("a second map");
        app.run("map.projection", json!({"type": "mercator"})).expect("mercator");
        let mark = app.session.notice_mark();
        app.session.map_mut().tiles.push(places());
        app.session.map_mut().label_lock = Some(Vec::new());
        say_locked_tile_labels(&mut app);
        assert_eq!(said_with(&app, mark, LossCode::DroppedLockedTileLabel).len(), 1, "named for the second map");
        // The first map holds a lock of its own, as a side-by-side map drawn in place takes one.
        let Some(m) = app.session.project.maps.get_mut(first) else { panic!("the first map") };
        m.tiles.push(places());
        m.label_lock = Some(Vec::new());
        let name = app.session.project.maps.get(first).map(|m| m.name.clone()).unwrap_or_default();
        app.run("map.activate", json!({"name": name})).expect("activate the first map");
        say_locked_tile_labels(&mut app);
        let said = said_with(&app, mark, LossCode::DroppedLockedTileLabel);
        assert!(said.len() == 2 && said[1].contains("Places"), "named for the first map too: {said:?}");
        // #5115 (9a): switching back under the same lock does not name already-named layers again.
        app.run("map.activate", json!({"name": "Second"})).expect("activate the second map again");
        say_locked_tile_labels(&mut app);
        assert_eq!(
            said_with(&app, mark, LossCode::DroppedLockedTileLabel).len(),
            2,
            "returning to the second map under the same lock must not name its tile layers again"
        );
        app.run("map.activate", json!({"name": name})).expect("activate the first map again");
        say_locked_tile_labels(&mut app);
        assert_eq!(
            said_with(&app, mark, LossCode::DroppedLockedTileLabel).len(),
            2,
            "returning to the first map under the same lock must not name its tile layers again"
        );
        // Unlocking an inactive map while another map paints clears its notice state, so a later
        // lock on it names its tile layers again.
        app.run("map.activate", json!({"name": "Second"})).expect("activate the second map");
        app.session.map_mut().label_lock = None;
        let Some(m) = app.session.project.maps.get_mut(first) else { panic!("the first map") };
        m.label_lock = None;
        say_locked_tile_labels(&mut app);
        let Some(m) = app.session.project.maps.get_mut(first) else { panic!("the first map") };
        m.label_lock = Some(Vec::new());
        app.run("map.activate", json!({"name": name})).expect("activate the first map for new lock");
        say_locked_tile_labels(&mut app);
        let said = said_with(&app, mark, LossCode::DroppedLockedTileLabel);
        assert!(said.len() == 3 && said[2].contains("Places"), "a new lock after unlocking while inactive names again: {said:?}");
    }

    /// #5115 (9b): renaming a tile layer or changing its URL (as the time slider does) while the
    /// same lock holds does not name it again; unlocking and locking again names it once more.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn renaming_or_stepping_a_tile_layer_under_a_lock_does_not_name_it_again() {
        let mut app = RustGisApp::with_sample();
        app.run("map.projection", json!({"type": "mercator"})).expect("mercator");
        app.run("map.addTiles", json!({"url": "https://rename-lock.test/2026-01-01/{z}/{x}/{y}.pbf", "kind": "vector", "name": "Places"}))
            .expect("vector tiles");
        let mark = app.session.notice_mark();
        app.session.map_mut().label_lock = Some(Vec::new());
        say_locked_tile_labels(&mut app);
        assert_eq!(said_with(&app, mark, LossCode::DroppedLockedTileLabel).len(), 1, "named once when locked");
        app.run("map.setTiles", json!({"index": 0, "rename": "Renamed Places"})).expect("rename tile layer");
        say_locked_tile_labels(&mut app);
        assert_eq!(
            said_with(&app, mark, LossCode::DroppedLockedTileLabel).len(),
            1,
            "renaming a tile layer under the same lock must not name it again"
        );
        app.session.map_mut().tiles[0].url = "https://rename-lock.test/2026-01-02/{z}/{x}/{y}.pbf".into();
        app.session.revision += 1;
        say_locked_tile_labels(&mut app);
        assert_eq!(
            said_with(&app, mark, LossCode::DroppedLockedTileLabel).len(),
            1,
            "changing a tile layer's URL under the same lock must not name it again"
        );
        app.session.map_mut().label_lock = None;
        say_locked_tile_labels(&mut app);
        app.session.map_mut().label_lock = Some(Vec::new());
        say_locked_tile_labels(&mut app);
        let said = said_with(&app, mark, LossCode::DroppedLockedTileLabel);
        assert!(said.len() == 2 && said[1].contains("Renamed Places"), "a new lock names the layer again: {said:?}");
    }

    /// #5115 (4): the second map of a side-by-side view holding a lock over tile labels emits
    /// `dropped.locked-tile-label` once, and does not repeat it when repainted or made active.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_side_by_side_map_with_a_held_lock_names_its_tile_layers() {
        use rustgis_engine::map::tiles::{TileKind, TileLayer};
        use rustgis_engine::render::rustgis_tiles::{cache, mvt};
        let _turn = crate::fetching::turn();
        let empty = mvt::encode(&mvt::Tile { layers: Vec::new() });
        cache::set_fetcher(move |_, done| done(Ok(empty.clone())));
        let mut app = RustGisApp::with_sample();
        app.map.gpu_enabled = false;
        app.run("map.projection", json!({"type": "mercator"})).expect("mercator");
        let first = app.session.project.active_map;
        app.run("map.new", json!({"name": "Second"})).expect("a second map");
        app.run("map.projection", json!({"type": "mercator"})).expect("mercator");
        let Some(m) = app.session.project.maps.get_mut(first) else { panic!("the first map") };
        m.tiles.push(TileLayer::new("Split Places", TileKind::Vector, "https://split-lock.test/{z}/{x}/{y}.pbf"));
        m.label_display.locked = true;
        m.label_lock = Some(Vec::new());
        let mark = app.session.notice_mark();
        let ctx = egui::Context::default();
        let paint_other = |app: &mut RustGisApp| {
            let input = egui::RawInput { max_texture_side: Some(4096), ..Default::default() };
            let mut output = ctx.run_ui(input, |ui| {
                split_view(app, ui, first, Rect::from_min_size(Pos2::ZERO, vec2(400.0, 300.0)), &Tokens::light());
            });
            output.textures_delta.clear();
        };
        paint_other(&mut app);
        let said = said_with(&app, mark, LossCode::DroppedLockedTileLabel);
        assert!(said.len() == 1 && said[0].contains("Split Places"), "the side-by-side map names its tile layers: {said:?}");
        paint_other(&mut app);
        assert_eq!(said_with(&app, mark, LossCode::DroppedLockedTileLabel).len(), 1, "not named again on repaint");
        let first_name = app.session.project.maps.get(first).map(|m| m.name.clone()).unwrap_or_default();
        app.run("map.activate", json!({"name": first_name})).expect("activate the first map");
        say_locked_tile_labels(&mut app);
        assert_eq!(
            said_with(&app, mark, LossCode::DroppedLockedTileLabel).len(),
            1,
            "not named again when made active under the same lock"
        );
    }

    /// #4607: a tilted view places its labels afresh, tile labels too, so a lock held there hides
    /// none and none is named: a vector tile layer added while the view is tilted is named once it
    /// is flattened, when frames drawn with the lock leave its labels out.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_tile_layer_added_to_a_tilted_view_is_named_once_flattened() {
        use rustgis_engine::render::rustgis_tiles::{cache, mvt};
        let _turn = crate::fetching::turn();
        let empty = mvt::encode(&mvt::Tile { layers: Vec::new() });
        cache::set_fetcher(move |_, done| done(Ok(empty.clone())));
        let mut app = RustGisApp::with_sample();
        app.map.gpu_enabled = false;
        app.run("labels.enable", json!({"layer": "Cities", "on": true})).expect("labels");
        app.run("map.projection", json!({"type": "mercator"})).expect("mercator");
        let mut h = app_harness(app);
        h.step();
        land(&mut h);
        h.state_mut().run("labels.lock", json!({"on": true})).expect("lock");
        h.step();
        land(&mut h);
        assert!(h.state().session.map().label_lock.is_some(), "Lock took a lock on the flat map");
        let mark = h.state().session.notice_mark();
        h.state_mut().run("map.setPitch", json!({"pitch": 30})).expect("tilt");
        h.step();
        land(&mut h);
        h.state_mut()
            .run("map.addTiles", json!({"url": "https://tilted-lock.test/{z}/{x}/{y}.pbf", "kind": "vector", "name": "Places"}))
            .expect("vector tiles");
        h.step();
        land(&mut h);
        assert!(h.state().session.map().label_lock.is_some(), "the lock holds while tilted");
        assert_eq!(said_with(h.state(), mark, LossCode::DroppedLockedTileLabel), Vec::<String>::new(), "a tilted view hides no tile label");
        h.state_mut().run("map.setPitch", json!({"pitch": 0})).expect("flatten");
        h.step();
        land(&mut h);
        let said = said_with(h.state(), mark, LossCode::DroppedLockedTileLabel);
        assert!(said.len() == 1 && said[0].contains("Places"), "named once flattened: {said:?}");
    }

    /// #4607: Lock turned on in a pitched view drawn without a graphics card takes no lock (a tilted
    /// frame never does); flattened and turned by hand, its frame is drawn on a worker's copy at the
    /// same revision, and the lock that copy took is the live map's: no later frame takes one.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_lock_taken_on_a_turned_map_holds() {
        let mut app = RustGisApp::with_sample();
        // Drawn without a graphics card, even with `RUSTGIS_GPU` set.
        app.map.gpu_enabled = false;
        app.run("labels.enable", json!({"layer": "Cities", "on": true})).expect("labels");
        app.run("map.setBearing", json!({"bearing": 17})).expect("bearing");
        app.run("map.setPitch", json!({"pitch": 30})).expect("pitch");
        let mut h = app_harness(app);
        h.step();
        land(&mut h);
        h.state_mut().run("labels.lock", json!({"on": true})).expect("lock");
        h.step();
        land(&mut h);
        assert!(h.state().session.map().label_lock.is_none(), "a tilted frame takes no lock");
        let camera = &mut h.state_mut().session.map_mut().camera;
        camera.pitch = 0.0;
        camera.bearing = 25.0;
        h.step();
        assert_eq!(
            h.state().map.tilt_settle.key().map(|k| k.rev),
            Some(h.state().session.revision),
            "the turned frame is drawn on the worker"
        );
        h.state_mut().map.tilt_settle.wait_for_result().expect("the turned frame");
        h.step();
        assert!(h.state().session.map().label_lock.is_some(), "the lock the worker took is in the live map");
    }

    /// The texts of the notices since `mark` that say labels were locked without some layers' rows
    /// (`DroppedLockedLabel`).
    fn locked_without(app: &RustGisApp, mark: u64) -> Vec<String> {
        said_with(app, mark, LossCode::DroppedLockedLabel)
    }

    /// The texts of the notices since `mark` with the loss code `code`.
    fn said_with(app: &RustGisApp, mark: u64, code: LossCode) -> Vec<String> {
        app.session.notices_since(mark).iter().filter(|n| n.loss() == Some(code)).map(|n| n.text.clone()).collect()
    }

    /// Takes in the reads of the map's view that have landed, as a frame does before the worker's copy.
    fn take_in_reads(app: &mut RustGisApp) {
        let view = View { width: 300.0, height: 200.0, pixels_per_point: 1.0, camera: app.session.map().camera, sky: true };
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30); // test-wait: a bound on the read's completion, not a timer
        while rustgis_engine::render::sync_view(app.session.map_mut(), &view) {
            assert!(std::time::Instant::now() < end, "the read never landed");
            std::thread::yield_now();
        }
    }

    /// A [`held_map`] with labels on "Sites", settled, its reads held, a definition query reading
    /// the view again, and Lock on: the frame drawn without the read (after the wait for it) has
    /// landed and isn't taken yet. `before` changes the map before it settles.
    fn locked_while_reading(labels: bool, before: impl FnOnce(&mut RustGisApp)) -> (RustGisApp, std::sync::Arc<HeldState>, Stepper, u64) {
        let (mut app, state) = held_map(false);
        if labels {
            app.run("labels.enable", json!({"layer": "Sites", "on": true})).expect("labels");
        }
        before(&mut app);
        let mut stepper = Stepper::new();
        stepper.settled(&mut app);
        let mark = app.session.notice_mark();
        state.hold(true);
        only(&mut app, "k = 1");
        app.run("labels.lock", json!({"on": true})).expect("lock");
        assert_eq!(stepper.step(&mut app, 0.05), None, "drawn on the UI thread");
        assert!(!app.map.tilt_settle.busy(), "waits a moment for the read");
        assert_eq!(stepper.step(&mut app, STREAM_WAIT_S + 0.1), None);
        assert!(app.map.tilt_settle.busy(), "then draws what there is");
        assert_eq!(app.map.tilt_settle.key().map(|k| k.rev), Some(app.session.revision), "Lock's frame");
        app.map.tilt_settle.wait_for_result().expect("the worker's frame");
        assert!(reading(&app), "the read is still on its way");
        (app, state, stepper, mark)
    }

    /// Steps frames until the live map holds a lock, within `seconds` of the map's clock.
    #[cfg(not(target_arch = "wasm32"))]
    fn locks_within(app: &mut RustGisApp, stepper: &mut Stepper, seconds: f64) -> bool {
        let end = stepper.time + seconds;
        while stepper.time < end {
            if app.map.tilt_settle.busy() {
                app.map.tilt_settle.wait_for_result().expect("the worker's frame");
            }
            stepper.step(app, 0.05);
            if app.session.map().label_lock.is_some() {
                return true;
            }
        }
        false
    }

    /// A settled [`held_map`] with labels on "Sites".
    #[cfg(not(target_arch = "wasm32"))]
    fn labelled_held_map() -> (RustGisApp, std::sync::Arc<HeldState>, Stepper) {
        let (mut app, state) = held_map(false);
        app.run("labels.enable", json!({"layer": "Sites", "on": true})).expect("labels");
        let mut stepper = Stepper::new();
        stepper.settled(&mut app);
        (app, state, stepper)
    }

    /// #5115: a frame drawn while the map moves takes no lock, on the worker or on the live map;
    /// the first frame of the map at rest does, though nothing else changed since.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_moving_map_takes_no_lock() {
        let _turn = crate::fetching::turn();
        for inline in [false, true] {
            let (mut app, _state, mut stepper) = labelled_held_map();
            app.map.inline_frames = inline;
            app.session.map_mut().camera.res *= 3.0;
            app.run("labels.lock", json!({"on": true})).expect("lock");
            app.map.last_interaction = stepper.time + 0.05;
            stepper.step(&mut app, 0.05);
            if !inline {
                assert!(app.map.motion_frame.busy(), "the gap is drawn on the worker");
                app.map.motion_frame.wait_for_result().expect("the motion frame");
                app.map.last_interaction = stepper.time + 0.01;
                stepper.step(&mut app, 0.01);
            }
            assert!(app.session.map().label_lock.is_none(), "inline {inline}: a moving frame's lock");
            stepper.settled(&mut app);
            assert!(app.session.map().label_lock.is_some(), "inline {inline}: the settled frame takes it");
        }
    }

    /// #5115: Lock keeps the labels of the view it was pressed on, even if navigation moves the
    /// camera before the next paint; not where the camera or another command changed before Lock
    /// was pressed, or another command ran after.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn lock_keeps_the_view_it_was_pressed_on() {
        let _turn = crate::fetching::turn();
        // Lock pressed, then a pan in the same frame before paint keeps the displayed frame's places.
        let (mut app, _state, mut stepper) = labelled_held_map();
        let expected = app.map.lock_candidate.as_ref().expect("candidate from settled frame").2.keys.clone();
        assert!(!expected.is_empty());
        app.run("labels.lock", json!({"on": true})).expect("lock");
        stepper.time += 0.01;
        let input = egui::RawInput {
            time: Some(stepper.time),
            events: vec![egui::Event::Key {
                key: egui::Key::ArrowRight,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        };
        let before_center = app.session.map().camera.center;
        let mut output = stepper.ctx.run_ui(input, |ui| {
            ui.set_max_size(vec2(300.0, 200.0));
            main_view(&mut app, ui, &Tokens::light());
        });
        output.textures_delta.clear();
        assert_ne!(app.session.map().camera.center, before_center, "arrow key panned before paint_map");
        assert_eq!(app.session.map().label_lock.as_ref(), Some(&expected), "kept the pressed view's places across the pan");
        stepper.settled(&mut app);
        assert_eq!(app.session.map().label_lock.as_ref(), Some(&expected), "kept once settled");

        // A pan BEFORE Lock is pressed still refuses the displayed frame's candidate.
        let (mut app, _state, mut stepper) = labelled_held_map();
        app.session.map_mut().camera.res *= 1.5;
        app.run("labels.lock", json!({"on": true})).expect("lock");
        stepper.step(&mut app, 0.01);
        assert!(app.session.map().label_lock.is_none(), "a pan before Lock refuses the old view's candidate");
        stepper.settled(&mut app);
        assert!(app.session.map().label_lock.is_some(), "settled frame at new camera takes the lock");

        // Another command after Lock also refuses the displayed frame's candidate.
        let (mut app, _state, mut stepper) = labelled_held_map();
        app.run("labels.lock", json!({"on": true})).expect("lock");
        only(&mut app, "k = 1");
        stepper.step(&mut app, 0.01);
        assert!(app.session.map().label_lock.is_none(), "another command: the old view's lock");
        stepper.settled(&mut app);
        assert!(app.session.map().label_lock.is_some(), "another command");

        // Notice for loading layers is judged at the pressed camera, even if zoomed out before paint.
        let (mut app, state) = held_map(false);
        app.run("labels.enable", json!({"layer": "Sites", "on": true})).expect("labels");
        let drawn = app.session.map().camera;
        let scale = app.session.map().ground_res_at(&drawn) / rustgis_engine::geom::PIXEL_M;
        let id = app.session.map().layer_by_name("Sites").expect("Sites").id;
        app.session.map_mut().layer_mut(id).expect("Sites").min_scale = Some(scale * 2.5);
        let mut stepper = Stepper::new();
        stepper.settled(&mut app);
        app.session.map_mut().layer_mut(id).expect("Sites").source.as_mut().expect("streamed").error = Some("lost".into());
        let mark = app.session.notice_mark();
        app.run("labels.lock", json!({"on": true})).expect("lock");
        app.session.map_mut().camera.res *= 5.0;
        stepper.step(&mut app, 0.01);
        assert!(app.session.map().label_lock.is_some(), "took the pressed view's candidate");
        let said = locked_without(&app, mark);
        assert!(said.len() == 1 && said[0].contains("Sites"), "notice used pressed camera: {said:?}");
        state.hold(false);

        // Stale `lock_pressed` records (wrong map or wrong revision) are never used.
        for wrong_map in [true, false] {
            let (mut app, _state, mut stepper) = labelled_held_map();
            let pressed_camera = app.session.map().camera;
            let map_id = app.session.map().instance_id();
            app.session.run("labels.lock", &json!({"on": true})).expect("lock");
            let rev = app.session.revision;
            app.map.lock_pressed = Some(LockPressed {
                map: if wrong_map { map_id.wrapping_add(1) } else { map_id },
                rev: if wrong_map { rev } else { rev.wrapping_sub(1) },
                camera: pressed_camera,
            });
            app.session.map_mut().camera.res *= 1.5;
            stepper.step(&mut app, 0.01);
            assert!(app.session.map().label_lock.is_none(), "wrong_map {wrong_map}: stale record used");
            stepper.settled(&mut app);
            assert!(app.session.map().label_lock.is_some(), "wrong_map {wrong_map}: settled frame takes lock");
        }
    }

    /// #5115 (point 1): `keeping_unlocked` restores `label_display.locked` even when `draw` panics.
    #[test]
    fn keeping_unlocked_restores_locked_after_panic() {
        let mut map = rustgis_engine::map::Map::new("Map");
        map.label_display.locked = true;
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            keeping_unlocked(&mut map, true, |m| {
                assert!(!m.label_display.locked, "unlocked inside draw");
                panic!("boom");
            });
        }));
        assert!(caught.is_err());
        assert!(map.label_display.locked, "locked restored after panic");
    }

    /// #5115 (point 5): running `labels.lock` on a newly opened project before any draw forgets
    /// only this map's wait and keeps the other locked map's wait.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn lock_before_first_draw_forgets_only_this_maps_wait() {
        let _turn = crate::fetching::turn();
        let (mut app, state) = held_map(false);
        app.run("labels.enable", json!({"layer": "Sites", "on": true})).expect("labels");
        let first_id = app.session.map().instance_id();
        app.session.map_mut().label_display.locked = true;
        state.hold(true);
        app.run("map.new", json!({"name": "Second"})).expect("second map");
        let second_id = app.session.map().instance_id();
        assert_ne!(first_id, second_id);
        // Simulate a newly opened project before its first draw.
        app.session.opened = app.session.opened.wrapping_add(1);
        assert_ne!(app.map.project, Some(app.session.opened));

        app.run("labels.lock", json!({"on": true})).expect("lock second map");
        follow_opened(&mut app);
        assert!(!app.map.lock_waits.contains_key(&second_id), "pressed map must not wait");
        assert!(app.map.lock_waits.contains_key(&first_id), "other locked map keeps its wait");
        state.hold(false);
    }

    /// #5115 (point 6): while the main map waits for its rows, a ready split map at rest still
    /// takes its label lock.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn split_map_takes_lock_while_main_map_waits_for_rows() {
        let _turn = crate::fetching::turn();
        let (mut app, state) = held_map(false);
        app.run("labels.enable", json!({"layer": "Sites", "on": true})).expect("labels");
        let main_idx = app.session.project.active_map;
        app.session.project.maps[main_idx].label_display.locked = true;
        state.hold(true);

        // Add a second map with an in-memory labelled layer (ready immediately), locked at open.
        app.run("map.new", json!({"name": "Split"})).expect("split map");
        let split_idx = app.session.project.active_map;
        let sample = RustGisApp::with_sample();
        let mut cities = sample.session.map().layer_by_name("Cities").expect("Cities").clone();
        cities.labels.enabled = true;
        app.session.project.maps[split_idx].layers.push(cities);
        app.session.project.maps[split_idx].label_display.locked = true;
        app.session.project.active_map = main_idx;
        app.session.opened = app.session.opened.wrapping_add(1);

        // Paint the main map first: it waits for its held rows, setting `lock_deferred`.
        let mut stepper = Stepper::new();
        stepper.step(&mut app, 0.05);
        assert!(app.session.project.maps[main_idx].label_lock.is_none(), "main map waits for rows");
        assert!(app.map.lock_deferred, "main map deferred its lock while waiting for rows");

        // Paint the split map while the main map is still waiting for rows and at rest.
        let ctx = egui::Context::default();
        let input = egui::RawInput { time: Some(stepper.time), max_texture_side: Some(4096), ..Default::default() };
        let mut output = ctx.run_ui(input, |ui| {
            split_view(&mut app, ui, split_idx, Rect::from_min_size(Pos2::ZERO, vec2(400.0, 300.0)), &Tokens::light());
        });
        output.textures_delta.clear();
        let split_locked = app.session.project.maps[split_idx].label_lock.is_some();
        let main_still_unlocked = app.session.project.maps[main_idx].label_lock.is_none();
        state.hold(false);
        assert!(split_locked, "ready split map took its lock while main map waited for rows");
        assert!(main_still_unlocked, "main map still waiting for rows");

        // Linked vs unlinked motion: main-map motion defers a flat linked split map, not an unlinked one.
        for linked in [false, true] {
            app.session.project.link_views = linked;
            app.session.project.maps[split_idx].label_lock = None;
            app.map.split = None;
            app.map.lock_moving = true;
            let input = egui::RawInput { time: Some(stepper.time), max_texture_side: Some(4096), ..Default::default() };
            let mut output = ctx.run_ui(input, |ui| {
                split_view(&mut app, ui, split_idx, Rect::from_min_size(Pos2::ZERO, vec2(400.0, 300.0)), &Tokens::light());
            });
            output.textures_delta.clear();
            assert_eq!(app.session.project.maps[split_idx].label_lock.is_some(), !linked, "linked {linked}: split map motion deferral");
        }
    }

    /// #5115: when the main map is hidden behind Catalog, Model Designer or a layout, `show` still
    /// refreshes `lock_moving` and `lock_deferred` from `app.ws.playing`, waking a linked flat
    /// split map so it takes its owed lock.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn hidden_main_map_refreshes_lock_motion_for_split_map() {
        let mut app = RustGisApp::with_sample();
        app.map.gpu_enabled = false;
        app.map.inline_frames = true;
        let main_idx = app.session.project.active_map;
        app.run("map.new", json!({"name": "Split"})).expect("split map");
        let split_idx = app.session.project.active_map;
        let mut cities = app.session.project.maps[main_idx].layer_by_name("Cities").expect("Cities").clone();
        cities.labels.enabled = true;
        app.session.project.maps[split_idx].layers.push(cities);
        app.session.project.maps[split_idx].label_display.locked = true;
        app.session.project.active_map = main_idx;
        app.session.project.link_views = true;

        let ctx = egui::Context::default();
        let draw_split = |app: &mut RustGisApp, time: f64| {
            let input = egui::RawInput { time: Some(time), max_texture_side: Some(4096), ..Default::default() };
            let mut output = ctx.run_ui(input, |ui| {
                split_view(app, ui, split_idx, Rect::from_min_size(Pos2::ZERO, vec2(400.0, 300.0)), &Tokens::light());
            });
            output.textures_delta.clear();
        };

        // Main map was moving: linked flat split map defers its lock and owes one.
        app.map.lock_moving = true;
        app.map.lock_deferred = true;
        draw_split(&mut app, 1.0);
        assert!(app.session.project.maps[split_idx].label_lock.is_none(), "split map deferred while main map moving");
        assert!(app.map.split_lock_owed, "split map owes a lock");

        // Open Catalog view and draw `show`: motion clears and a repaint is requested for the split map.
        app.ws.catalog_view = true;
        let input = egui::RawInput { time: Some(2.0), max_texture_side: Some(4096), ..Default::default() };
        let mut output = ctx.run_ui(input, |ui| show(&mut app, ui));
        output.textures_delta.clear();
        assert!(!app.map.lock_moving, "Catalog view cleared stale lock_moving");
        assert!(!app.map.lock_deferred, "Catalog view cleared stale lock_deferred");
        assert!(
            output.viewport_output.values().any(|v| v.repaint_delay.is_zero()),
            "repaint requested when stale motion stopped with split_lock_owed"
        );

        // Next split draw takes its owed lock.
        draw_split(&mut app, 2.1);
        assert!(app.session.project.maps[split_idx].label_lock.is_some(), "split map took its owed lock");
        assert!(!app.map.split_lock_owed, "owed flag cleared");

        // While animation playback is active, Catalog view still keeps lock_moving/lock_deferred true.
        app.session.project.maps[split_idx].label_lock = None;
        app.map.split = None;
        app.map.lock_moving = false;
        app.map.lock_deferred = false;
        app.ws.playing = Some((0.0, 0));
        let input = egui::RawInput { time: Some(3.0), max_texture_side: Some(4096), ..Default::default() };
        let mut output = ctx.run_ui(input, |ui| show(&mut app, ui));
        output.textures_delta.clear();
        assert!(app.map.lock_moving, "playing keeps lock_moving true");
        assert!(app.map.lock_deferred, "playing keeps lock_deferred true");
        draw_split(&mut app, 3.1);
        assert!(app.session.project.maps[split_idx].label_lock.is_none(), "split map stays deferred while playing");

        // Docked layout and Model Designer early returns clear stale motion too.
        app.ws.playing = None;
        app.ws.catalog_view = false;
        app.run("layout.new", json!({})).expect("layout");
        app.map.lock_moving = true;
        app.map.lock_deferred = true;
        let input = egui::RawInput { time: Some(4.0), max_texture_side: Some(4096), ..Default::default() };
        let mut output = ctx.run_ui(input, |ui| show(&mut app, ui));
        output.textures_delta.clear();
        assert!(!app.map.lock_moving && !app.map.lock_deferred, "docked layout cleared stale motion");

        app.mb.open = true;
        app.mb.active = true;
        app.map.lock_moving = true;
        app.map.lock_deferred = true;
        let input = egui::RawInput { time: Some(5.0), max_texture_side: Some(4096), ..Default::default() };
        let mut output = ctx.run_ui(input, |ui| show(&mut app, ui));
        output.textures_delta.clear();
        assert!(!app.map.lock_moving && !app.map.lock_deferred, "Model Designer cleared stale motion");
    }

    /// #5115: showing a GPU frame clears any CPU `lock_candidate` from the frame it replaced,
    /// while a declined GPU frame (`show_gpu_frame` returning false) leaves it intact.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn gpu_frame_clears_cpu_lock_candidate() {
        let _turn = crate::fetching::turn();
        let (mut app, _state, stepper) = labelled_held_map();
        assert!(app.map.lock_candidate.is_some(), "CPU settled frame left a lock candidate");
        let cam = app.session.map().camera;
        let view = View { width: 300.0, height: 200.0, pixels_per_point: 1.0, camera: cam, sky: true };
        let key = app.map.key.expect("CPU frame key");

        let gpu_scene = |app: &mut RustGisApp| {
            let Some(rustgis_engine::render::RenderOutput::Gpu(scene)) =
                rustgis_engine::render::render_backend(app.session.map_mut(), &view, rustgis_engine::render::Backend::Gpu)
            else {
                panic!("expected GPU scene for flat blank map");
            };
            scene
        };

        // Declined GPU frame (no render state): candidate survives.
        app.map.gpu_enabled = true;
        let scene = gpu_scene(&mut app);
        assert!(!show_gpu_frame(&mut app, scene, None, &view, key, stepper.time + 0.1));
        assert!(app.map.lock_candidate.is_some(), "declined GPU frame must keep CPU candidate");

        // Shown GPU frame: candidate is cleared (falling back to `apply_gpu_frame` on headless
        // runners without a wgpu adapter).
        let setup = egui_wgpu::WgpuSetup::CreateNew(egui_wgpu::WgpuSetupCreateNew::without_display_handle());
        let instance = pollster::block_on(setup.new_instance());
        let scene = gpu_scene(&mut app);
        match pollster::block_on(egui_wgpu::RenderState::create(
            &egui_wgpu::WgpuConfiguration { wgpu_setup: setup, ..Default::default() },
            &instance,
            None,
            egui_wgpu::RendererOptions::PREDICTABLE,
        )) {
            Ok(rs) => {
                app.set_render_state(Some(rs));
                assert!(show_gpu_frame(&mut app, scene, None, &view, key, stepper.time + 0.2), "GPU frame shown");
            }
            Err(_) => {
                apply_gpu_frame(&mut app, scene, &view, key, stepper.time + 0.2);
            }
        }
        assert!(app.map.lock_candidate.is_none(), "GPU frame must clear CPU lock candidate");
    }

    /// A [`held_map`] as a project saved with Lock on opens: its rows not read yet.
    #[cfg(not(target_arch = "wasm32"))]
    fn opened_locked() -> (RustGisApp, std::sync::Arc<HeldState>, Stepper, u64) {
        let (mut app, state) = held_map(false);
        app.run("labels.enable", json!({"layer": "Sites", "on": true})).expect("labels");
        app.session.map_mut().label_display.locked = true;
        state.hold(true);
        let mark = app.session.notice_mark();
        (app, state, Stepper::new(), mark)
    }

    /// #5115: a project opened with Lock on takes its lock once its rows are in, or after a short
    /// wait, naming what it leaves out; a failed read ends the wait and Lock pressed by hand has
    /// none. The map is drawn meanwhile.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_opened_locked_project_waits_a_while_for_its_rows() {
        let _turn = crate::fetching::turn();
        let (mut app, state, mut stepper, mark) = opened_locked();
        assert!(!locks_within(&mut app, &mut stepper, LOCK_OPEN_WAIT_S - 1.0), "locked without the rows");
        assert!(app.map.texture.is_some(), "drawn meanwhile");
        state.hold(false);
        take_in_reads(&mut app);
        stepper.settled(&mut app);
        let lock = app.session.map().label_lock.clone().expect("locked once the rows are in");
        assert!(!lock.is_empty());
        assert_eq!(locked_without(&app, mark), Vec::<String>::new());

        let (mut app, state, mut stepper, mark) = opened_locked();
        assert!(!locks_within(&mut app, &mut stepper, LOCK_OPEN_WAIT_S - 1.0), "locked without the rows");
        assert!(locks_within(&mut app, &mut stepper, 2.0), "the wait ran out");
        let said = locked_without(&app, mark);
        assert!(said.len() == 1 && said[0].contains("Sites"), "{said:?}");
        state.hold(false);

        let (mut app, state, mut stepper, mark) = opened_locked();
        assert!(!locks_within(&mut app, &mut stepper, 1.0), "locked without the rows");
        state.fails.store(true, std::sync::atomic::Ordering::SeqCst);
        state.hold(false);
        take_in_reads(&mut app);
        assert!(locks_within(&mut app, &mut stepper, 2.0), "a failed read is not waited for");
        let said = locked_without(&app, mark);
        assert!(said.len() == 1 && said[0].contains("Sites"), "{said:?}");

        let (mut app, state, mut stepper, mark) = opened_locked();
        assert!(!locks_within(&mut app, &mut stepper, 1.0), "locked without the rows");
        app.run("labels.lock", json!({"on": true})).expect("lock");
        assert!(locks_within(&mut app, &mut stepper, 2.0), "Lock pressed by hand waited");
        let said = locked_without(&app, mark);
        assert!(said.len() == 1 && said[0].contains("Sites"), "{said:?}");
        state.hold(false);
    }

    /// #4607: a lock is taken from a worker's frame only while what is drawn is what the copy held:
    /// rows taken in since have no label in it, so the next frame takes it. Rows still on their way
    /// (or to be read again after a failed read) aren't waited for: the lock is taken, and a notice
    /// names the labelled layers that were loading in the frame drawn, at the scale it was drawn.
    #[test]
    fn a_lock_waits_for_rows_taken_in_while_the_worker_draws() {
        let _turn = crate::fetching::turn();
        let sites = |app: &RustGisApp| app.session.map().layer_by_name("Sites").expect("Sites").id;

        // Rows taken in while the worker drew: refused, and the next frame takes it, with them.
        let (mut app, state, mut stepper, mark) = locked_while_reading(true, |_| {});
        let job = app.map.tilt_settle.key();
        state.hold(false);
        take_in_reads(&mut app);
        assert!(stepper.step(&mut app, 0.01).is_some(), "the frame drawn without the read shows");
        assert_eq!(app.map.key, job, "Lock's frame landed");
        assert!(app.session.map().label_lock.is_none(), "a lock without the rows taken in since");
        stepper.worker_frame(&mut app);
        let lock = app.session.map().label_lock.clone().expect("the next frame's lock");
        assert!(lock.iter().any(|((layer, ..), _)| *layer == sites(&app)), "with the layer's label: {lock:?}");
        assert_eq!(locked_without(&app, mark), Vec::<String>::new(), "nothing was loading");

        // Taken while the read is on its way: the notice names the layer.
        let (mut app, state, mut stepper, mark) = locked_while_reading(true, |_| {});
        stepper.step(&mut app, 0.01);
        assert!(app.session.map().label_lock.is_some(), "the lock is taken without the rows on their way");
        let said = locked_without(&app, mark);
        assert!(said.len() == 1 && said[0].contains("Sites"), "{said:?}");
        state.hold(false);

        // Judged on the frame shown, at the view it was drawn for: Lock's frame, drawn where the
        // layer was drawn and loading, isn't shown once the live map has zoomed out past the
        // layer's scale range, so it brings no lock; the frame drawn there takes it, and no notice
        // names the layer, which isn't drawn there.
        let (mut app, state, mut stepper, mark) = locked_while_reading(true, |app| {
            let map = app.session.map_mut();
            let scale = map.ground_res_at(&map.camera) / rustgis_engine::geom::PIXEL_M;
            let id = map.layer_by_name("Sites").expect("Sites").id;
            map.layer_mut(id).expect("Sites").min_scale = Some(scale * 2.5);
        });
        app.session.map_mut().camera.res *= 5.0;
        stepper.step(&mut app, 0.01);
        assert!(app.session.map().label_lock.is_none(), "the lock of a frame not shown was taken");
        stepper.worker_frame(&mut app);
        assert!(app.session.map().label_lock.is_some(), "the frame shown takes the lock");
        assert_eq!(locked_without(&app, mark), Vec::<String>::new(), "a layer the frame shown doesn't draw named");
        state.hold(false);

        // Taken after a failed read: its rows come when it is read again.
        let (mut app, state) = held_map(false);
        app.run("labels.enable", json!({"layer": "Sites", "on": true})).expect("labels");
        let mut stepper = Stepper::new();
        stepper.settled(&mut app);
        state.fails.store(true, std::sync::atomic::Ordering::SeqCst);
        only(&mut app, "k = 1");
        stepper.settled(&mut app);
        let id = sites(&app);
        assert!(app.session.map().layer(id).and_then(|l| l.source.as_ref()).is_some_and(|s| s.error.is_some()), "the read failed");
        assert!(!reading(&app));
        let mark = app.session.notice_mark();
        app.run("labels.lock", json!({"on": true})).expect("lock");
        stepper.worker_frame(&mut app);
        assert!(app.session.map().label_lock.is_some(), "the lock is taken");
        let said = locked_without(&app, mark);
        assert!(said.len() == 1 && said[0].contains("Sites"), "{said:?}");

        // A layer without labels loading loses no label: no notice.
        let (mut app, state, mut stepper, mark) = locked_while_reading(false, |_| {});
        stepper.step(&mut app, 0.01);
        assert!(app.session.map().label_lock.is_some(), "the lock is taken");
        assert_eq!(locked_without(&app, mark), Vec::<String>::new(), "a layer without labels named");
        state.hold(false);

        // A layer drawn from its whole file isn't waited for, nor named: its view's rows only select.
        let (mut app, state) = held_map(true);
        app.run("labels.enable", json!({"layer": "Sites", "on": true})).expect("labels");
        let mut stepper = Stepper::new();
        stepper.settled(&mut app);
        let mark = app.session.notice_mark();
        state.hold(true);
        only(&mut app, "k = 1");
        app.run("labels.lock", json!({"on": true})).expect("lock");
        assert_eq!(stepper.step(&mut app, 0.05), None, "drawn on the UI thread");
        assert!(app.map.tilt_settle.busy(), "drawn at once, without waiting for the view's read");
        app.map.tilt_settle.wait_for_result().expect("the worker's frame");
        assert!(reading(&app), "the read is still on its way");
        stepper.step(&mut app, 0.01);
        assert!(app.session.map().label_lock.is_some(), "the lock is taken");
        assert_eq!(locked_without(&app, mark), Vec::<String>::new(), "a layer drawn from its whole file named");
        state.hold(false);
    }

    /// #4607: the layers whose late rows a lock leaves unlabelled are judged at the camera given
    /// (the frame drawn's), and only those labelled and loading or failed.
    #[test]
    fn the_lock_notice_uses_the_camera_it_is_given() {
        let (mut app, _state) = held_map(false);
        app.run("labels.enable", json!({"layer": "Sites", "on": true})).expect("labels");
        let map = app.session.map_mut();
        let drawn = map.camera;
        let mut zoomed_out = drawn;
        zoomed_out.res *= 5.0;
        let scale = map.ground_res_at(&drawn) / rustgis_engine::geom::PIXEL_M;
        let id = map.layer_by_name("Sites").expect("Sites").id;
        let layer = map.layer_mut(id).expect("Sites");
        layer.min_scale = Some(scale * 2.5);
        let source = layer.source.as_mut().expect("streamed");
        source.error = Some("the server went away".into());
        let map = app.session.map();
        assert_eq!(rustgis_engine::cmd::labels::labels_still_loading(map, &drawn, Some(200.0)), ["Sites"]);
        assert_eq!(
            rustgis_engine::cmd::labels::labels_still_loading(map, &zoomed_out, Some(200.0)),
            Vec::<String>::new(),
            "not drawn at that scale"
        );
        // Label class outside its scale or viewing-distance range: none.
        app.session.map_mut().layer_mut(id).expect("Sites").labels.default.min_scale = Some(scale * 0.5);
        assert_eq!(
            rustgis_engine::cmd::labels::labels_still_loading(app.session.map(), &drawn, Some(200.0)),
            Vec::<String>::new(),
            "label class outside scale range"
        );
        app.session.map_mut().layer_mut(id).expect("Sites").labels.default.min_scale = None;
        let dist = rustgis_engine::render::viewing_distance(app.session.map().ground_res_at(&drawn), 200.0);
        app.session.map_mut().layer_mut(id).expect("Sites").labels.default.farthest = Some(dist * 0.5);
        assert_eq!(
            rustgis_engine::cmd::labels::labels_still_loading(app.session.map(), &drawn, Some(200.0)),
            Vec::<String>::new(),
            "label class outside viewing distance"
        );
        app.session.map_mut().layer_mut(id).expect("Sites").labels.default.farthest = None;
        // Nothing loading or failed: none.
        let set_error = |app: &mut RustGisApp, error: Option<&str>| {
            let layer = app.session.map_mut().layer_mut(id).expect("Sites");
            layer.source.as_mut().expect("streamed").error = error.map(String::from);
        };
        set_error(&mut app, None);
        for camera in [drawn, zoomed_out] {
            assert_eq!(rustgis_engine::cmd::labels::labels_still_loading(app.session.map(), &camera, Some(200.0)), Vec::<String>::new());
        }
        // Without labels: none.
        set_error(&mut app, Some("the server went away"));
        app.run("labels.enable", json!({"layer": "Sites", "on": false})).expect("labels off");
        for camera in [drawn, zoomed_out] {
            assert_eq!(rustgis_engine::cmd::labels::labels_still_loading(app.session.map(), &camera, Some(200.0)), Vec::<String>::new());
        }
    }

    /// #5115 (8): a coarse preview drawn while the exact settled frame is still on the worker
    /// (`draft: true`, `preview_ppp <= 0.75`) must not take the label lock: the exact settled
    /// frame takes it instead, the way globe drafts skip `take_lock`. A lock already held is kept.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_lock_is_not_taken_by_a_coarse_preview() {
        use rustgis_engine::render::rustgis_tiles::cache;
        let _turn = crate::fetching::turn();
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(256, 256, image::Rgba([90, 140, 90, 255])).write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        let tile = bytes.into_inner();
        cache::set_fetcher(move |_, done| done(Ok(tile.clone())));
        let mut app = RustGisApp::with_sample();
        app.map.gpu_enabled = false;
        app.map.inline_frames = true;
        app.run("labels.enable", json!({"layer": "Cities", "on": true})).expect("labels");
        app.run("map.addTiles", json!({"url": "https://preview-lock.test/{z}/{x}/{y}.png", "name": "Tiles"})).expect("tiles");
        let mut h = app_harness(app);
        h.step();
        land(&mut h);
        assert!(h.state().map.key.is_some_and(|k| !k.draft), "initial exact frame");
        // Slow frame: `keep_frame` is false, so a coarse preview runs while the worker draws the
        // exact frame for Lock.
        h.state_mut().map.render_ms = KEEP_FRAME_MS + 1;
        // No frame of the view is kept: Lock takes a frame drawn after it is pressed.
        h.state_mut().map.lock_candidate = None;
        h.state_mut().run("labels.lock", json!({"on": true})).expect("lock");
        h.step();
        assert!(h.state().map.tilt_settle.busy(), "the exact frame is on the worker");
        assert!(h.state().map.key.is_some_and(|k| k.rev == h.state().session.revision && k.draft), "the coarse preview ran");
        assert!(h.state().session.map().label_lock.is_none(), "a coarse preview must not take a lock");
        assert!(h.state().session.map().label_display.locked, "Lock stays on after the preview");
        land(&mut h);
        assert!(h.state().map.key.is_some_and(|k| k.rev == h.state().session.revision && !k.draft), "the exact frame settled");
        let settled_lock = h.state().session.map().label_lock.clone().expect("the exact settled frame takes the lock");
        // With a lock already held, a subsequent coarse preview keeps that lock intact.
        h.state_mut().map.render_ms = KEEP_FRAME_MS + 1;
        h.state_mut().run("layer.transparency", json!({"layer": "Countries", "value": 50})).expect("transparency");
        h.step();
        assert!(h.state().map.key.is_some_and(|k| k.rev == h.state().session.revision && k.draft), "the coarse preview ran for the change");
        assert_eq!(h.state().session.map().label_lock, Some(settled_lock), "a held lock is preserved across a coarse preview");
        land(&mut h);
    }

    /// #5115 (2): a label lock taken directly by a live-map frame (inline/fallback renders and the
    /// side-by-side second map) must emit `DroppedLockedLabel` for labelled layers whose rows are
    /// still loading or failed, emit it once per lock, and stay quiet when all rows are in.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_lock_taken_on_a_live_frame_names_loading_layers() {
        let _turn = crate::fetching::turn();

        // 1. Live inline frame while a labelled layer's read is still pending.
        let (mut app, state) = held_map(false);
        app.map.inline_frames = true;
        app.run("labels.enable", json!({"layer": "Sites", "on": true})).expect("labels");
        let mut stepper = Stepper::new();
        stepper.settled(&mut app);
        state.hold(true);
        only(&mut app, "k = 1");
        let mark = app.session.notice_mark();
        app.run("labels.lock", json!({"on": true})).expect("lock");
        assert!(stepper.step(&mut app, 0.5).is_some(), "live frame rendered inline");
        assert!(!app.map.tilt_settle.busy(), "not drawn on a worker");
        let still_reading = reading(&app);
        let took_lock = app.session.map().label_lock.is_some();
        let said_once = said_with(&app, mark, LossCode::DroppedLockedLabel);
        // Repainting while the same lock holds must not repeat the notice.
        app.session.map_mut().camera.res *= 1.5;
        stepper.step(&mut app, 0.5);
        let said_after_repaint = said_with(&app, mark, LossCode::DroppedLockedLabel);
        state.hold(false);
        assert!(still_reading, "read was still pending");
        assert!(took_lock, "the live frame took the lock");
        assert!(said_once.len() == 1 && said_once[0].contains("Sites"), "pending layer named: {said_once:?}");
        assert_eq!(said_after_repaint.len(), 1, "not repeated while the same lock holds: {said_after_repaint:?}");

        // 2. Live inline frame after a labelled layer's read failed.
        let (mut app, state) = held_map(false);
        app.map.inline_frames = true;
        app.run("labels.enable", json!({"layer": "Sites", "on": true})).expect("labels");
        let mut stepper = Stepper::new();
        stepper.settled(&mut app);
        state.fails.store(true, std::sync::atomic::Ordering::SeqCst);
        only(&mut app, "k = 1");
        stepper.settled(&mut app);
        let mark = app.session.notice_mark();
        app.run("labels.lock", json!({"on": true})).expect("lock");
        assert!(stepper.step(&mut app, 0.5).is_some(), "live frame rendered inline");
        assert!(app.session.map().label_lock.is_some(), "the live frame took the lock");
        let said = said_with(&app, mark, LossCode::DroppedLockedLabel);
        assert!(said.len() == 1 && said[0].contains("Sites"), "failed layer named: {said:?}");

        // 3. Live inline frame when all rows are already in: no notice.
        let (mut app, _state) = held_map(false);
        app.map.inline_frames = true;
        app.run("labels.enable", json!({"layer": "Sites", "on": true})).expect("labels");
        let mut stepper = Stepper::new();
        stepper.settled(&mut app);
        assert!(!reading(&app));
        let mark = app.session.notice_mark();
        app.run("labels.lock", json!({"on": true})).expect("lock");
        assert!(stepper.step(&mut app, 0.5).is_some(), "live frame rendered inline");
        assert!(app.session.map().label_lock.is_some(), "the live frame took the lock");
        assert_eq!(said_with(&app, mark, LossCode::DroppedLockedLabel), Vec::<String>::new(), "clean layer gives no notice");

        // 4. Side-by-side second map (`paint_split_view`) taking a lock while pending, then clean.
        let (mut app, state) = held_map(false);
        app.run("labels.enable", json!({"layer": "Sites", "on": true})).expect("labels");
        let first = app.session.project.active_map;
        app.run("map.new", json!({"name": "Second"})).expect("a second map");
        state.hold(true);
        let Some(m) = app.session.project.maps.get_mut(first) else { panic!("the first map") };
        m.label_display.locked = true;
        let ctx = egui::Context::default();
        let paint_other = |app: &mut RustGisApp| {
            let input = egui::RawInput { max_texture_side: Some(4096), ..Default::default() };
            let mut output = ctx.run_ui(input, |ui| {
                split_view(app, ui, first, Rect::from_min_size(Pos2::ZERO, vec2(400.0, 300.0)), &Tokens::light());
            });
            output.textures_delta.clear();
        };
        let mark = app.session.notice_mark();
        paint_other(&mut app);
        let split_locked = app.session.project.maps[first].label_lock.is_some();
        let split_said = said_with(&app, mark, LossCode::DroppedLockedLabel);
        // Repaint with cache miss while the same lock holds: still one notice.
        app.session.revision += 1;
        paint_other(&mut app);
        let split_said_again = said_with(&app, mark, LossCode::DroppedLockedLabel);
        state.hold(false);
        assert!(split_locked, "the side-by-side map took the lock");
        assert!(split_said.len() == 1 && split_said[0].contains("Sites"), "side-by-side pending layer named: {split_said:?}");
        assert_eq!(split_said_again.len(), 1, "side-by-side notice not repeated while lock holds: {split_said_again:?}");

        // Once the first map's rows are in, a new lock on the side-by-side map gives no notice.
        let view = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera: app.session.project.maps[first].camera, sky: true };
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30); // test-wait: a bound on the read's completion, not a timer
        while rustgis_engine::render::sync_view(&mut app.session.project.maps[first], &view) {
            assert!(std::time::Instant::now() < end, "the read never landed");
            std::thread::yield_now();
        }
        app.session.project.maps[first].label_lock = None;
        app.session.revision += 1;
        let clean_mark = app.session.notice_mark();
        paint_other(&mut app);
        assert!(app.session.project.maps[first].label_lock.is_some(), "the side-by-side map took a clean lock");
        assert_eq!(
            said_with(&app, clean_mark, LossCode::DroppedLockedLabel),
            Vec::<String>::new(),
            "side-by-side clean layer gives no notice"
        );
    }

    /// #5115 (7): a lock taken while a labelled layer holds a failed placeholder window whose
    /// error was cleared names that layer once.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_lock_taken_with_a_cleared_failed_window_names_the_layer() {
        let _turn = crate::fetching::turn();
        let (mut app, state) = held_map(false);
        app.map.inline_frames = true;
        app.run("labels.enable", json!({"layer": "Sites", "on": true})).expect("labels");
        let mut stepper = Stepper::new();
        stepper.settled(&mut app);
        state.fails.store(true, std::sync::atomic::Ordering::SeqCst);
        only(&mut app, "k = 1");
        stepper.settled(&mut app);
        let id = app.session.map().layer_by_name("Sites").expect("Sites").id;
        {
            let source = app.session.map_mut().layer_mut(id).expect("Sites").source.as_mut().expect("streamed");
            assert!(source.error.is_some(), "the read failed");
            assert!(source.window().is_some(), "failed read installed a placeholder window");
            // Simulate a cleared error leaving the failed placeholder window behind.
            source.error = None;
        }
        assert!(!reading(&app));
        let mark = app.session.notice_mark();
        app.run("labels.lock", json!({"on": true})).expect("lock");
        assert!(stepper.step(&mut app, 0.5).is_some(), "live frame rendered inline");
        assert!(app.session.map().label_lock.is_some(), "the live frame took the lock");
        let said = said_with(&app, mark, LossCode::DroppedLockedLabel);
        assert!(said.len() == 1 && said[0].contains("Sites"), "cleared failed placeholder named: {said:?}");
        // Repainting while the same lock holds must not repeat the notice.
        app.session.map_mut().camera.res *= 1.5;
        stepper.step(&mut app, 0.5);
        assert_eq!(said_with(&app, mark, LossCode::DroppedLockedLabel).len(), 1, "not repeated while lock holds");
    }

    /// #5115 (7): the live map reads a failed view again once what a page's copy read is taken back
    /// ([`Session::land_noted`], as the Layout view's worker does), though it had drawn since the
    /// copy's read landed and nothing else changes.
    ///
    /// [`Session::land_noted`]: rustgis_engine::Session::land_noted
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_failed_view_is_read_again_when_a_page_copy_clears_its_error() {
        let _turn = crate::fetching::turn();
        let (mut app, state) = held_map(false);
        app.map.inline_frames = true;
        let mut stepper = Stepper::new();
        stepper.settled(&mut app);
        state.fails.store(true, std::sync::atomic::Ordering::SeqCst);
        only(&mut app, "k = 1");
        stepper.settled(&mut app);
        let id = app.session.map().layer_by_name("Sites").expect("Sites").id;
        assert!(app.session.map().layer(id).expect("Sites").source.as_ref().is_some_and(|s| s.has_failed_window()));

        // A page reads another view on its copy, which reads well.
        let mut copy = app.session.page_maps();
        state.fails.store(false, std::sync::atomic::Ordering::SeqCst);
        let source = copy.maps_mut()[0].layer_mut(id).expect("Sites").source.as_mut().expect("streamed");
        source.start(Extent::new(-80.0, -40.0, 80.0, 40.0), true);
        assert!(matches!(source.poll(true), rustgis_engine::map::source::Polled::Done(..)));
        // The map draws while the page is still on its way.
        stepper.settled(&mut app);
        let reads = state.reads();

        app.session.land_noted(&mut copy);
        stepper.settled(&mut app);
        let layer = app.session.map().layer(id).expect("Sites");
        assert!(state.reads() > reads, "the view was not read again");
        assert!(!layer.dataset.features.is_empty(), "the view has its rows");
        assert_eq!(layer.source.as_ref().expect("streamed").error, None);
    }

    /// #5115 (6): a lock taken while a labelled layer holds a view-window sample (small
    /// `source.limit`) names it once; a complete layer is not named.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_lock_taken_on_a_view_window_sampled_layer_names_it_once() {
        let _turn = crate::fetching::turn();
        let (mut app, _state) = held_map(false);
        app.map.inline_frames = true;
        app.run("labels.enable", json!({"layer": "Sites", "on": true})).expect("labels");
        let id = app.session.map().layer_by_name("Sites").expect("Sites").id;
        app.session.map_mut().layer_mut(id).expect("Sites").source.as_mut().expect("streamed").limit = 1;
        let mut stepper = Stepper::new();
        stepper.settled(&mut app);
        let source = app.session.map().layer(id).expect("Sites").source.as_ref().expect("streamed");
        assert_eq!(source.sampled(), Some((1, 2)), "the view window is sampled");
        assert!(!reading(&app) && source.error.is_none());

        // Paused, no label is drawn and no lock taken, so nothing is lost yet: the layer is named by
        // the frame that takes the lock once Pause is off.
        let mark = app.session.notice_mark();
        app.run("labels.pause", json!({"on": true})).expect("pause");
        app.run("labels.lock", json!({"on": true})).expect("lock");
        stepper.step(&mut app, 0.5);
        assert!(app.session.map().label_lock.is_none(), "no lock while paused");
        assert_eq!(said_with(&app, mark, LossCode::DroppedLockedLabel), Vec::<String>::new());
        app.run("labels.pause", json!({"on": false})).expect("resume");
        assert!(stepper.step(&mut app, 0.5).is_some(), "live frame rendered inline");
        assert!(app.session.map().label_lock.is_some(), "the live frame took the lock");
        let said = said_with(&app, mark, LossCode::DroppedLockedLabel);
        assert!(said.len() == 1 && said[0].contains("Sites"), "sampled layer named: {said:?}");
        // Repainting while the same lock holds must not repeat the notice.
        app.session.map_mut().camera.res *= 1.2;
        stepper.step(&mut app, 0.5);
        assert_eq!(said_with(&app, mark, LossCode::DroppedLockedLabel).len(), 1, "not repeated while lock holds");

        // A complete layer (no sample) is not named.
        let (mut clean, _state) = held_map(false);
        clean.map.inline_frames = true;
        clean.run("labels.enable", json!({"layer": "Sites", "on": true})).expect("labels");
        let mut stepper = Stepper::new();
        stepper.settled(&mut clean);
        let cid = clean.session.map().layer_by_name("Sites").expect("Sites").id;
        assert_eq!(clean.session.map().layer(cid).expect("Sites").source.as_ref().expect("streamed").sampled(), None);
        let mark = clean.session.notice_mark();
        clean.run("labels.lock", json!({"on": true})).expect("lock");
        assert!(stepper.step(&mut clean, 0.5).is_some());
        assert!(clean.session.map().label_lock.is_some());
        assert_eq!(said_with(&clean, mark, LossCode::DroppedLockedLabel), Vec::<String>::new(), "complete layer is not named");
    }

    /// A change to what is drawn (a selection, a definition query, a layer hidden or moved) or to the
    /// view's size is drawn off the UI thread: no frame draws the map meanwhile, the frame on screen
    /// stands in, and the frame that lands is the one the UI thread draws for the change.
    #[test]
    fn a_change_to_what_is_drawn_settles_off_frame() {
        let ctx = egui::Context::default();
        // A second between frames: the view's size holds and the map rests between them.
        let time = std::cell::Cell::new(10.0);
        // The map's picture when a frame drew one.
        let frame = |app: &mut RustGisApp, size: f32| {
            time.set(time.get() + 1.0);
            let input = egui::RawInput { time: Some(time.get()), ..Default::default() };
            let before = app.map.last_render;
            let mut output = ctx.run_ui(input, |ui| {
                ui.set_max_size(vec2(size, 200.0));
                main_view(app, ui, &Tokens::light());
            });
            let id = app.map.texture.as_ref().map(|t| t.id());
            let image = id.and_then(|id| output.textures_delta.set.get(&id)).and_then(|deltas| {
                let egui::ImageData::Color(image) = &deltas.last()?.image;
                Some(image.pixels().to_vec())
            });
            output.textures_delta.clear();
            (app.map.last_render != before).then_some(image).flatten()
        };
        let changes: [(&str, Value); 4] = [
            ("select.rows", json!({"layer": "Cities", "rows": [0, 1, 2]})),
            ("layer.definitionQuery", json!({"layer": "Cities", "where": "pop_max > 5000000"})),
            ("layer.visibility", json!({"layer": "Countries", "visible": false})),
            ("layer.move", json!({"layer": "Cities", "to": 0})),
        ];
        let app = |inline| {
            let mut app = RustGisApp::with_sample();
            assert!(app.session.map().tiles.is_empty());
            app.map.hide_overlays = true;
            app.map.inline_frames = inline;
            app
        };
        let (mut off, mut here) = (app(false), app(true));
        assert!(frame(&mut off, 300.0).is_some() && frame(&mut here, 300.0).is_some(), "the first frames");
        for (i, (command, params)) in changes.iter().enumerate() {
            off.run(command, params.clone()).expect(command);
            here.run(command, params.clone()).expect(command);
            // Resized as well, after the first change.
            let size = if i == 0 { 300.0 } else { 300.0 + i as f32 * 20.0 };
            let shown = off.map.key.expect("a frame");
            assert_eq!(frame(&mut off, size), None, "{command}: the map was drawn on the UI thread");
            assert_eq!(off.map.key, Some(shown), "{command}: the frame on screen was replaced");
            assert!(off.map.tilt_settle.busy(), "{command}: not drawn on the worker");
            off.map.tilt_settle.wait_for_result().expect(command);
            let landed = frame(&mut off, size).expect("the worker's frame");
            assert_eq!(off.map.key.map(|k| (k.rev, k.draft)), Some((off.session.revision, false)), "{command}");
            let drawn = frame(&mut here, size).expect("the frame drawn here");
            assert!(landed == drawn, "{command}: the worker's frame differs from the one drawn here");
        }
        // A change made while the map still moves (just after a wheel zoom) waits for it to rest,
        // rather than drawing the map on the UI thread, then settles on the worker.
        off.map.last_interaction = time.get() + 0.95;
        for app in [&mut off, &mut here] {
            app.run("select.rows", json!({"layer": "Cities", "rows": [3]})).expect("select while moving");
        }
        let shown = off.map.key.expect("a frame");
        assert_eq!(frame(&mut off, 360.0), None, "drawn on the UI thread while the map moves");
        assert_eq!(off.map.key, Some(shown));
        assert_eq!(frame(&mut off, 360.0), None, "drawn on the UI thread once the map rests");
        assert!(off.map.tilt_settle.busy(), "not drawn on the worker once the map rests");
        off.map.tilt_settle.wait_for_result().expect("select while moving");
        let landed = frame(&mut off, 360.0).expect("the worker's frame");
        let drawn = frame(&mut here, 360.0).expect("the frame drawn here");
        assert!(landed == drawn, "the worker's frame of a change made while moving differs");
        // A change to the view's size alone settles off the UI thread too, once the size holds.
        let shown = off.map.key.expect("a frame");
        for _ in 0..2 {
            assert_eq!(frame(&mut off, 400.0), None, "the map was drawn on the UI thread for its new size");
        }
        assert_eq!(off.map.key, Some(shown));
        assert!(off.map.tilt_settle.busy(), "the new size is not drawn on the worker");
        off.map.tilt_settle.wait_for_result().expect("resize");
        let landed = frame(&mut off, 400.0).expect("the worker's frame");
        // Drawn here once the size holds.
        let drawn = (0..2).find_map(|_| frame(&mut here, 400.0)).expect("the resized frame drawn here");
        assert!(landed == drawn, "the worker's resized frame differs from the one drawn here");
    }

    /// Each change to a tilted map's terrain water (set, glint, shore, level, another layer, off,
    /// Undo and Redo, and a project opened with water) is drawn off the UI thread, the frame on
    /// screen standing in, and the frame that lands is of the map as it now is: never a picture of
    /// the water before the change.
    #[test]
    fn a_change_to_terrain_water_settles_off_frame() {
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let ctx = egui::Context::default();
        let time = std::cell::Cell::new(10.0);
        // The map's picture when a frame drew one.
        let frame = |app: &mut RustGisApp| {
            time.set(time.get() + 1.0);
            let input = egui::RawInput { time: Some(time.get()), ..Default::default() };
            let before = app.map.last_render;
            let mut output = ctx.run_ui(input, |ui| {
                ui.set_max_size(vec2(300.0, 200.0));
                main_view(app, ui, &Tokens::light());
            });
            let id = app.map.texture.as_ref().map(|t| t.id());
            let image = id.and_then(|id| output.textures_delta.set.get(&id)).and_then(|deltas| {
                let egui::ImageData::Color(image) = &deltas.last()?.image;
                Some(image.pixels().to_vec())
            });
            output.textures_delta.clear();
            (app.map.last_render != before).then_some(image).flatten()
        };
        // A frame the change is drawn in on the worker, and the frame it lands in.
        let settle = |app: &mut RustGisApp, what: &str| {
            let shown = app.map.key;
            assert_eq!(frame(app), None, "{what}: the map was drawn on the UI thread");
            assert_eq!(app.map.key, shown, "{what}: the frame on screen was replaced");
            assert!(app.map.tilt_settle.busy(), "{what}: not drawn on the worker");
            app.map.tilt_settle.wait_for_result().expect(what);
            let landed = frame(app).expect("the worker's frame");
            assert_eq!(app.map.key.map(|k| (k.rev, k.draft)), Some((app.session.revision, false)), "{what}: a stale frame");
            landed
        };
        let mut app = RustGisApp::with_sample();
        app.map.hide_overlays = true;
        app.map.inline_frames = false;
        app.session.map_mut().basemap = rustgis_engine::map::Basemap::Blank;
        // A hill, and two lakes high on it, as two layers: in files, to be opened again. Each lake's
        // levels lie above part of the ground inside it, so its water shows.
        let dir = tempfile::tempdir().unwrap();
        let n = 64usize;
        let heights: Vec<f32> = (0..n * n)
            .map(|i| {
                let (x, y) = ((i % n) as f32 / n as f32 - 0.5, (i / n) as f32 / n as f32 - 0.5);
                3000.0 * (-(x * x + y * y) * 20.0).exp()
            })
            .collect();
        let gt = GeoTransform { origin_x: 9.0, origin_y: 49.0, pixel_width: 2.0 / n as f64, pixel_height: -2.0 / n as f64 };
        let dem = Raster::new("dem", n as u32, n as u32, vec![heights], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        std::fs::write(dir.path().join("dem.tif"), rustgis_engine::data::raster::geotiff::write(&dem, 0).unwrap()).unwrap();
        for (name, x0, level, deep) in [("tarns", 9.8, 2500.0, 2700.0), ("ponds", 10.0, 2700.0, 2500.0)] {
            let ring = json!([[[x0, 47.8], [x0 + 0.3, 47.8], [x0 + 0.3, 48.1], [x0, 48.1], [x0, 47.8]]]);
            let fc = json!({"type": "FeatureCollection", "features": [
                {"type": "Feature", "properties": {"level": level, "deep": deep}, "geometry": {"type": "Polygon", "coordinates": ring}}]});
            std::fs::write(dir.path().join(format!("{name}.geojson")), fc.to_string()).unwrap();
        }
        for name in ["dem.tif", "tarns.geojson", "ponds.geojson"] {
            let path = dir.path().join(name);
            app.run("layer.addData", json!({"path": path.to_string_lossy(), "stream": false})).expect(name);
        }
        app.run("map.terrain", json!({"layer": "dem", "exaggeration": 2})).expect("terrain");
        app.session.map_mut().camera =
            Camera { center: rustgis_engine::geom::lonlat_to_merc(Coord::new(10.0, 47.4)), res: 600.0, bearing: 0.0, pitch: 60.0 };
        app.run("map.setPitch", json!({"pitch": 60})).expect("tilt");
        // The first frame, drawn on the worker as well.
        let mut before = settle(&mut app, "the first frame");
        let water = |w: Value| json!({"water": w});
        let changes: [(&str, &str, Value); 6] = [
            ("set", "map.terrain", water(json!({"layer": "tarns", "level": "level"}))),
            ("glint", "map.terrain", water(json!({"layer": "tarns", "level": "level", "glint": 0.9}))),
            ("shore", "map.terrain", water(json!({"layer": "tarns", "level": "level", "glint": 0.9, "shore": 0.9}))),
            ("level", "map.terrain", water(json!({"layer": "tarns", "level": "deep", "glint": 0.9, "shore": 0.9}))),
            ("layer", "map.terrain", water(json!({"layer": "ponds", "level": "deep", "glint": 0.9, "shore": 0.9}))),
            ("off", "map.terrain", water(json!(false))),
        ];
        let mut pictures = vec![before.clone()];
        for (what, command, params) in changes {
            app.run(command, params).expect(what);
            let landed = settle(&mut app, what);
            assert!(landed != before, "{what}: the water looks as it did");
            pictures.push(landed.clone());
            before = landed;
        }
        // Undo takes the water back to the other layer's, Redo off again: the pictures from then.
        app.run("edit.undo", json!({})).expect("undo");
        assert!(settle(&mut app, "undo") == pictures[5], "undo: not the water before it was turned off");
        app.run("edit.redo", json!({})).expect("redo");
        assert!(settle(&mut app, "redo") == pictures[6], "redo: not the map with the water off");
        // A project opened with water retires the frame before it and draws its own on the worker.
        app.run("edit.undo", json!({})).expect("undo again");
        let with_water = settle(&mut app, "undo again");
        let (saved, _) = app.session.project.saved_text(None).expect("saved");
        app.run("project.openText", json!({"text": saved})).expect("open");
        assert_eq!(frame(&mut app), None, "open: the map was drawn on the UI thread");
        assert!(app.map.tilt_settle.busy(), "open: not drawn on the worker");
        app.map.tilt_settle.wait_for_result().expect("open");
        let opened = frame(&mut app).expect("the opened project's frame");
        assert_eq!(app.map.key.map(|k| (k.rev, k.draft)), Some((app.session.revision, false)), "open: a stale frame");
        assert!(opened == with_water, "open: the water differs from the project saved");
    }

    /// Frames of a map on the CPU, one at a time.
    struct Stepper {
        ctx: egui::Context,
        time: f64,
    }

    impl Stepper {
        fn new() -> Stepper {
            Stepper { ctx: Default::default(), time: 10.0 }
        }

        /// One frame, `dt` seconds later: the picture it put on the map, if it did.
        fn step(&mut self, app: &mut RustGisApp, dt: f64) -> Option<Vec<egui::Color32>> {
            self.time += dt;
            let input = egui::RawInput { time: Some(self.time), ..Default::default() };
            let before = app.map.last_render;
            let mut output = self.ctx.run_ui(input, |ui| {
                ui.set_max_size(vec2(300.0, 200.0));
                main_view(app, ui, &Tokens::light());
            });
            let id = app.map.texture.as_ref().map(|t| t.id());
            let image = id.and_then(|id| output.textures_delta.set.get(&id)).and_then(|deltas| {
                let egui::ImageData::Color(image) = &deltas.last()?.image;
                Some(image.pixels().to_vec())
            });
            output.textures_delta.clear();
            (app.map.last_render != before).then_some(image).flatten()
        }

        /// The worker's frame, put on the map. No frame before it is drawn on this thread.
        fn worker_frame(&mut self, app: &mut RustGisApp) -> Vec<egui::Color32> {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while !app.map.tilt_settle.busy() {
                assert!(std::time::Instant::now() < end, "no frame was started");
                assert_eq!(self.step(app, 0.0001), None, "drawn on the UI thread");
                std::thread::yield_now();
            }
            app.map.tilt_settle.wait_for_result().expect("the worker's frame");
            self.step(app, 0.01).expect("the worker's frame is shown")
        }

        /// The last picture drawn, if any was, once the streamed layers' reads are in and nothing is
        /// left to draw.
        fn settled(&mut self, app: &mut RustGisApp) -> Option<Vec<egui::Color32>> {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
            let (mut last, mut quiet) = (None, 0);
            while quiet < 3 {
                assert!(std::time::Instant::now() < end, "the map never settled");
                let drawn = self.step(app, 0.5);
                quiet = if drawn.is_some() || app.map.drawing() || reading(app) { 0 } else { quiet + 1 };
                last = drawn.or(last);
                std::thread::yield_now();
            }
            last
        }
    }

    fn reading(app: &RustGisApp) -> bool {
        app.session.map().layers.iter().any(|l| l.source.as_ref().is_some_and(|s| s.is_pending()))
    }

    /// A streamed source of two points (`k` = 1 and 2) whose reads wait while `held`.
    struct Held {
        info: rustgis_engine::data::source::SourceInfo,
        rows: Vec<rustgis_engine::data::Feature>,
        state: std::sync::Arc<HeldState>,
        /// Whether the map draws it from its whole file, as a Shapefile, not from the view's rows.
        whole: bool,
    }

    #[derive(Default)]
    struct HeldState {
        held: std::sync::Mutex<bool>,
        freed: std::sync::Condvar,
        fails: std::sync::atomic::AtomicBool,
        /// The reads of a view started, finished, and the times the whole file was drawn.
        reads: std::sync::atomic::AtomicUsize,
        finished: std::sync::atomic::AtomicUsize,
        drawn: std::sync::atomic::AtomicUsize,
    }

    impl HeldState {
        fn hold(&self, held: bool) {
            *self.held.lock().unwrap() = held;
            self.freed.notify_all();
        }
        fn reads(&self) -> usize {
            self.reads.load(std::sync::atomic::Ordering::SeqCst)
        }
        fn finished(&self) -> usize {
            self.finished.load(std::sync::atomic::Ordering::SeqCst)
        }
        fn drawn(&self) -> usize {
            self.drawn.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    impl Held {
        fn batch(&self, features: Vec<rustgis_engine::data::Feature>) -> rustgis_engine::data::source::Batch {
            rustgis_engine::data::source::Batch {
                matched: self.rows.len() as u64,
                features,
                complete: true,
                skipped: 0,
                unread_dates: Vec::new(),
                rounded_dates: Vec::new(),
                null_text: Vec::new(),
                notes: Default::default(),
                not_utf8: Vec::new(),
                every_row: None,
            }
        }
    }

    impl rustgis_engine::data::source::FeatureSource for Held {
        fn info(&self) -> &rustgis_engine::data::source::SourceInfo {
            &self.info
        }
        fn walks_views(&self) -> bool {
            true
        }
        fn read(&self, req: &rustgis_engine::data::source::Request) -> rustgis_engine::data::Result<rustgis_engine::data::source::Batch> {
            self.state.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let held = self.state.held.lock().unwrap();
            drop(self.state.freed.wait_while(held, |held| *held).unwrap());
            if self.state.fails.load(std::sync::atomic::Ordering::SeqCst) {
                self.state.finished.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                return Err(rustgis_engine::data::DataError::Format("the server went away".into()));
            }
            let features: Vec<_> = self.rows.iter().take(req.limit).cloned().collect();
            let mut batch = self.batch(features);
            batch.complete = req.limit >= self.rows.len();
            self.state.finished.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(batch)
        }
        fn streams_chunks(&self) -> bool {
            self.whole
        }
        fn visit_chunks(
            &self,
            _: Option<Extent>,
            _: usize,
            visit: &mut dyn FnMut(Vec<rustgis_engine::data::Feature>) -> rustgis_engine::data::Result<()>,
        ) -> rustgis_engine::data::Result<rustgis_engine::data::source::Batch> {
            self.state.drawn.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            visit(self.rows.clone())?;
            Ok(self.batch(Vec::new()))
        }
    }

    /// A [`Held`] layer, and the state its reads wait on.
    fn held_layer(whole: bool) -> (rustgis_engine::map::source::SourceLayer, std::sync::Arc<HeldState>) {
        use rustgis_engine::data::{Dataset, Field, FieldType, Geometry, GeometryType, Value};
        let mut ds = Dataset::new("Sites", GeometryType::Point, vec![Field::new("k", FieldType::Integer)]);
        for (k, x) in [(1, -20.0), (2, 20.0)] {
            ds.push(Some(Geometry::Point(Coord::new(x, 0.0))), vec![Value::Int(k)]);
        }
        let info = rustgis_engine::data::source::SourceInfo {
            name: "Sites".into(),
            geometry_type: GeometryType::Point,
            fields: ds.fields.clone(),
            crs: "EPSG:4326".into(),
            extent: Extent::new(-30.0, -10.0, 30.0, 10.0),
            count: Some(2),
            format: "Held",
            indexed: false,
            notes: Default::default(),
            zm_dropped: false,
            crs_block: None,
        };
        let state = std::sync::Arc::new(HeldState::default());
        let source = Held { info, rows: ds.features.to_vec(), state: state.clone(), whole };
        (rustgis_engine::map::source::SourceLayer::from_path("sites.gpkg", None, Box::new(source)), state)
    }

    /// A blank map of a [`Held`] layer, "Sites", and the state its reads wait on.
    fn held_map(whole: bool) -> (RustGisApp, std::sync::Arc<HeldState>) {
        let (source, state) = held_layer(whole);
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.map.hide_overlays = true;
        app.map.gpu_enabled = false;
        let map = app.session.map_mut();
        map.basemap = rustgis_engine::map::Basemap::Blank;
        map.add_streamed("Sites", source);
        app.session.view_size = (300.0, 200.0);
        assert!(app.session.zoom_to(&Extent::new(-35.0, -15.0, 35.0, 15.0)));
        (app, state)
    }

    /// Tilts a held map and limits its layer to a far band's scale, outside the camera centre's.
    fn tilt_band_only_view(app: &mut RustGisApp) -> View {
        app.session.map_mut().camera.pitch = 60.0;
        let view = View {
            width: app.session.view_size.0,
            height: app.session.view_size.1,
            pixels_per_point: 1.0,
            camera: app.session.map().camera,
            sky: true,
        };
        let scales = rustgis_engine::render::drawn_scales(app.session.map(), &view);
        let centre = scales[0];
        let farthest = scales.iter().copied().fold(centre, f64::max);
        assert!(farthest > centre * 1.01, "a far band has another scale: {scales:?}");
        app.session.map_mut().layers[0].max_scale = Some((centre + farthest) / 2.0);
        assert!(!app.session.map().draws_at(&app.session.map().layers[0], centre));
        assert!(scales.iter().any(|scale| app.session.map().draws_at(&app.session.map().layers[0], *scale)));
        view
    }

    /// Waits until a held view read lands and is installed on its map.
    fn finish_held_read(app: &mut RustGisApp, state: &HeldState, view: &View) {
        state.hold(false);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30); // test-wait: a bound on the read's completion, not a timer
        while rustgis_engine::render::sync_view(app.session.map_mut(), view) {
            assert!(std::time::Instant::now() < end, "the tilt-band read never landed");
            std::thread::yield_now();
        }
    }

    /// A streamed layer drawn only in a tilted view's far band is awaited at that band's scale.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn awaits_rows_checks_tilt_band_scales() {
        let _turn = crate::fetching::turn();
        let (mut app, state) = held_map(false);
        let view = tilt_band_only_view(&mut app);
        state.hold(true);
        assert!(rustgis_engine::render::sync_view(app.session.map_mut(), &view));
        assert!(app.session.map().layers[0].source.as_ref().is_some_and(|source| source.is_pending()));
        assert!(awaits_rows(app.session.map(), &view));

        finish_held_read(&mut app, &state, &view);
        assert!(!awaits_rows(app.session.map(), &view));
        assert_eq!(app.session.map().layers[0].dataset.features.len(), 2);
    }

    /// A relay screenshot stays unsettled for the same tilt-band-only streamed read.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn relayshot_settled_waits_for_a_tilt_band_scale_read() {
        let _turn = crate::fetching::turn();
        let (mut app, state) = held_map(false);
        let view = tilt_band_only_view(&mut app);
        state.hold(true);
        assert!(rustgis_engine::render::sync_view(app.session.map_mut(), &view));
        assert!(!app.map.drawing(), "the pending source itself is what holds the relay");
        assert!(!crate::relayshot::settled(&app));

        finish_held_read(&mut app, &state, &view);
        assert!(crate::relayshot::map_drawn(&app));
    }

    /// What the map of a [`Held`] layer shows after `change`, drawn on the UI thread.
    fn drawn_inline(change: impl Fn(&mut RustGisApp, &HeldState)) -> Vec<egui::Color32> {
        let (mut app, state) = held_map(false);
        app.map.inline_frames = true;
        let mut stepper = Stepper::new();
        let before = stepper.settled(&mut app);
        change(&mut app, &state);
        stepper.settled(&mut app).or(before).expect("a picture")
    }

    fn only(app: &mut RustGisApp, query: &str) {
        app.run("layer.definitionQuery", json!({"layer": "Sites", "where": query})).expect("the query");
    }

    /// A change made just after a small wheel zoom, while the map still counts as moving, waits for
    /// it to rest on the CPU too: the last frame follows the camera, and the worker draws both.
    #[test]
    fn a_selection_just_after_a_wheel_zoom_is_drawn_by_the_worker() {
        let pictures = [false, true].map(|inline| {
            let mut app = RustGisApp::with_sample();
            app.map.hide_overlays = true;
            app.map.gpu_enabled = false;
            app.map.inline_frames = inline;
            let mut stepper = Stepper::new();
            stepper.settled(&mut app);
            let (key, place) = (app.map.key, app.map.tex_rect);
            app.session.map_mut().camera.res *= 0.96;
            app.map.last_interaction = stepper.time;
            app.run("select.rows", json!({"layer": "Cities", "rows": [0]})).expect("select");
            if inline {
                return stepper.settled(&mut app).expect("a picture");
            }
            assert_eq!(stepper.step(&mut app, 0.05), None, "drawn on the UI thread");
            assert_eq!(app.map.key, key, "the last frame stands in");
            assert_ne!(app.map.tex_rect, place, "where the camera went");
            assert!(!app.map.tilt_settle.busy(), "until the map rests");
            assert!(app.map.drawing(), "a snapshot waits for the change's frame");
            stepper.step(&mut app, 0.3);
            let frame = stepper.worker_frame(&mut app);
            assert!(!app.map.change_waiting, "the change is drawn");
            frame
        });
        assert!(pictures[0] == pictures[1], "the worker's frame differs from the one drawn here");
    }

    /// A streamed read on its way holds the frame a moment, then the worker draws without it and
    /// leaves it to the map: neither lost to the worker's copy nor made again. Once it lands, the
    /// worker draws it. Nothing is drawn on the UI thread.
    #[test]
    fn a_streamed_read_is_the_maps_to_take_and_the_workers_to_draw() {
        let _turn = crate::fetching::turn();
        let (mut app, state) = held_map(false);
        let mut stepper = Stepper::new();
        let full = stepper.settled(&mut app).expect("a picture");
        let (key, reads) = (app.map.key, state.reads());

        state.hold(true);
        only(&mut app, "k = 1");
        assert_eq!(stepper.step(&mut app, 0.05), None, "drawn on the UI thread");
        assert!(!app.map.tilt_settle.busy(), "waits a moment for the read");
        assert!(app.map.drawing(), "a frame is still to come");
        assert_eq!(app.map.key, key, "the last frame stands in");
        assert_eq!(stepper.step(&mut app, STREAM_WAIT_S + 0.1), None);
        assert!(app.map.tilt_settle.busy(), "then draws what there is");
        app.map.tilt_settle.wait_for_result().expect("the worker's frame");
        assert!(reading(&app), "the read is still the map's");

        // Taken in before that frame is shown: it still shows, and the next draws the read.
        state.hold(false);
        let view = View { width: 300.0, height: 200.0, pixels_per_point: 1.0, camera: app.session.map().camera, sky: true };
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while rustgis_engine::render::sync_view(app.session.map_mut(), &view) {
            assert!(std::time::Instant::now() < end, "the read never landed");
            std::thread::yield_now();
        }
        assert!(stepper.step(&mut app, 0.01).is_some(), "the frame drawn without the read shows");
        let landed = stepper.worker_frame(&mut app);
        assert!(!reading(&app));
        assert_eq!(state.reads(), reads + 1, "read once");
        assert!(landed != full, "the query's features alone");
        assert!(landed == drawn_inline(|app, _| only(app, "k = 1")), "the worker's frame differs from the one drawn here");

        // One that lands in time is drawn once.
        state.hold(true);
        only(&mut app, "");
        assert_eq!(stepper.step(&mut app, 0.05), None);
        state.hold(false);
        let landed = stepper.worker_frame(&mut app);
        assert!(landed == full, "every feature again");
        assert_eq!(stepper.step(&mut app, 0.5), None, "drawn again");
        assert!(!app.map.drawing());
    }

    /// Once the moment a change's frame waits for its reads is over, each read that lands is drawn at
    /// once, though others are still on their way.
    #[test]
    fn a_read_landing_after_the_wait_is_drawn_without_another() {
        let _turn = crate::fetching::turn();
        let (mut app, first) = held_map(false);
        let (source, second) = held_layer(false);
        app.session.map_mut().add_streamed("Others", source);
        let mut stepper = Stepper::new();
        stepper.settled(&mut app);
        first.hold(true);
        second.hold(true);
        for layer in ["Sites", "Others"] {
            app.run("layer.definitionQuery", json!({"layer": layer, "where": "k = 1"})).expect("the query");
        }
        assert_eq!(stepper.step(&mut app, 0.05), None);
        assert!(app.map.stream_waiting, "waits for both");
        stepper.step(&mut app, STREAM_WAIT_S + 0.1);
        stepper.worker_frame(&mut app);
        stepper.step(&mut app, 0.01);
        assert!(reading(&app) && !app.map.drawing(), "drawn without either");
        first.hold(false);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !app.map.tilt_settle.busy() {
            assert!(std::time::Instant::now() < end, "the read that landed was never drawn");
            stepper.step(&mut app, 0.0001);
            assert!(!app.map.stream_waiting, "waits again");
            std::thread::yield_now();
        }
        assert!(reading(&app), "the other is still on its way");
        second.hold(false);
        stepper.settled(&mut app);
    }

    /// However a read the frame waits for ends, its frame is drawn: the one standing in doesn't
    /// stay.
    #[test]
    fn a_frame_waiting_for_a_read_is_drawn_when_the_read_fails_or_its_layer_goes() {
        let _turn = crate::fetching::turn();
        let fail = |_: &mut RustGisApp, state: &HeldState| {
            state.fails.store(true, std::sync::atomic::Ordering::SeqCst);
            state.hold(false);
        };
        let remove = |app: &mut RustGisApp, _: &HeldState| {
            app.run("layer.remove", json!({"layer": "Sites"})).expect("remove");
        };
        let hide = |app: &mut RustGisApp, _: &HeldState| {
            app.run("layer.visibility", json!({"layer": "Sites", "visible": false})).expect("hide");
        };
        let ends: [(&str, &dyn Fn(&mut RustGisApp, &HeldState)); 3] = [("fails", &fail), ("removed", &remove), ("hidden", &hide)];
        for (end, ends) in ends {
            let (mut app, state) = held_map(false);
            let mut stepper = Stepper::new();
            let full = stepper.settled(&mut app).expect("a picture");
            state.hold(true);
            only(&mut app, "k = 1");
            assert_eq!(stepper.step(&mut app, 0.05), None);
            assert!(app.map.stream_waiting, "{end}");
            ends(&mut app, &state);
            let shown = stepper.worker_frame(&mut app);
            assert!(!app.map.stream_waiting, "{end}");
            assert!(shown != full, "{end}: the frame from before stays");
            assert!(shown == drawn_inline(|app, _| remove(app, &HeldState::default())), "{end}: not the empty map");
            state.hold(false);
        }
    }

    /// Setting or clearing the definition query of a layer drawn from its whole file draws it once:
    /// the view's rows, read for selecting and identifying, change nothing on screen when they land.
    #[test]
    fn a_layer_drawn_from_its_file_is_drawn_once_for_a_definition_query() {
        let _turn = crate::fetching::turn();
        let (mut app, state) = held_map(true);
        let mut stepper = Stepper::new();
        stepper.settled(&mut app);
        for query in ["k = 1", ""] {
            let (drawn, reads) = (state.drawn(), state.reads());
            state.hold(true);
            only(&mut app, query);
            assert_eq!(stepper.step(&mut app, 0.01), None, "{query}: drawn on the UI thread");
            assert!(app.map.tilt_settle.busy(), "{query}: doesn't wait for the rows");
            stepper.worker_frame(&mut app);
            assert!(reading(&app), "{query}");
            state.hold(false);
            let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while reading(&app) {
                assert!(std::time::Instant::now() < end, "{query}: the rows never landed");
                assert_eq!(stepper.step(&mut app, 0.01), None, "{query}");
                std::thread::yield_now();
            }
            for _ in 0..3 {
                assert_eq!(stepper.step(&mut app, 0.5), None, "{query}: drawn again");
                assert!(!app.map.drawing(), "{query}: drawn again");
            }
            assert_eq!((state.drawn() - drawn, state.reads() - reads), (1, 1), "{query}");
        }
    }

    /// The view's rows of such a layer failing to read draws the file again, which clears the error:
    /// it doesn't stay under Needs attention while the map draws the layer.
    #[test]
    fn a_failed_read_of_a_layer_drawn_from_its_file_is_recovered_by_drawing_it() {
        let _turn = crate::fetching::turn();
        let (mut app, state) = held_map(true);
        let mut stepper = Stepper::new();
        stepper.settled(&mut app);
        let drawn = state.drawn();
        state.hold(true);
        only(&mut app, "k = 1");
        stepper.worker_frame(&mut app);
        state.fails.store(true, std::sync::atomic::Ordering::SeqCst);
        state.hold(false);
        stepper.settled(&mut app);
        assert_eq!(state.drawn() - drawn, 2, "once for the query, once for the failure");
        assert_eq!(app.session.map().layers[0].source.as_ref().unwrap().error, None);
    }

    /// A streamed GeoParquet on a globe view settles, loads its features, and draws them: the
    /// globe drape must not switch the live map's projection and reset its streamed window (#4370).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn globe_streamed_geoparquet_settles_and_draws_points() {
        use rustgis_engine::data::{Dataset, Field, FieldType, Geometry, GeometryType, Value};
        struct TempDir(std::path::PathBuf);
        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _turn = crate::fetching::turn();
        let dir = TempDir(std::env::temp_dir().join(format!("rustgis-globe-parquet-{}", std::process::id())));
        std::fs::create_dir_all(&dir.0).expect("temp dir");
        let path = dir.0.join("points_200.parquet");
        let mut ds = Dataset::new("Sites", GeometryType::Point, vec![Field::new("id", FieldType::Integer)]);
        for i in 0..200 {
            let lon = -10.0 + (i % 20) as f64;
            let lat = 35.0 + (i / 20) as f64 * 2.0;
            ds.push(Some(Geometry::Point(Coord::new(lon, lat))), vec![Value::Int(i)]);
        }
        let bytes = rustgis_engine::data::source::parquet::write(&ds).expect("write geoparquet 1.1");
        std::fs::write(&path, bytes).expect("save geoparquet");

        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.map.hide_overlays = true;
        app.map.gpu_enabled = false;
        app.session.map_mut().basemap = rustgis_engine::map::Basemap::Blank;
        app.session.view_size = (300.0, 200.0);
        assert!(app.session.zoom_to(&Extent::new(-15.0, 30.0, 15.0, 60.0)));

        let mut stepper = Stepper::new();
        app.run("map.projection", json!({"projection": "globe"})).expect("globe");
        let blank_globe = stepper.settled(&mut app).expect("blank globe frame");

        app.run("map.projection", json!({"projection": "web_mercator"})).expect("mercator");
        stepper.settled(&mut app);
        app.session
            .run("layer.addData", &json!({"path": path.display().to_string(), "stream": true, "name": "Points200", "zoom": false}))
            .expect("addData");
        stepper.settled(&mut app);

        app.run("map.projection", json!({"projection": "globe"})).expect("globe again");
        let with_points = stepper.settled(&mut app).expect("globe frame with points");
        let loaded = app.session.map().layer_by_name("Points200").expect("layer").dataset.features.len();
        assert!(loaded > 0, "streamed GeoParquet must load rows on globe (loaded={loaded})");
        assert!(with_points != blank_globe, "globe must draw the streamed GeoParquet points");
    }

    /// A screen snapshot is not settled while a streamed layer's view rows are still being read or
    /// have landed and have not yet been drawn (#4370).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn relayshot_settled_waits_for_pending_streamed_reads() {
        let _turn = crate::fetching::turn();
        // (a) Streamed layer added before the first frame (`has_frame = false`): the inline first
        // frame starts the read without setting `stream_waiting`, so `settled` must still be false.
        let (mut app, state) = held_map(false);
        state.hold(true);
        let mut stepper = Stepper::new();
        let _ = stepper.step(&mut app, 0.05);
        assert!(reading(&app), "initial read should be in flight");
        assert!(!crate::relayshot::map_drawn(&app), "not settled while initial streamed read is pending");
        state.hold(false);
        stepper.settled(&mut app);
        assert!(crate::relayshot::map_drawn(&app), "settled once initial read landed and drew");
        assert_eq!(app.session.map().layer_by_name("Sites").expect("Sites").dataset.features.len(), 2);

        // (b) Streamed read held past `STREAM_WAIT_S`: once the worker draws the stale frame,
        // `drawing()` is false, yet `settled` must remain false while the read is pending and until
        // the landed rows are drawn.
        state.hold(true);
        only(&mut app, "k = 1");
        assert_eq!(stepper.step(&mut app, 0.05), None);
        assert!(!crate::relayshot::map_drawn(&app), "not settled during stream wait");
        stepper.step(&mut app, STREAM_WAIT_S + 0.1);
        stepper.worker_frame(&mut app);
        stepper.step(&mut app, 0.01);
        assert!(reading(&app) && !app.map.drawing(), "drawn stale frame while read still pending");
        assert!(!crate::relayshot::map_drawn(&app), "not settled after STREAM_WAIT_S while read is pending");

        // Once this read finishes on its background thread (`state.finished()` and `generation()`
        // both advance), `settled` stays false until the UI installs and draws the rows.
        let finished_before = state.finished();
        let shown_sources = app.map.key.expect("frame key").sources;
        state.hold(false);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while state.finished() == finished_before || rustgis_engine::map::source::generation() == shown_sources {
            assert!(std::time::Instant::now() < end, "background read never finished");
            std::thread::yield_now();
        }
        assert!(!crate::relayshot::map_drawn(&app), "not settled while landed rows are not yet drawn");

        stepper.settled(&mut app);
        assert!(crate::relayshot::map_drawn(&app), "settled after landed rows are drawn");
        assert_eq!(app.session.map().layer_by_name("Sites").expect("Sites").dataset.features.len(), 2);
    }

    /// A tilted view the GPU declines (over the device's limits) is tried off the UI thread, its
    /// drape standing in, and the drape is kept through each try: after a zoom command (a new
    /// revision) the GPU is tried again and declines again while the drape it finds shows.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_tilted_view_the_gpu_declines_keeps_its_drape_through_each_try() {
        use rustgis_engine::data::{Dataset, Geometry, GeometryType};
        // A device whose buffers can't hold the block's walls.
        let mut setup = egui_wgpu::WgpuSetupCreateNew::without_display_handle();
        let defaults = std::sync::Arc::clone(&setup.device_descriptor);
        setup.device_descriptor = std::sync::Arc::new(move |adapter| {
            let mut d = defaults(adapter);
            d.required_limits.max_buffer_size = 1 << 18;
            d.required_limits.max_storage_buffer_binding_size = d.required_limits.max_storage_buffer_binding_size.min(1 << 18);
            d
        });
        let setup = egui_wgpu::WgpuSetup::CreateNew(setup);
        let instance = pollster::block_on(setup.new_instance());
        let Ok(rs) = pollster::block_on(egui_wgpu::RenderState::create(
            &egui_wgpu::WgpuConfiguration { wgpu_setup: setup, ..Default::default() },
            &instance,
            None,
            egui_wgpu::RendererOptions::PREDICTABLE,
        )) else {
            return;
        };
        let mut session = rustgis_engine::Session::new(rustgis_engine::Project::default());
        {
            let m = session.map_mut();
            m.layers.clear();
            m.basemap = rustgis_engine::map::Basemap::Blank;
            let mut ds = Dataset::new("block", GeometryType::Polygon, vec![]);
            let n = 20_000;
            let ring: Vec<Coord> = (0..=n)
                .map(|i| {
                    let a = std::f64::consts::TAU * f64::from(i % n) / f64::from(n);
                    Coord::new(10.0 + 0.5 * a.cos(), 48.0 + 0.5 * a.sin())
                })
                .collect();
            ds.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
            let id = m.add_dataset(ds);
            if let Some(l) = m.layer_mut(id) {
                l.extrusion = Some(rustgis_engine::map::effects::Extrusion { height: 20_000.0, ..Default::default() });
            }
            m.camera =
                Camera { center: rustgis_engine::geom::lonlat_to_merc(Coord::new(10.0, 48.0)), res: 200.0, bearing: 0.0, pitch: 0.0 };
        }
        let mut app = RustGisApp::new(session);
        app.set_render_state(Some(rs));
        app.map.gpu_enabled = true;
        let mut h =
            egui_kittest::Harness::builder().with_size(vec2(900.0, 600.0)).with_step_dt(1.0 / 60.0).with_max_steps(10_000).build_ui_state(
                |ui, app: &mut RustGisApp| {
                    let ctx = ui.ctx().clone();
                    app.logic(&ctx);
                    app.ui(ui);
                },
                app,
            );
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let step = |h: &mut egui_kittest::Harness<'_, RustGisApp>, what: &str| {
            assert!(std::time::Instant::now() < end, "{what}");
            std::thread::sleep(std::time::Duration::from_millis(2)); // test-wait: polling for frames drawn off the UI thread
            h.step();
        };
        let settle = |h: &mut egui_kittest::Harness<'_, RustGisApp>, what: &str| {
            while h.state().map.key.is_none_or(|k| k.draft || k.rev != h.state().session.revision) || h.state().map.drawing() {
                assert!(h.state().map.tilt_drape.drawn() || h.state().session.map().camera.pitch == 0.0, "{what}: the drape was let go");
                step(h, what);
            }
        };
        settle(&mut h, "the flat frame did not arrive");
        h.state_mut().run("map.setPitch", json!({"pitch": 55})).unwrap();
        h.step();
        assert!(h.state().map.drawing(), "the GPU is tried off the UI thread");
        assert!(h.state().map.tilt_drape.drawn() || h.state_mut().map.tilt_drape.pending(), "with the drape standing in");
        // It lands with the map moving (at rest, the exact frame shown, it waits for the next move).
        while !h.state().map.tilt_drape.drawn() {
            let now = h.ctx.input(|i| i.time);
            h.state_mut().map.last_interaction = now;
            step(&mut h, "the drape did not land");
        }
        settle(&mut h, "the tilted frame did not arrive");
        let cam = h.state().session.map().camera;
        assert_eq!(h.state().map.gpu_turn_declined, Some(super::declined_at(h.state().session.revision, &cam)), "the GPU declined it");
        assert!(h.state().map.gpu_frame.is_none());
        // A zoom command: tried again, the drape standing in and kept through the decline.
        h.state_mut().run("map.zoomIn", json!({})).unwrap();
        h.step();
        assert!(h.state().map.drape_painted, "the drape stands in");
        settle(&mut h, "the zoomed frame did not arrive");
        let cam = h.state().session.map().camera;
        assert_eq!(h.state().map.gpu_turn_declined, Some(super::declined_at(h.state().session.revision, &cam)), "tried again");
        assert!(h.state().map.gpu_frame.is_none() && h.state().map.tilt_drape.drawn());
    }

    /// A tilt's first drape, and the drape after a zoom command (a change, as every command is),
    /// are drawn off the UI thread with their buildings: drawn here, a city's held the window for
    /// seconds. The flat frame stands in for the first, the last drape for the next.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_tilts_first_drape_and_a_zoom_commands_are_drawn_off_the_ui_thread() {
        let mut app = RustGisApp::with_sample();
        app.session.run("layer.extrusion", &json!({"layer": "Countries", "type": "height", "height": 50})).unwrap();
        let mut h =
            egui_kittest::Harness::builder().with_size(vec2(900.0, 600.0)).with_step_dt(1.0 / 60.0).with_max_steps(10_000).build_ui_state(
                |ui, app: &mut RustGisApp| {
                    let ctx = ui.ctx().clone();
                    app.logic(&ctx);
                    app.ui(ui);
                },
                app,
            );
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let step = |h: &mut egui_kittest::Harness<'_, RustGisApp>, what: &str| {
            assert!(std::time::Instant::now() < end, "{what}");
            std::thread::sleep(std::time::Duration::from_millis(2)); // test-wait: polling for frames drawn off the UI thread
            h.step();
        };
        while h.state().map.key.is_none_or(|k| k.draft) || h.state().map.drawing() {
            step(&mut h, "the flat frame did not arrive");
        }
        // Held, the drape's worker waits to build the buildings' mesh: it can't land early.
        let held = h.state().map.tilt_drape.hold_mesh_slot();
        assert!(held.is_some());
        h.state_mut().run("map.setPitch", json!({"pitch": 55})).unwrap();
        for _ in 0..3 {
            let now = h.ctx.input(|i| i.time);
            h.state_mut().map.last_interaction = now;
            h.step();
            assert!(!h.state().map.tilt_drape.drawn(), "no drape drawn in the frame");
            assert!(h.state_mut().map.tilt_drape.pending(), "it is drawn off the UI thread");
            assert!(!h.state().map.drape_painted, "the flat frame stands in");
            assert!(h.state().map.drawing(), "a pending first drape keeps capture readiness false");
        }
        drop(held);
        // It lands with the map moving.
        while !h.state().map.drape_painted {
            let now = h.ctx.input(|i| i.time);
            h.state_mut().map.last_interaction = now;
            step(&mut h, "the drape did not land");
        }
        // Also wait for any resting `warm` drape job to finish so it neither holds the mesh slot
        // nor lingers as a let-go worker when the zoom command starts the next drape (#5220).
        while h.state().map.key.is_none_or(|k| k.draft || k.cam.4 == 0) || h.state().map.drawing() || h.state_mut().map.tilt_drape.pending()
        {
            step(&mut h, "the tilted frame did not arrive");
        }
        let held = h.state().map.tilt_drape.hold_mesh_slot();
        assert!(held.is_some());
        let zoomed = h.state().session.map().camera.res / 2.0;
        h.state_mut().run("map.zoomIn", json!({})).unwrap();
        // With no prior drape worker running, the first frame starts the next drape off the UI
        // thread while the last drape stands in (before the exact zoomed frame can land).
        h.step();
        assert!(h.state().map.drape_painted, "the last drape stands in");
        assert!(h.state().map.tilt_drape.busy(), "the next is drawn off the UI thread");
        drop(held);
        while h.state().map.key.is_none_or(|k| k.draft || k.cam.2 != (zoomed * 1000.0) as i64) || h.state().map.drawing() {
            step(&mut h, "the zoomed frame did not arrive");
        }
    }

    /// A tilted GPU map whose scene already succeeded still routes a zoom command (which bumps
    /// the revision) through the settle worker off the UI thread instead of rebuilding on it.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_tilted_gpu_zoom_command_retries_off_the_ui_thread() {
        let setup = egui_wgpu::WgpuSetup::CreateNew(egui_wgpu::WgpuSetupCreateNew::without_display_handle());
        let instance = pollster::block_on(setup.new_instance());
        let Ok(rs) = pollster::block_on(egui_wgpu::RenderState::create(
            &egui_wgpu::WgpuConfiguration { wgpu_setup: setup, ..Default::default() },
            &instance,
            None,
            egui_wgpu::RendererOptions::PREDICTABLE,
        )) else {
            return;
        };
        let mut session = rustgis_engine::Session::new(rustgis_engine::Project::default());
        {
            let m = session.map_mut();
            m.layers.clear();
            m.basemap = rustgis_engine::map::Basemap::Blank;
            m.camera =
                Camera { center: rustgis_engine::geom::lonlat_to_merc(Coord::new(10.0, 48.0)), res: 200.0, bearing: 0.0, pitch: 55.0 };
        }
        let mut app = RustGisApp::new(session);
        app.set_render_state(Some(rs));
        app.map.gpu_enabled = true;
        let mut h =
            egui_kittest::Harness::builder().with_size(vec2(900.0, 600.0)).with_step_dt(1.0 / 60.0).with_max_steps(10_000).build_ui_state(
                |ui, app: &mut RustGisApp| {
                    let ctx = ui.ctx().clone();
                    app.logic(&ctx);
                    app.ui(ui);
                },
                app,
            );
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let settle = |h: &mut egui_kittest::Harness<'_, RustGisApp>, what: &str| {
            while h.state().map.key.is_none_or(|k| k.draft || k.rev != h.state().session.revision) || h.state().map.drawing() {
                assert!(std::time::Instant::now() < end, "{what}");
                std::thread::sleep(std::time::Duration::from_millis(2)); // test-wait: polling for frames drawn off the UI thread
                h.step();
            }
        };
        settle(&mut h, "the tilted GPU frame did not arrive");
        assert!(h.state().map.gpu_frame.is_some(), "the GPU drew the tilted scene");
        h.state_mut().run("map.zoomIn", json!({})).unwrap();
        h.step();
        assert!(h.state().map.drawing(), "the zoomed GPU scene is built off the UI thread");
        settle(&mut h, "the zoomed GPU frame did not arrive");
        assert!(h.state().map.gpu_frame.is_some());
        assert!(!h.state().map.tilt_drape.drawn(), "the drape is cleared once the GPU scene lands");
    }

    /// Turning a square flat map from 0 to 45 degrees keeps the retained texture filling the view
    /// rather than collapsing one dimension while the first turned drape is pending.
    #[test]
    fn tex_rect_keeps_full_rect_when_bearing_changes() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(600.0, 600.0));
        let base = Camera { center: Coord::new(0.0, 0.0), res: 100.0, bearing: 0.0, pitch: 0.0 };
        app.map.tex_camera = base;
        app.map.tex_size = (600.0, 600.0);
        let turned = Camera { bearing: 45.0, ..base };
        assert_eq!(tex_rect(&app, turned, rect, false), rect);
    }

    /// Over terrain the settled frame's mesh is finer than the moving drape's (#1523): the
    /// frame fades in over the drape, rather than replacing it at once, which made the relief's
    /// outline jump.
    #[test]
    fn a_tilted_map_over_terrain_fades_its_settled_frame_in_over_the_drape() {
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let mut app = RustGisApp::with_sample();
        {
            let m = app.session.map_mut();
            m.basemap = rustgis_engine::map::Basemap::Blank;
            let n = 64usize;
            let heights: Vec<f32> = (0..n * n)
                .map(|i| {
                    let (x, y) = ((i % n) as f32 / n as f32 - 0.5, (i / n) as f32 / n as f32 - 0.5);
                    3000.0 * (-(x * x + y * y) * 20.0).exp()
                })
                .collect();
            let gt = GeoTransform { origin_x: 9.0, origin_y: 49.0, pixel_width: 2.0 / n as f64, pixel_height: -2.0 / n as f64 };
            let dem = Raster::new("dem", n as u32, n as u32, vec![heights], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
            m.add_raster("dem", rustgis_engine::map::RasterLayer::from_path(dem, "dem.tif"));
            m.view.terrain = Some(rustgis_engine::map::view::Terrain {
                source: rustgis_engine::map::view::TerrainSource::Layer("dem".into()),
                exaggeration: 2.0,
                block: None,
                water: None,
            });
            m.camera =
                Camera { center: rustgis_engine::geom::lonlat_to_merc(Coord::new(10.0, 47.6)), res: 300.0, bearing: 0.0, pitch: 60.0 };
        }
        let mut h =
            egui_kittest::Harness::builder().with_size(vec2(900.0, 600.0)).with_step_dt(1.0 / 60.0).with_max_steps(10_000).build_ui_state(
                |ui, app: &mut RustGisApp| {
                    let ctx = ui.ctx().clone();
                    app.logic(&ctx);
                    app.ui(ui);
                },
                app,
            );
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let step = |h: &mut egui_kittest::Harness<'_, RustGisApp>, what: &str| {
            assert!(std::time::Instant::now() < end, "{what}");
            std::thread::sleep(std::time::Duration::from_millis(2)); // test-wait: legacy polling for the tilted frame fade
            h.step();
        };
        // The first frame, drawn while the drape stood in for it, fades in too.
        while h.state().map.key.is_none_or(|k| k.draft) || h.state().map.drawing() || h.state().map.tilt_fade.is_some() {
            step(&mut h, "the first frame did not arrive");
        }
        // The map moves a little each frame: its drape is painted.
        for _ in 0..10 {
            let now = h.ctx.input(|i| i.time);
            let st = h.state_mut();
            st.map.last_interaction = now;
            st.session.map_mut().camera.center.x += 200.0;
            step(&mut h, "the drape did not come");
        }
        while !h.state().map.drape_painted {
            let now = h.ctx.input(|i| i.time);
            h.state_mut().map.last_interaction = now;
            step(&mut h, "the drape was not painted");
        }
        // At rest the settled frame comes and fades in over the drape, which then goes.
        let mut fading = 0;
        while fading == 0 || h.state().map.tilt_fade.is_some() {
            if h.state().map.tilt_fade.is_some() {
                fading += 1;
                assert!(!h.state().map.drape_painted, "the drape counts as painted only while it moves");
            }
            step(&mut h, "the settled frame did not fade in and end");
        }
        // Over several frames: about SETTLE_FADE at 60 frames a second.
        assert!(fading >= 5, "{fading} frames");
        assert_eq!(super::settle_fade(-0.1), None);
        assert_eq!(super::settle_fade(super::SETTLE_FADE), None);
        assert_eq!(super::settle_fade(f64::NAN), None);
        assert!(super::settle_fade(0.0) == Some(0.0) && super::settle_fade(super::SETTLE_FADE / 2.0) == Some(0.5));
    }

    /// Dragging a side pane resizes the map view every frame. The map is not drawn again for
    /// each size, which made the drag stutter: the last frame stays until the size holds, then
    /// the map is drawn once at it.
    #[test]
    fn a_pane_drag_draws_the_map_once_it_stops() {
        let mut h =
            egui_kittest::Harness::builder().with_size(vec2(1200.0, 700.0)).with_step_dt(1.0 / 60.0).with_max_steps(10_000).build_ui_state(
                |ui, app: &mut RustGisApp| {
                    let ctx = ui.ctx().clone();
                    app.logic(&ctx);
                    app.ui(ui);
                },
                RustGisApp::with_sample(),
            );
        let settled = |h: &mut egui_kittest::Harness<'_, RustGisApp>, what: &str| {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while h.state().map.key.is_none_or(|k| k.draft || k.size != h.state().map.view_px) || h.state().map.drawing() {
                assert!(std::time::Instant::now() < end, "{what}");
                std::thread::sleep(std::time::Duration::from_millis(2)); // test-wait: legacy polling for the post-drag frame
                h.step();
            }
        };
        settled(&mut h, "the first frame did not arrive");
        let before = h.state().map.key.map(|k| k.size);
        // The window narrowing a little each frame, as the map does while a pane is dragged:
        // 5 frames at 1/60 s each, well inside `RESIZE_SETTLE`.
        for i in 1..=5 {
            h.set_size(vec2(1200.0 - 10.0 * i as f32, 700.0));
            h.step();
            assert_eq!(h.state().map.key.map(|k| k.size), before, "the map was drawn again mid-drag (frame {i})");
        }
        // Held still: drawn at the new size.
        settled(&mut h, "the map was not drawn once the drag stopped");
        assert_ne!(h.state().map.key.map(|k| k.size), before);
    }

    /// A frame drawn on the UI thread takes in the streamed layers' finished reads as it draws, and
    /// its key holds the layers as it drew them: the next frame doesn't draw the same picture again
    /// (a second full redraw after every read, 12 s on a 448k-parcel layer).
    #[test]
    fn a_frame_that_takes_in_a_read_isnt_drawn_again() {
        // Flat, drawn on the UI thread; tilted, drawn by a worker.
        for pitch in [0.0, 30.0] {
            drawn_once_for_a_read(pitch);
        }
    }

    fn drawn_once_for_a_read(pitch: f64) {
        // Removed however the test ends.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pts.geojson");
        let features: Vec<String> = (0..50)
            .map(|i| {
                format!(
                    r#"{{"type":"Feature","properties":{{"n":{i}}},"geometry":{{"type":"Point","coordinates":[{},{}]}}}}"#,
                    i - 25,
                    i % 10
                )
            })
            .collect();
        std::fs::write(&path, format!(r#"{{"type":"FeatureCollection","features":[{}]}}"#, features.join(","))).unwrap();
        let mut app = RustGisApp::with_sample();
        // Read off the UI thread, as on the desktop: a read lands between frames, and the next
        // frame drawn takes it in.
        app.reads_off_frame = true;
        // No tiles: a map with tiles composes its frames off the UI thread.
        app.run("map.basemap", serde_json::json!({"name": "blank"})).unwrap();
        app.session.map_mut().camera.set_pitch(pitch);
        let mut h =
            egui_kittest::Harness::builder().with_size(vec2(1200.0, 700.0)).with_step_dt(1.0 / 60.0).with_max_steps(10_000).build_ui_state(
                |ui, app: &mut RustGisApp| {
                    let ctx = ui.ctx().clone();
                    app.logic(&ctx);
                    app.ui(ui);
                },
                app,
            );
        // Added once the harness has drawn its first frames, so each frame of the layer's is seen.
        h.state_mut().run("layer.addData", serde_json::json!({"path": path, "name": "pts", "stream": true})).unwrap();
        let mut last: Option<Key> = None;
        // Whether the step drew the map.
        let mut step = |h: &mut egui_kittest::Harness<'_, RustGisApp>| {
            let before = h.state().map.last_render;
            h.step();
            let drew = h.state().map.last_render != before;
            if drew {
                let k = h.state().map.key.unwrap();
                // Drawn again with nothing changed but the layers' state the last frame took in.
                if let Some(p) = last.filter(|p| !p.draft) {
                    let same = Key { shown: p.shown, ..k };
                    assert_ne!(same, p, "pitch {pitch}: the map was drawn again for the read the frame before took in");
                }
                last = Some(k);
            }
            drew
        };
        // Until the layer's read has landed and been drawn, and frames went by after that in
        // which the same picture could be drawn again.
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let read = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            h.state().session.map().layer_by_name("pts").is_some_and(|l| l.dataset.features.len() == 50)
        };
        let (mut drawn_after_read, mut after) = (false, 0);
        while after < 20 {
            assert!(std::time::Instant::now() < end, "pitch {pitch}: the read was never drawn");
            std::thread::sleep(std::time::Duration::from_millis(2)); // test-wait: a read on its own thread
            // A frame that draws the layer takes its finished read in as it draws.
            drawn_after_read |= step(&mut h) && read(&h);
            if drawn_after_read {
                after += 1;
            }
        }
        // A worker's frame still on its way is drawn and checked too, however long it takes.
        while h.state().map.tilt_settle.busy() {
            assert!(std::time::Instant::now() < end, "pitch {pitch}: the worker's frame never came back");
            h.state_mut().map.tilt_settle.wait_for_result().expect("worker frame");
            step(&mut h);
        }
    }

    /// Frames drawn mid-motion stay at full resolution unless the map draws slowly, and even
    /// then are never drawn below half resolution (a blurry map while panning and zooming).
    #[test]
    fn motion_frames_stay_sharp_unless_slow() {
        assert_eq!(motion_resolution(0.0, 1.0), 1.0, "unmeasured cost");
        assert_eq!(motion_resolution(12.0, 1.0), 1.0, "a quick map");
        assert_eq!(motion_resolution(12.0, GAP_SPAN * GAP_SPAN), 1.0, "a quick map's gap frame");
        let slow = motion_resolution(64.0, 1.0);
        assert!((0.5..1.0).contains(&slow), "a slow map draws coarser: {slow}");
        assert_eq!(motion_resolution(10_000.0, 4.0), 0.5, "never below half");
        assert_eq!(motion_resolution(f64::NAN, 1.0), 1.0);
        assert_eq!(motion_resolution(f64::INFINITY, 1.0), 0.5);
        // On the UI thread a quick gap frame is drawn at once, a slower one spaced out by how
        // long it takes, and one that would freeze the window not until the map rests.
        assert!(inline_frame_due(0.0, 0.0) && inline_frame_due(20.0, 0.0) && inline_frame_due(f64::NAN, 0.0));
        assert!(!inline_frame_due(100.0, 0.1) && inline_frame_due(100.0, 0.31));
        assert!(!inline_frame_due(400.0, 60.0) && !inline_frame_due(f64::INFINITY, 60.0));
        // A gap frame over 1.5 times the view at full resolution costs 2.25 views.
        let gap = View { width: 1200.0, height: 900.0, pixels_per_point: 2.0, camera: Camera::world(), sky: true };
        assert!((full_cost(45.0, &gap, (800.0, 600.0), 2.0) - 20.0).abs() < 1e-9);
        let coarse = View { pixels_per_point: 1.0, ..gap };
        assert!((full_cost(45.0, &coarse, (800.0, 600.0), 2.0) - 80.0).abs() < 1e-9);
    }

    /// The GPU fast path moves the last frame's meshes only while they cover the view: zooming
    /// out or panning past the cull margin re-renders, or features culled from the last frame
    /// would vanish until the motion stopped.
    #[test]
    fn gpu_fast_path_needs_the_scene_to_cover_the_view() {
        let scene = RustGisApp::with_sample().session.map().camera;
        let (w, h) = (800.0, 600.0);
        assert!(scene_covers(scene, scene, w, h));
        assert!(scene_covers(scene, Camera { res: scene.res * 0.5, ..scene }, w, h), "zooming in");
        assert!(scene_covers(scene, Camera { res: scene.res * 1.9, ..scene }, w, h), "zooming out within the margin");
        assert!(!scene_covers(scene, Camera { res: scene.res * 2.5, ..scene }, w, h), "zooming out past it");
        let panned = |dx: f64| Camera { center: Coord::new(scene.center.x + dx * scene.res, scene.center.y), ..scene };
        assert!(scene_covers(scene, panned(350.0), w, h), "panning within the margin");
        assert!(!scene_covers(scene, panned(450.0), w, h), "panning past it");
    }

    #[test]
    fn fps_counts_the_last_second_and_idle_is_none() {
        let mut mv = MapView::default();
        assert_eq!(mv.fps(0.0), None, "no frames yet");
        for i in 0..10 {
            mv.record_frame(i as f64 * 0.05);
        }
        assert_eq!(mv.fps(0.46), Some(10), "all ten frames inside the window");
        // A second burst later: the first burst has aged out of the 1 s window.
        for i in 0..10 {
            mv.record_frame(1.2 + i as f64 * 0.05);
        }
        assert_eq!(mv.fps(1.7), Some(10), "only the new burst counts");
        assert_eq!(mv.fps(2.3), None, "idle (no frame in 500 ms)");
    }

    #[test]
    fn text_drop_warns_only_when_the_anchor_has_no_place() {
        let mut app = RustGisApp::with_sample();
        let rect = Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0));
        let at = rect.center();
        let origin = at + vec2(20.0, 0.0);
        app.session.map_mut().projection = Projection::Globe;
        app.session.map_mut().camera.res = 40000.0;
        let mark = app.session.notice_mark();
        let anchor = screen_to_lonlat(&app, rect, at).unwrap();
        assert!(text_drop_destination(&mut app, rect, Some(anchor), origin, None).is_none());
        assert!(app.session.notices_since(mark).is_empty());
        assert!(text_drop_destination(&mut app, rect, None, origin, Some(rect.min)).is_none());
        assert!(app.session.notices_since(mark).is_empty());
        // Grabbed right of centre, the pointer can leave the globe while the anchor is still on it.
        let edge = (1..400).map(|x| at + vec2(x as f32, 0.0)).find(|&p| screen_to_lonlat(&app, rect, p).is_none()).unwrap();
        let moved = text_drop_destination(&mut app, rect, Some(anchor), origin, Some(edge)).unwrap();
        assert!(lonlat_to_screen(&app, rect, moved).unwrap().distance(edge - vec2(20.0, 0.0)) < 0.01);
        assert!(app.session.notices_since(mark).is_empty());

        for projection in [Projection::Globe, Projection::WebMercator] {
            app.session.map_mut().projection = projection;
            if app.session.map().projection != Projection::Globe {
                app.session.map_mut().camera.set_pitch(85.0);
            }
            let anchor = screen_to_lonlat(&app, rect, at).unwrap();
            let mark = app.session.notice_mark();
            assert!(text_drop_destination(&mut app, rect, Some(anchor), origin, Some(rect.center_top())).is_none());
            let notices = app.session.notices_since(mark);
            assert_eq!(notices.len(), 1);
            let notice = notices.first().unwrap();
            assert!(notice.error);
            assert_eq!(notice.text, "No place there to move the graphic to; it stays where it was.");
        }
    }

    /// A text graphic's style is measured as it is drawn (#535): letter-spaced, it is hit across
    /// the width its spacing gives it, as the map view lays it out.
    #[test]
    fn a_styled_text_graphic_is_hit_as_drawn() {
        let mut app = RustGisApp::with_sample();
        let c = app.session.map().center_lonlat();
        let r = app.run("graphics.add", json!({"shape": "text", "points": [[c.x, c.y]], "text": "Wide", "fontSize": 20})).unwrap();
        let (layer, row) = (r["layer"].clone(), r["row"].clone());
        let hit = r["layer"].as_u64().zip(r["row"].as_u64()).map(|(l, r)| (l as u32, r as usize));
        let rect = Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0));
        // Past the plain text's right end, within the spaced text's.
        let probe = |app: &RustGisApp| {
            let mut found = None;
            let mut out = egui::Context::default().run_ui(Default::default(), |ui| {
                let at = lonlat_to_screen(app, rect, c).unwrap();
                found = text_graphic_at(app, ui.ctx(), rect, at + vec2(50.0, 0.0));
            });
            out.textures_delta.clear();
            found
        };
        assert_eq!(probe(&app), None, "plain, the text ends before");
        app.run("graphics.edit", json!({"layer": layer, "row": row, "letterSpacing": 20})).unwrap();
        assert_eq!(probe(&app), hit, "spaced, it reaches there");
    }

    /// A text graphic is found anywhere on its text, not only at its anchor (#420).
    #[test]
    fn text_graphics_are_hit_on_their_text() {
        let mut app = RustGisApp::with_sample();
        let c = app.session.map().center_lonlat();
        let r = app
            .run("graphics.add", json!({"shape": "text", "points": [[c.x, c.y]], "text": "A long piece of text", "fontSize": 20}))
            .unwrap();
        let hit = r["layer"].as_u64().zip(r["row"].as_u64()).map(|(l, r)| (l as u32, r as usize));
        let rect = Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0));
        let mut out = egui::Context::default().run_ui(Default::default(), |ui| {
            let at = lonlat_to_screen(&app, rect, c).unwrap();
            assert_eq!(text_graphic_at(&app, ui.ctx(), rect, at), hit);
            assert_eq!(text_graphic_at(&app, ui.ctx(), rect, at + vec2(60.0, 0.0)), hit, "on the text, off its anchor");
            assert_eq!(text_graphic_at(&app, ui.ctx(), rect, at + vec2(0.0, 40.0)), None);
        });
        out.textures_delta.clear();
        // Dynamic text is measured as drawn ("1:20,000,000"), wider than its token ("{scale}").
        let r =
            app.run("graphics.add", json!({"shape": "text", "points": [[c.x, c.y - 30.0]], "text": "{scale}", "fontSize": 20})).unwrap();
        let hit = r["layer"].as_u64().zip(r["row"].as_u64()).map(|(l, r)| (l as u32, r as usize));
        let mut out = egui::Context::default().run_ui(Default::default(), |ui| {
            let at = lonlat_to_screen(&app, rect, Coord::new(c.x, c.y - 30.0)).unwrap();
            assert_eq!(text_graphic_at(&app, ui.ctx(), rect, at + vec2(50.0, 0.0)), hit, "on the scale it shows");
        });
        out.textures_delta.clear();
        // Text that isn't drawn (its layer's group is hidden) can't be hit.
        let layer = r["layer"].clone();
        app.run("group.add", json!({"name": "Notes", "layers": [layer]})).unwrap();
        app.run("group.set", json!({"group": "Notes", "visible": false})).unwrap();
        let mut out = egui::Context::default().run_ui(Default::default(), |ui| {
            let at = lonlat_to_screen(&app, rect, Coord::new(c.x, c.y - 30.0)).unwrap();
            assert_eq!(text_graphic_at(&app, ui.ctx(), rect, at), None);
        });
        out.textures_delta.clear();
        // Nor text clipped away by the view's clipping distance (it sits ~3,300 km from the
        // centre), or on a fully transparent layer.
        app.run("group.set", json!({"group": "Notes", "visible": true})).unwrap();
        let probe = |app: &RustGisApp| {
            let mut found = None;
            let mut out = egui::Context::default().run_ui(Default::default(), |ui| {
                let at = lonlat_to_screen(app, rect, Coord::new(c.x, c.y - 30.0)).unwrap();
                found = text_graphic_at(app, ui.ctx(), rect, at + vec2(50.0, 0.0));
            });
            out.textures_delta.clear();
            found
        };
        assert_eq!(probe(&app), hit);
        app.run("map.clipping", json!({"distance": 1_000_000.0})).unwrap();
        assert_eq!(probe(&app), None, "beyond the clipping distance");
        app.run("map.clipping", json!({"mode": "none"})).unwrap();
        assert_eq!(probe(&app), hit);
        // Nor text on a layer that isn't selectable.
        app.run("layer.selectable", json!({"layer": layer, "on": false})).unwrap();
        assert_eq!(probe(&app), None, "not selectable");
        app.run("layer.selectable", json!({"layer": layer, "on": true})).unwrap();
        assert_eq!(probe(&app), hit);
        app.run("group.set", json!({"group": "Notes", "transparency": 100})).unwrap();
        assert_eq!(probe(&app), None, "on a fully transparent layer");
    }

    /// #2008: with the view clipped at a distance, a graphic with no extent (an empty geometry)
    /// is passed over, as it isn't drawn: the view's centre was clamped to its extent, from +∞
    /// to −∞, which panicked. The text under it is still found.
    #[test]
    fn a_graphic_without_an_extent_is_passed_over_at_a_clipping_distance() {
        let mut app = RustGisApp::with_sample();
        let c = app.session.map().center_lonlat();
        let r = app.run("graphics.add", json!({"shape": "text", "points": [[c.x, c.y]], "text": "Here", "fontSize": 20})).unwrap();
        let hit = r["layer"].as_u64().zip(r["row"].as_u64()).map(|(l, r)| (l as u32, r as usize));
        let id = hit.map(|(l, _)| l).expect("a graphics layer");
        // Rows are looked at last first: the empty one, above the text, comes first.
        let l = app.session.map_mut().layer_mut(id).expect("the graphics layer");
        l.dataset.push(Some(rustgis_engine::data::Geometry::MultiPoint(Vec::new())), Vec::new());
        l.touch_geometry();
        app.run("map.clipping", json!({"distance": 1_000_000.0})).unwrap();
        let rect = Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0));
        let mut found = None;
        let mut out = egui::Context::default().run_ui(Default::default(), |ui| {
            let at = lonlat_to_screen(&app, rect, c).unwrap();
            found = text_graphic_at(&app, ui.ctx(), rect, at);
        });
        out.textures_delta.clear();
        assert_eq!(found, hit);
    }

    /// Trace follows the edge under two clicks; finishing a Reshape or Cut Polygon sketch (what a
    /// double-click does) runs its command on the drawn line and clears the sketch.
    #[test]
    fn trace_and_finishing_reshape_and_cut_sketches_edit_the_selection() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.run("layer.template", json!({"template": "polygons", "name": "Parcels"})).unwrap();
        let square = json!({"type": "Polygon", "coordinates": [[[0, 0], [1, 0], [1, 1], [0, 1], [0, 0]]]});
        app.run("edit.addFeature", json!({"layer": "Parcels", "geometry": square})).unwrap();
        app.session.zoom_to(&rustgis_engine::geom::Extent::new(-1.0, -1.0, 2.0, 2.0));
        assert_eq!(
            traced(&mut app, Coord::new(0.5, 0.0), Coord::new(1.0, 0.5)),
            Some(vec![Coord::new(0.5, 0.0), Coord::new(1.0, 0.0), Coord::new(1.0, 0.5)])
        );
        // From just off the edge, the path starts on it (and replaces the last vertex).
        let off = traced(&mut app, Coord::new(0.5, -0.001), Coord::new(1.0, 0.5)).unwrap();
        assert!(off[0].y.abs() < 1e-9 && (off[0].x - 0.5).abs() < 1e-9, "{off:?}");
        let count = |app: &RustGisApp| app.session.map().layer_by_name("Parcels").unwrap().dataset.features.len();
        app.run("tool.set", json!({"tool": "reshape"})).unwrap();
        app.map.sketch = vec![Coord::new(0.2, 0.2), Coord::new(-0.5, 0.2), Coord::new(-0.5, 0.8), Coord::new(0.2, 0.8)];
        finish_sketch(&mut app);
        assert!(app.map.sketch.is_empty());
        let e = app.session.map().layer_by_name("Parcels").unwrap().dataset.features[0].geometry.as_ref().unwrap().extent();
        assert!((e.min_x + 0.5).abs() < 1e-9, "{e:?}");
        app.run("tool.set", json!({"tool": "cutPolygon"})).unwrap();
        app.map.sketch = vec![Coord::new(0.5, -1.0), Coord::new(0.5, 2.0)];
        finish_sketch(&mut app);
        assert!(app.map.sketch.is_empty());
        assert_eq!(count(&app), 2);
    }

    /// A unit-square parcel on the map, with Trace on and the Create Polygon tool.
    fn trace_harness() -> egui_kittest::Harness<'static, RustGisApp> {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.run("layer.template", json!({"template": "polygons", "name": "Parcels"})).unwrap();
        let square = json!({"type": "Polygon", "coordinates": [[[0, 0], [1, 0], [1, 1], [0, 1], [0, 0]]]});
        app.run("edit.addFeature", json!({"layer": "Parcels", "geometry": square})).unwrap();
        let mut h =
            egui_kittest::Harness::builder().with_size(vec2(1400.0, 860.0)).with_step_dt(0.016).with_max_steps(10_000).build_ui_state(
                |ui, app: &mut RustGisApp| {
                    let ctx = ui.ctx().clone();
                    app.logic(&ctx);
                    app.ui(ui);
                },
                app,
            );
        h.step();
        h.state_mut().run("map.zoomToExtent", json!({"extent": [-1, -1, 2, 2]})).unwrap();
        for _ in 0..5 {
            h.step();
        }
        h.state_mut().run("ui.traceEdges", json!({"on": true})).unwrap();
        h.state_mut().run("tool.set", json!({"tool": "createPolygon"})).unwrap();
        h
    }

    /// With Trace on, two clicks on a polygon's edges draw the edge between them: the corner
    /// between the clicks joins the sketch.
    #[test]
    fn clicks_with_trace_on_follow_the_edge_round_a_corner() {
        let mut h = trace_harness();
        selection_click(&mut h, [0.5, 0.0]);
        for _ in 0..30 {
            h.step();
        }
        selection_click(&mut h, [1.0, 0.5]);
        let sketch = h.state().map.sketch.clone();
        assert_eq!(sketch.len(), 3, "{sketch:?}");
        assert_eq!(sketch[1], Coord::new(1.0, 0.0), "the corner, exactly");
        assert!(sketch[0].y.abs() < 1e-9 && (sketch[2].x - 1.0).abs() < 1e-9, "both ends on the edge: {sketch:?}");
    }

    /// A first click just off the edge, then one on it with Trace on: the sketch starts on the edge.
    #[test]
    fn a_trace_from_a_click_just_off_the_edge_starts_on_it() {
        let mut h = trace_harness();
        selection_click(&mut h, [0.5, -0.005]);
        for _ in 0..30 {
            h.step();
        }
        selection_click(&mut h, [1.0, 0.5]);
        let sketch = h.state().map.sketch.clone();
        assert_eq!(sketch.len(), 3, "{sketch:?}");
        assert!(sketch[0].y.abs() < 1e-9, "the first vertex moved onto the edge: {sketch:?}");
    }

    /// A click with Trace on but no edge near is a plain vertex, with no notice. A Cut Polygon sketch
    /// reaches the 10,000-point limit through a trace, but not past it: a
    /// trace that would pass it adds the click alone, and a full sketch takes no more points.
    #[test]
    fn a_cut_sketch_stops_at_the_line_limit() {
        let limit = rustgis_engine::cmd::design::MAX_LINE;
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.run("layer.template", json!({"template": "polygons", "name": "Parcels"})).unwrap();
        let square = json!({"type": "Polygon", "coordinates": [[[0, 0], [1, 0], [1, 1], [0, 1], [0, 0]]]});
        app.run("edit.addFeature", json!({"layer": "Parcels", "geometry": square})).unwrap();
        app.session.zoom_to(&rustgis_engine::geom::Extent::new(-1.0, -1.0, 2.0, 2.0));
        app.map.trace_edges = true;
        // A click away from any edge is an ordinary vertex: no trace, and no notice.
        app.map.sketch = vec![Coord::new(5.0, 5.0)];
        let mark = app.session.notice_mark();
        add_vertex(&mut app, Tool::CutPolygon, Coord::new(6.0, 6.0));
        assert_eq!((app.map.sketch.len(), app.session.notices_since(mark).len()), (2, 0));
        let start = |n: usize| {
            let mut v = vec![Coord::new(0.5, -0.5); n - 1];
            v.push(Coord::new(0.5, 0.0));
            v
        };
        // The trace (start, corner, click) replaces the last vertex: exactly the limit.
        app.map.sketch = start(limit - 2);
        add_vertex(&mut app, Tool::CutPolygon, Coord::new(1.0, 0.5));
        assert_eq!(app.map.sketch.len(), limit);
        assert_eq!(app.map.sketch[limit - 2], Coord::new(1.0, 0.0), "traced");
        // One more would pass it: the click alone, and a notice.
        app.map.sketch = start(limit - 1);
        let mark = app.session.notice_mark();
        add_vertex(&mut app, Tool::CutPolygon, Coord::new(1.0, 0.5));
        assert_eq!(app.map.sketch.len(), limit);
        assert_eq!(app.session.notices_since(mark).len(), 1);
        // Full: nothing more is added, and the limit was already said for this sketch.
        add_vertex(&mut app, Tool::CutPolygon, Coord::new(0.2, 0.2));
        assert_eq!((app.map.sketch.len(), app.session.notices_since(mark).len()), (limit, 1));
        // A new sketch that fills up says so once, for Reshape too.
        app.map.cancel_sketch();
        app.map.sketch = start(limit);
        let mark = app.session.notice_mark();
        add_vertex(&mut app, Tool::Reshape, Coord::new(0.2, 0.2));
        add_vertex(&mut app, Tool::Reshape, Coord::new(0.3, 0.3));
        assert_eq!((app.map.sketch.len(), app.session.notices_since(mark).len()), (limit, 1));
        // Drawing a new feature doesn't have the limit.
        add_vertex(&mut app, Tool::CreateLine, Coord::new(0.2, 0.2));
        assert_eq!(app.map.sketch.len(), limit + 1);
    }

    /// An open Identify popup survives unrelated background source reads (`source::wake()`),
    /// refreshes attributes when its layer is edited without holding a strong `Arc` copy, and
    /// closes a windowed layer's stale entry when that layer is reloaded (#2643).
    #[test]
    fn popup_refreshes_attributes_and_ignores_unrelated_source_wake() {
        let mut app = RustGisApp::with_sample();
        let cities = app.session.map().layer_by_name("Cities").unwrap();
        let layer_id = cities.id;
        let fid = cities.dataset.features.row(0).unwrap().id();
        let name_idx = cities.dataset.field_index("name").unwrap();
        let orig_name = cities.dataset.value(0, name_idx).to_string();
        let info = json!({
            "layer": "Cities",
            "layerId": layer_id,
            "row": 0,
            "fid": fid,
            "attributes": {"name": orig_name},
            "results": [{
                "layer": "Cities",
                "layerId": layer_id,
                "row": 0,
                "fid": fid,
                "attributes": {"name": orig_name}
            }]
        });
        let mut popup = Popup::new(info, Coord::new(0.0, 0.0), app.session.project.active_map, app.session.opened);
        popup.capture_layers(app.session.map());
        app.map.popup = Some(popup);
        app.map.popup_rev = app.session.revision;
        // Unrelated background source reads must NOT close the popup.
        rustgis_engine::map::source::wake();
        follow_popup(&mut app);
        assert!(app.map.popup.is_some(), "unrelated source::wake() must not close popup");
        // Popup holds only a Weak allocation key, so editing replaces the allocation without
        // forcing an extra copy from a strong Popup Arc.
        let before_key = app.session.map().layer(layer_id).unwrap().dataset.features.allocation_key();
        app.run("edit.setValue", json!({"layer": layer_id, "row": 0, "field": "name", "value": "Renamed City"})).unwrap();
        assert!(!before_key.ptr_eq(&app.session.map().layer(layer_id).unwrap().dataset.features.allocation_key()));
        follow_popup(&mut app);
        let pp = app.map.popup.as_ref().expect("popup stays open with refreshed attributes");
        assert_eq!(pp.info["attributes"]["name"], json!("Renamed City"));
        assert_eq!(pp.info["results"][0]["attributes"]["name"], json!("Renamed City"));
        // A direct feature update without bumping `session.revision` (as a streamed window install
        // does) still refreshes the popup because `follow_popup` checks owner-layer stamps first.
        app.session.map_mut().layer_mut(layer_id).unwrap().dataset.features.set_value(
            0,
            name_idx,
            rustgis_engine::data::Value::Text("Streamed City".into()),
        );
        follow_popup(&mut app);
        let pp = app.map.popup.as_ref().expect("popup stays open after streamed update");
        assert_eq!(pp.info["attributes"]["name"], json!("Streamed City"));
        // Reloading a windowed (streamed) layer closes its stale popup entry.
        {
            let l = app.session.map_mut().layer_mut(layer_id).unwrap();
            l.dataset.windowed = true;
            l.touch_replacement();
        }
        app.session.revision += 1;
        follow_popup(&mut app);
        assert!(app.map.popup.is_none(), "reloading a windowed layer must close its stale popup");
        // Multi-result popup: dropping a removed or reloaded layer's result also drops its stamp
        // so subsequent frames do not re-scan remaining layers.
        let rivers = app.session.map().layer_by_name("Rivers").unwrap();
        let rivers_id = rivers.id;
        let river_fid = rivers.dataset.features.row(0).unwrap().id();
        let countries = app.session.map().layer_by_name("Countries").unwrap();
        let countries_id = countries.id;
        let country_fid = countries.dataset.features.row(0).unwrap().id();
        let multi = json!({
            "layer": "Rivers",
            "layerId": rivers_id,
            "row": 0,
            "fid": river_fid,
            "attributes": {},
            "results": [
                {"layer": "Rivers", "layerId": rivers_id, "row": 0, "fid": river_fid, "attributes": {}},
                {"layer": "Countries", "layerId": countries_id, "row": 0, "fid": country_fid, "attributes": {}}
            ]
        });
        let mut popup = Popup::new(multi, Coord::new(0.0, 0.0), app.session.project.active_map, app.session.opened);
        popup.capture_layers(app.session.map());
        app.map.popup = Some(popup);
        app.map.popup_rev = app.session.revision;
        {
            let l = app.session.map_mut().layer_mut(countries_id).unwrap();
            l.dataset.windowed = true;
            l.touch_replacement();
        }
        follow_popup(&mut app);
        let pp = app.map.popup.as_ref().expect("popup stays open for surviving Rivers result");
        let stamps = pp.layer_stamps.as_ref().unwrap();
        assert_eq!(stamps.len(), 1, "dropped Countries result must not keep a stale stamp");
        assert_eq!(stamps[0].id, rivers_id);
    }
}
