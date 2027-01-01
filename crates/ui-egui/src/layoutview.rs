//! The layout view: the page with its elements, shown instead of the map when a layout is open.
//! Click an element to select it, drag it to move, drag its handles to resize, Shift-drag a map
//! frame to pan its map; the wheel zooms the page. The properties panel edits the selection.
//! Rulers run along the top and left: drag out of one to add a guide, drag a guide back onto one
//! to remove it. Dragged elements snap to guides, the page and each other (Alt places freely).

use crate::RustGisApp;
use crate::theme::{Tokens, regular, semibold};
use egui::{Align2, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, Ui, pos2, vec2};
use rustgis_engine::map::layout::{ElementKind, FrameShape, Layout, PT_PER_MM, frame_camera, line_length};
use rustgis_engine::render::layout::{frame_map_preview_with, without_graticule, without_shape_selection};
use serde_json::json;

mod actions;
#[cfg(test)]
mod anchor_tests;
mod anchored;
#[cfg(test)]
mod drawn_tests;
mod format;
#[cfg(test)]
mod frame_shape_tests;
mod handles;
mod interact;
mod polygon_flow;
#[cfg(test)]
mod refused_tests;
#[cfg(test)]
mod rotation_tests;
mod section;
mod snap;
#[cfg(test)]
mod table_tests;
#[cfg(test)]
mod tests;
mod window;
#[cfg(test)]
mod window_tests;
mod worker;

pub(crate) use actions::locked_delete;
use actions::*;
use anchored::*;
pub(crate) use anchored::{nudged, say_no_place};
pub use format::format;
#[cfg(test)]
use format::*;
use handles::*;
use interact::*;
use section::*;
use snap::*;
pub(crate) use window::{Window, detached, on_layout, show_window};
pub(crate) use worker::{checks_with, release};

/// Width of the rulers along the view's top and left edges (points).
const RULER: f32 = 18.0;
/// How near (points) a dragged edge snaps to a line.
const SNAP_PT: f32 = 6.0;
/// How near (points) the pointer picks up a guide.
const GUIDE_PICK: f32 = 4.0;
const GUIDE_COLOR: Color32 = Color32::from_rgb(0x00, 0x9E, 0xD8);
const SNAP_COLOR: Color32 = Color32::from_rgb(0xE0, 0x3E, 0x8C);

/// An element's box: x, y, width, height (mm).
type Box4 = (f64, f64, f64, f64);

/// Seconds at least between two drawings of the page while what its map frames show lands: each
/// tile or read landing would draw the whole page again. Anything landing counts, the page's or
/// another map's: telling them apart would mean working out what each frame asks for, and the
/// wait ends once the page is whole.
const FRAMES_REDRAW_S: f64 = 0.25;

/// Says, once each, why frames drawn for a page or a preview drew layers without their cast
/// shadows (see [`rustgis_engine::render::shadows_said`]), as the map view says them.
pub(crate) fn say_frame_shadows(app: &mut RustGisApp, said: &rustgis_engine::render::ShadowsSaid) {
    // Keyed by kind, as the map view keys its own (`say_approximations`): an approximation's text
    // carries a count that changes as the page is drawn again, and the map view and a page say
    // each kind once between them.
    for (i, e) in said.notices.iter().enumerate() {
        let key = said.keys.get(i).cloned().unwrap_or_else(|| e.text.clone());
        if app.map.tile_errors.insert(key) {
            app.session.say_warning(e.clone());
        }
    }
}

/// Forgets that the page's frames were said to be drawn as their rectangles once they have their
/// shapes again, so it is said the next time: a frame shaped by the selected features loses its
/// shape whenever nothing is selected (#5083).
fn forget_shaped_frames(app: &mut RustGisApp, said: &rustgis_engine::render::ShadowsSaid) {
    let unmet: Vec<String> = said.keys.iter().filter(|k| rustgis_engine::render::is_frame_shape_unmet(k)).cloned().collect();
    for key in std::mem::take(&mut app.layout.unshaped_frames).iter().filter(|k| !unmet.contains(k)) {
        app.map.tile_errors.remove(key);
    }
    app.layout.unshaped_frames = unmet;
}

/// Says `notices`, what is said of the pictures a page draws as a grey box (see
/// [`rustgis_engine::render::layout::pictures_not_drawn`]), each kind once, again only when what
/// is said of them changes, and forgets it once none is left.
pub(crate) fn say_pictures(app: &mut RustGisApp, notices: Vec<rustgis_engine::data::loss::Note>) {
    let note = Some(notices.iter().map(|n| n.text.as_str()).collect::<Vec<_>>().join("\n")).filter(|n| !n.is_empty());
    if note != app.layout.picture_warning {
        for notice in notices {
            app.session.say_warning(notice);
        }
        app.layout.picture_warning = note;
    }
}

/// The key a preview drawn for `base` is kept under: with the tile cache's generation read before
/// it was drawn (`drawn_at`) when its frames drew without cast shadows still being worked out (on
/// the interface's thread, which doesn't wait for them), so it is drawn again as they land, even
/// while it was drawn (see [`preview_current`]).
pub(crate) fn preview_key(base: &str, said: &rustgis_engine::render::ShadowsSaid, drawn_at: u64) -> String {
    if said.to_come() { format!("{base}#shadows@{drawn_at}") } else { base.to_string() }
}

/// Whether a preview kept under `kept` (see [`preview_key`]) is still the one `base` asks for:
/// a preview waiting for cast shadows is drawn again once anything lands.
pub(crate) fn preview_current(kept: &str, base: &str) -> bool {
    kept == base || kept == format!("{base}#shadows@{}", rustgis_engine::render::rustgis_tiles::cache::generation())
}

/// Whether a preview kept under `kept` waits for cast shadows: the frame is asked again shortly.
pub(crate) fn preview_waits(kept: &str) -> bool {
    kept.contains("#shadows@")
}

/// A busy indicator centred at `at`, named `name`: an arc turned an eighth on each repaint the
/// wait asks for. Not [`egui::Spinner`], which repaints the window every frame for as long as a
/// slow server takes.
pub(crate) fn busy_mark(ui: &mut Ui, at: Pos2, name: &str) {
    let rect = Rect::from_center_size(at, vec2(18.0, 18.0));
    let response = ui.allocate_rect(rect, Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::accesskit::Role::ProgressIndicator, true, name));
    let turn = (ui.input(|i| i.time) / FRAMES_REDRAW_S).floor() as f32 * std::f32::consts::FRAC_PI_4;
    let points = (0..=24).map(|i| at + 7.0 * egui::Vec2::angled(turn + i as f32 * (4.2 / 24.0))).collect();
    ui.painter().add(egui::Shape::line(points, Stroke::new(3.0, ui.visuals().strong_text_color())));
}

/// What has landed so far: the tile cache's generation (tiles, styles, legend pictures, a raster's
/// parts read in place) and the background reads' (a streamed layer's features, a source or
/// raster opened by its address). Each goes up as something lands.
fn landings() -> (u64, u64) {
    (rustgis_engine::render::rustgis_tiles::cache::generation(), rustgis_engine::map::source::generation())
}

/// What a page is drawn for: the project's revision, the layout, the page's size on screen, its
/// resolution and its size in millimetres. The texture is of the last key drawn, or of an earlier
/// one when the last couldn't be.
type PageKey = (u64, usize, [usize; 2], i64, i64, i64);

/// A page drawn while something it shows was still on its way: a map frame's tiles or streamed
/// reads, cast shadows, or a legend's pictures.
#[derive(Clone, Copy)]
struct PageWait {
    /// [`landings`] when it was drawn: anything landing since changes it.
    landed: (u64, u64),
    /// Whether a frame's tiles or reads were among what was missing: the page is drawn again as
    /// they land, once its `pause` is over. Legend pictures alone draw it again only once they
    /// all have, not on every fetch (the map's own tiles land too).
    frames: bool,
    /// egui's time at the start of the first frame after the one that drew it, so the drawing is
    /// over by then, whatever its frame did before it; `None` until that frame.
    drawn: Option<f64>,
    /// Seconds from `drawn` before what lands for a frame draws it again ([`redraw_pause`]).
    pause: f64,
}

/// How long after a drawing that took `cost` is over the next one for what lands may start: at
/// least [`FRAMES_REDRAW_S`], and four times `cost` (#3253). `cost` is the time from the drawing's
/// start to its landing: the drawing itself where it is on the interface's thread, which it held
/// that long, and on the page's thread that plus the wait for the frame that takes the result.
fn redraw_pause(cost: std::time::Duration) -> f64 {
    FRAMES_REDRAW_S.max(4.0 * cost.as_secs_f64())
}

/// Whether a page drawn while `w` was missing is due to be drawn again: something has landed since
/// (it is now at `landed`), and either a frame was drawn short and the last drawing is at least
/// its pause old at `now`, or only legend pictures were missing and none is still on its
/// way (`legends_pending`, asked only then).
fn redraw_due(w: PageWait, landed: (u64, u64), now: f64, legends_pending: impl FnOnce() -> bool) -> bool {
    w.landed != landed && if w.frames { w.drawn.is_some_and(|drawn| now - drawn >= w.pause) } else { !legends_pending() }
}

#[derive(Default)]
pub struct LayoutView {
    flow: Option<polygon_flow::Draft>,
    /// Whether the open layout is in a window of its own, and where that window is.
    pub(crate) window: crate::detach::Detached,
    /// The layout its window showed last frame: another one opened brings the window forward.
    window_showing: Option<usize>,
    texture: Option<egui::TextureHandle>,
    /// The layout ([`Layout::instance_id`]) `texture` and `key` are of.
    pictured: u64,
    key: Option<PageKey>,
    /// What the page was drawn without: drawn again once it lands.
    page_wait: Option<PageWait>,
    /// The last clipping warning shown, cleared when the text fits or another layout opens.
    text_warning: Option<String>,
    /// The last notice of the section lines the page's frames don't draw.
    section_warning: Option<rustgis_engine::data::loss::Note>,
    /// The section lines the frames of the layout in the Format pane don't draw whole, and what they
    /// were found for: the layout, the project's revision, its layers' reads and the fonts. Finding them
    /// goes through the polygons that shape a frame, so it runs once per change, not on every redraw.
    section_gaps: Option<((u64, u64, (u64, u32)), std::rc::Rc<Vec<rustgis_engine::render::layout::SectionGap>>)>,
    /// The last notice of the pictures the page draws as a grey box.
    picture_warning: Option<String>,
    /// The kinds of the notices of frames the page last drew as their rectangles
    /// ([`forget_shaped_frames`]).
    unshaped_frames: Vec<String>,
    /// Why the page couldn't be drawn, as last said; none once it is drawn.
    page_error: Option<String>,
    /// The layout (by its index) and the project revision its pictures were last checked at
    /// ([`say_pictures`]): the check can decode pictures, so it runs once per layout and
    /// revision, not on every redraw of the page for a zoom or a resize.
    pictures_checked: Option<(usize, u64)>,
    /// The last notices of the profiles the page doesn't draw, or draws from fewer samples than
    /// cells or with gaps (#2863).
    profile_warning: Vec<rustgis_engine::data::loss::Note>,
    /// The texts of the layout drawn (by its index) cut off on its page, with their lines left
    /// out of their box, as the Format pane tells them (#2346).
    text_losses: Option<(usize, Vec<rustgis_engine::render::layout::TextLoss>)>,
    /// Page zoom (0 or 1 = fit) and pan, in screen points, of the layout `viewed` names.
    zoom: f32,
    pan: egui::Vec2,
    /// The layout `zoom` and `pan` are for, by name (unique, unlike an index, which shifts when
    /// layouts are removed).
    viewed: Option<String>,
    /// The zoom and pan of the project's other layouts opened so far, by name.
    views: std::collections::HashMap<String, (f32, egui::Vec2)>,
    pub selected: Option<u32>,
    /// The selection the Format pane last opened for, by layout and element (ids are per layout):
    /// a new one opens it again, so closing the pane keeps the selection without the pane coming
    /// back by itself.
    formatted: Option<(u64, u32)>,
    /// The element whose fields the Format pane drew this frame, by layout and element: text
    /// typed into any other is saved at the end of the frame (`save_drafts`).
    drawn: Option<(usize, u32)>,
    /// The project (`Session::opened`) the selection, the text being typed and the page views are for.
    project: Option<u64>,
    drag: Option<Drag>,
    /// The page rectangle and points per millimetre the drag last saw.
    drag_page: Option<(Rect, f32)>,
    /// A frame being drawn: "polygon" (clicked) or "lasso" (dragged), and its points (mm).
    pub tool: Option<&'static str>,
    sketch: Vec<(f64, f64)>,
    /// Text being typed into the element properties, by (layout, element, field): kept here so
    /// keystrokes survive the frame, and saved when the field loses focus or stops being shown.
    typing: std::collections::HashMap<format::DraftKey, String>,
    /// The layouts (their [`Layout::instance_id`]), in their order, when `typing` last followed
    /// them ([`follow_project`]).
    typing_order: Vec<u64>,
    /// Text a field sent to its element, by the same key: shown while the element still has the
    /// value it was typed over, so a refused text stays to be corrected (#3348).
    sent: std::collections::HashMap<format::DraftKey, format::Sent>,
    /// The layout shown, shared between frames until the project changes (layouts can hold
    /// megabytes of pictures, too much to copy every frame), keyed by layout and revision.
    shown: Option<(usize, u64, std::sync::Arc<Layout>)>,
    /// The same layout with its anchored elements where the page draws them (#3925), by the same key.
    placed: Option<(usize, u64, std::sync::Arc<Layout>)>,
    /// The map series page count and the current page's name, by the same key.
    series: Option<(usize, u64, usize, String)>,
    /// Dragged elements don't snap (they do by default; Alt places freely for one drag).
    pub no_snap: bool,
    /// The rulers are hidden.
    pub no_rulers: bool,
    /// Map frames are navigated rather than moved: dragging one pans its map, the wheel zooms it.
    pub navigate: bool,
    /// A wheel zoom of a map frame shown but not yet applied (one undo step per gesture, not per
    /// wheel step): its layout's name (unique, unlike an index, which shifts when layouts are
    /// removed), the frame, the factor on its scale, the page point (mm) kept under the pointer,
    /// and when the wheel last turned (seconds).
    frame_zoom: Option<(String, u32, f64, (f64, f64), f64)>,
    /// Where the primary button last went down: egui forgets it on release, and a click is
    /// judged by where it started.
    pressed: Option<Pos2>,
    /// The map of a frame being panned, with [`PAN_OVERSCAN`] of map past each side: drawn once
    /// as the pan starts and slid under the pointer, so the map comes into view as it moves; None
    /// when it couldn't be drawn (it isn't tried again for that pan).
    pan_preview: Option<(u32, Option<egui::TextureHandle>)>,
    /// The arrow-key nudges so far: how many runs of them there have been, and the last one's
    /// layout, element and time (seconds), for [`LayoutView::nudge_key`].
    nudges: u64,
    nudged: Option<(u64, u32, f64)>,
    worker: worker::Worker,
}

/// How far (mm) an arrow key nudges the selected layout element, and with Shift.
pub const NUDGE_MM: f64 = 1.0;
pub const NUDGE_FAST_MM: f64 = 10.0;

impl LayoutView {
    /// The undo key for an arrow key nudging element `id` of layout `layout_id` (or a label of layer `id`
    /// of a map) at `now` (seconds): the last nudge's while the same one keeps being nudged, at most a
    /// second apart, so a held key (or quick taps) is one step to undo.
    pub fn nudge_key(&mut self, layout_id: u64, id: u32, now: f64) -> String {
        let same = self.nudged.is_some_and(|(l, i, t)| l == layout_id && i == id && (0.0..=1.0).contains(&(now - t)));
        if !same {
            self.nudges = self.nudges.wrapping_add(1);
        }
        self.nudged = Some((layout_id, id, now));
        format!("layout nudge {}", self.nudges)
    }
}

/// Forgets the selection, the text typed into its fields or kept after a refusal, and the
/// layouts' page views once another project has replaced the one they were for: its elements and
/// layouts may have the same ids and names. Run after every command, after what agents and scripts
/// sent, and before drafts are saved.
pub(crate) fn follow_project(app: &mut RustGisApp) {
    let opened = app.session.opened;
    if app.layout.project.is_some_and(|p| p != opened) {
        app.layout.selected = None;
        app.layout.formatted = None;
        app.layout.flow = None;
        app.layout.drawn = None;
        app.layout.typing.clear();
        app.layout.sent.clear();
        app.layout.viewed = None;
        app.layout.text_warning = None;
        app.layout.section_warning = None;
        app.layout.picture_warning = None;
        app.layout.pictures_checked = None;
        app.layout.profile_warning.clear();
        app.layout.text_losses = None;
        app.layout.views.clear();
        // The pictures decoded for the project that is gone aren't kept for this one.
        rustgis_engine::render::forget_decoded_pictures();
        app.layout.worker.forget();
        app.layout.worker.said_failures.clear();
    }
    app.layout.project = Some(opened);
    // A page view stays with its layout: one removed or renamed leaves none for a new layout
    // given that name, and comes back fitted to the page if that's undone.
    let layouts = &app.session.project.layouts;
    let named = |name: &str| layouts.iter().any(|l| l.name == name);
    app.layout.views.retain(|name, _| named(name));
    if app.layout.viewed.as_deref().is_some_and(|name| !named(name)) {
        app.layout.viewed = None;
    }
    // Text being typed is kept by its layout's place: when the layouts change places (a move, a
    // removal, a copy, an undo, from the app, an agent or a script), it follows its layout, renamed
    // or not (#2802). With its layout gone it goes too, even for a new layout given its name.
    if !app.layout.typing_order.iter().copied().eq(layouts.iter().map(Layout::instance_id)) {
        let was = std::mem::replace(&mut app.layout.typing_order, layouts.iter().map(Layout::instance_id).collect());
        let now = &app.layout.typing_order;
        let place = |l: usize| now.iter().position(|m| Some(m) == was.get(l));
        let follow = |(l, id, field): format::DraftKey| Some((place(l)?, id, field));
        app.layout.drawn = app.layout.drawn.and_then(|(l, id)| Some((place(l)?, id)));
        let typing = std::mem::take(&mut app.layout.typing);
        app.layout.typing = typing.into_iter().filter_map(|(key, text)| Some((follow(key)?, text))).collect();
        // What a field sent goes with it, so a refused text isn't sent as new.
        let sent = std::mem::take(&mut app.layout.sent);
        app.layout.sent = sent.into_iter().filter_map(|(key, text)| Some((follow(key)?, text))).collect();
    }
    // Text typed for a grid or a section line goes with it (#4353), not to the one in its place,
    // and not to it again if an undo brings it back.
    let still_there = |(l, id, field): &format::DraftKey| {
        let kind = || layouts.get(*l).and_then(|x| x.element(*id)).map(|e| &e.kind);
        match field {
            format::Field::Grid(g) => kind().is_some_and(|k| format::grid_at(k, *g).is_some()),
            format::Field::Section(s, name) => kind().is_some_and(|k| format::section_of(k, *s, name).is_some()),
            _ => true,
        }
    };
    app.layout.typing.retain(|key, _| still_there(key));
    app.layout.sent.retain(|key, _| still_there(key));
}

/// How much map a pan's preview draws past each side of the frame, in frame widths and heights.
const PAN_OVERSCAN: f64 = 1.0;
/// Most pixels a pan's preview is drawn with: a larger one takes the page's thread longer to draw.
const PAN_PREVIEW_PIXELS: f64 = 6_000_000.0;
/// Longest side, in pixels, a pan's preview is drawn with, within what the GPU takes.
const PAN_PREVIEW_SIDE: f64 = 8192.0;

/// The size a pan's preview of map frame `id` is drawn at: its width and height in points, with
/// [`PAN_OVERSCAN`] past each side, and its pixels per point, at the screen's resolution (or less,
/// within [`PAN_PREVIEW_PIXELS`] and [`PAN_PREVIEW_SIDE`]). None for a frame that has no preview.
fn pan_size(ctx: &egui::Context, layout: &Layout, id: u32, s: f32) -> Option<(f64, f64, f64)> {
    let e = layout.element(id)?;
    // A tilted view's perspective follows the drawing's height, so a taller drawing wouldn't match
    // the frame: a pitched frame slides the page as before.
    let ElementKind::MapFrame { pitch: 0.0, .. } = &e.kind else { return None };
    let k = 1.0 + 2.0 * PAN_OVERSCAN;
    let (w, h) = (e.w * PT_PER_MM * k, e.h * PT_PER_MM * k);
    let screen = f64::from(s) / PT_PER_MM * f64::from(ctx.pixels_per_point());
    // Within the pixel budget, and within the longest side the GPU takes for a texture (a long,
    // thin frame could pass the first and not the second).
    let side = (ctx.input(|i| i.max_texture_side) as f64).min(PAN_PREVIEW_SIDE);
    let ppp = screen.min((PAN_PREVIEW_PIXELS / (w * h).max(1.0)).sqrt()).min(side / w.max(h).max(1.0)).max(0.01);
    Some((w, h, ppp))
}

/// Whether the map of frame `id` is in the project: a frame of a missing map has no preview, and
/// none is worth a copy of the maps.
fn pan_map_exists(app: &RustGisApp, layout: &Layout, id: u32) -> bool {
    matches!(layout.element(id).map(|e| &e.kind), Some(ElementKind::MapFrame { map, .. }) if app.session.project.maps.iter().any(|m| m.name.eq_ignore_ascii_case(map)))
}

/// A map frame's map for a pan's preview, at `size` ([`pan_size`]). It doesn't wait for tiles still
/// on their way, as it's drawn while the pointer moves. Drawn on `maps`: the thread's copy, or
/// the session's where there is no thread ([`worker::start_pan`]).
fn pan_pixmap(
    layout: &Layout,
    maps: &mut [rustgis_engine::map::Map],
    id: u32,
    (w, h, ppp): (f64, f64, f64),
) -> Option<rustgis_engine::render::Pixmap> {
    let kind = &layout.element(id)?.kind;
    let ElementKind::MapFrame { map, center, scale, bearing, pitch, shape, .. } = kind else { return None };
    let env = rustgis_engine::render::layout::series_env(layout, maps).ok()?;
    let m = maps.iter_mut().find(|m| m.is_called(map))?;
    let cam = frame_camera(m, *center, *scale, *bearing, *pitch);
    without_graticule(m, kind.hides_graticule(), |m| without_shape_selection(m, shape, |m| frame_map_preview_with(m, cam, w, h, ppp, &env)))
}

fn pan_texture(ctx: &egui::Context, pm: &rustgis_engine::render::Pixmap) -> egui::TextureHandle {
    let img = egui::ColorImage::from_rgba_premultiplied([pm.width() as usize, pm.height() as usize], pm.data());
    ctx.load_texture("layout_pan_preview", img, egui::TextureOptions::LINEAR)
}

/// Seconds after the wheel stops before a map frame's zoom is applied.
const FRAME_ZOOM_SETTLE: f64 = 0.35;

impl LayoutView {
    /// Low memory: lets go what the page's thread keeps of the maps ([`RustGisApp::release_memory`]).
    pub fn release_memory(&mut self) {
        self.worker.release_memory();
    }

    /// Draws the page again on the next frame, though the project hasn't changed (the installed
    /// fonts a text names have just been indexed).
    pub fn redraw(&mut self) {
        self.key = None;
        self.worker.draw_again();
    }

    /// Makes `zoom` and `pan` those of the layout named `name`: each layout keeps its own view of
    /// the page, and one not opened yet fits the page.
    fn view_layout(&mut self, name: &str) {
        if self.viewed.as_deref() == Some(name) {
            return;
        }
        self.text_warning = None;
        self.section_warning = None;
        self.picture_warning = None;
        self.pictures_checked = None;
        self.profile_warning.clear();
        self.text_losses = None;
        if let Some(old) = self.viewed.replace(name.to_string()) {
            self.views.insert(old, (self.zoom, self.pan));
        }
        (self.zoom, self.pan) = self.views.remove(name).unwrap_or_default();
    }

    pub(crate) fn page_drawing(&self) -> bool {
        self.worker.drawing()
    }

    pub(crate) fn drawing_text(&self) -> bool {
        self.flow.is_some()
    }

    pub(crate) fn draw_text(&mut self, page: u64) {
        self.cancel_tool();
        self.selected = None;
        self.flow = Some(polygon_flow::Draft::new(page));
    }

    /// Stops drawing a polygon or lasso frame, or navigating map frames (Esc).
    pub fn cancel_tool(&mut self) {
        if self.flow.take().is_some() {
            self.redraw();
        }
        self.navigate = false;
        self.tool = None;
        self.sketch.clear();
        if self.drag == Some(Drag::Lasso) {
            self.drag = None;
        }
    }
}

/// Page geometry on screen: the page rectangle and points per millimetre.
fn page_rect(lv: &LayoutView, area: Rect, l: &Layout) -> (Rect, f32) {
    let fit = ((area.width() - 48.0) / l.width as f32).min((area.height() - 48.0) / l.height as f32).max(0.05);
    let s = fit * if lv.zoom > 0.0 { lv.zoom } else { 1.0 };
    let size = vec2(l.width as f32 * s, l.height as f32 * s);
    (Rect::from_center_size(area.center() + lv.pan, size), s)
}

fn to_mm(page: Rect, s: f32, p: Pos2) -> (f64, f64) {
    (((p.x - page.min.x) / s) as f64, ((p.y - page.min.y) / s) as f64)
}

fn to_screen(page: Rect, s: f32, (x, y): (f64, f64)) -> Pos2 {
    pos2(page.min.x + x as f32 * s, page.min.y + y as f32 * s)
}

/// The layout to show, copied from the project only when it has changed since the last copy.
fn shown_layout(app: &mut RustGisApp, li: usize) -> Option<std::sync::Arc<Layout>> {
    let rev = app.session.revision;
    match &app.layout.shown {
        Some((i, r, l)) if *i == li && *r == rev => Some(l.clone()),
        _ => {
            let l = std::sync::Arc::new(app.session.project.layouts.get(li).cloned()?);
            app.layout.shown = Some((li, rev, l.clone()));
            Some(l)
        }
    }
}

/// Says the texts cut off on the page of the project's layout `li`, and keeps them for the
/// Format pane.
fn say_texts(
    app: &mut RustGisApp,
    ctx: &egui::Context,
    li: usize,
    losses: Vec<rustgis_engine::render::layout::TextLoss>,
    note: Option<String>,
) {
    if note != app.layout.text_warning {
        if let Some(note) = &note {
            app.session.warn(note.clone());
        }
        app.layout.text_warning = note;
    }
    // The Format pane is drawn before the page: a count that changed shows on the next frame,
    // without waiting for an input event.
    let losses = Some((li, losses));
    if app.layout.text_losses != losses {
        app.layout.text_losses = losses;
        ctx.request_repaint();
    }
}

/// Handles the page of the layout named `name` not being drawn for `key`: the picture drawn
/// before stays, Messages says why once, and the page is drawn again only once it changes or
/// something lands, which may be what it was missing. One refused only because a tile archive was
/// reloaded under it says nothing and is drawn again once its pause is over. `landed` is
/// [`landings`] when its drawing started, which took `cost`.
fn page_failed(
    app: &mut RustGisApp,
    ctx: &egui::Context,
    layout: (u64, &str),
    key: PageKey,
    landed: (u64, u64),
    cost: std::time::Duration,
    failed: rustgis_engine::cmd::layout::ViewFailed,
) {
    say_texts(app, ctx, key.1, failed.text_losses, failed.text_note);
    app.layout.key = Some(key);
    let wait = PageWait { landed, frames: true, drawn: None, pause: redraw_pause(cost) };
    if failed.error == rustgis_engine::render::ARCHIVE_CHANGED {
        // A reload may land nothing the view watches. `redraw_due` takes any landings other than
        // the page's as news, and neither generation in [`landings`], counted up from 0, reaches
        // `u64::MAX`: so the page is drawn again once its pause is over.
        app.layout.page_wait = Some(PageWait { landed: (u64::MAX, u64::MAX), ..wait });
        return;
    }
    app.layout.page_wait = Some(wait);
    worker::say_not_drawn(app, layout, &failed.error);
    app.layout.page_error = Some(failed.error);
}

/// `error` without the reference of the incident it names: a bug that happens again is the same
/// failure, said once, though each time is another incident. It goes by the reference of an
/// incident kept, not the words around it, which are translated, so other text that looks like a
/// reference (a number, a colour) stays; an incident no longer kept is said again.
fn without_incident(error: &str) -> String {
    match rustgis_engine::data::incident::named(error) {
        Some(incident) => error.replace(&format!("{})", incident.id), ")"),
        None => error.to_string(),
    }
}

fn set_texture(app: &mut RustGisApp, ctx: &egui::Context, pm: &rustgis_engine::render::Pixmap) {
    let img = egui::ColorImage::from_rgba_premultiplied([pm.width() as usize, pm.height() as usize], pm.data());
    match &mut app.layout.texture {
        Some(tex) => tex.set(img, egui::TextureOptions::LINEAR),
        None => app.layout.texture = Some(ctx.load_texture("layout", img, egui::TextureOptions::LINEAR)),
    }
}

/// Shows `drawn`, the page of the project's layout `li` drawn for `key`, and says what
/// is said of it. `landed` is [`landings`] when its drawing started, at `started`.
fn show_page(
    app: &mut RustGisApp,
    ctx: &egui::Context,
    li: usize,
    key: PageKey,
    landed: (u64, u64),
    started: web_time::Instant,
    drawn: rustgis_engine::cmd::layout::ViewPage,
) {
    set_texture(app, ctx, &drawn.pixmap);
    app.layout.key = Some(key);
    app.layout.page_error = None;
    if let Some(layout) = app.session.project.layouts.get(li) {
        app.layout.worker.said_failures.remove(&layout.instance_id());
    }
    forget_shaped_frames(app, &drawn.shadows);
    say_frame_shadows(app, &drawn.shadows);
    say_texts(app, ctx, li, drawn.text_losses, drawn.text_note);
    if drawn.section_note != app.layout.section_warning {
        // (The command that added or moved one has just said so.)
        if let Some(note) = drawn.section_note.as_ref().filter(|n| app.session.notices.last().is_none_or(|last| last.text != n.text)) {
            app.session.say_warning(note.clone());
        }
        app.layout.section_warning = drawn.section_note;
    }
    if let Some(notices) = drawn.pictures {
        say_pictures(app, notices);
        app.layout.pictures_checked = Some((li, key.0));
    }
    if drawn.profiles != app.layout.profile_warning {
        // (An export of this page may have just said the same; it isn't said twice.)
        for note in drawn.profiles.iter().filter(|n| !app.layout.profile_warning.contains(n)) {
            if app.session.notices.last().is_none_or(|last| last.text != note.text) {
                app.session.say_warning(note.clone());
            }
        }
        app.layout.profile_warning = drawn.profiles;
    }
    // Tiles aren't waited for, so they don't hold the window (#3253): a frame drawn short of them
    // or of cast shadows is drawn again as they land, and one short of legend pictures once they
    // all have. Natively the streamed layers' reads are still waited for. Waiting for the frames
    // draws it again anyway: the legends are asked about once they are whole.
    let (frames, legends) = (drawn.frames, !drawn.frames && drawn.legends);
    let pause = redraw_pause(started.elapsed());
    app.layout.page_wait = (legends || frames).then_some(PageWait { landed, frames, drawn: None, pause });
}

/// The layout view: the active layout's page with its elements, rulers and guides, drawn from a
/// texture rendered at screen resolution and redrawn when the layout changes. Clicks, drags and
/// keys go through `interact`; the selected element's right-click menu is `element_menu`.
pub fn show(app: &mut RustGisApp, ui: &mut Ui) {
    let Some(li) = app.session.active_layout else { return };
    let Some(layout) = shown_layout(app, li) else { return };
    app.layout.view_layout(&layout.name);
    if app.layout.drawing_text() && !polygon_flow::active(&app.layout, &layout) {
        app.layout.cancel_tool();
    }
    let t = Tokens::get(ui.ctx());
    if app.layout.selected.is_some_and(|id| layout.element(id).is_none()) {
        app.layout.selected = None;
    }
    // Selecting an element shows its properties in the Format pane (#516). The pane is drawn
    // before the page, so it shows them from the next frame. In the layout's window the pane is
    // always there, beside the sheet: the main window's right pane stays as it is.
    let selected = app.layout.selected.map(|id| (layout.instance_id(), id));
    if selected != app.layout.formatted {
        app.layout.formatted = selected;
        if selected.is_some() {
            if !window::detached(app) {
                app.ui.open_right(crate::RightPane::Format);
            }
            ui.ctx().request_repaint();
        }
    }
    let area = ui.available_rect_before_wrap();
    // A stable id: dragging an element selects it and opens the Format pane beside the page,
    // and an automatic id would change with it, losing the drag before it is dropped (#325).
    ui.advance_cursor_after_rect(area);
    let resp = ui.interact(area, ui.scope_id().with("layout_page"), Sense::click_and_drag());
    let painter = ui.painter_at(area);
    painter.rect_filled(area, 0.0, if t.dark { Color32::from_gray(38) } else { Color32::from_rgb(0xD9, 0xDD, 0xE3) });
    let (page, s) = page_rect(&app.layout, area, &layout);
    // Where the page draws an anchored element, not the box stored, is where it is hit and moved.
    let Some(placed) = placed_layout(app, li) else { return };
    interact(app, ui, &resp, &placed, li, page, s);
    // The right-click menu of the selected element: a right-click on empty page cleared the
    // selection, so none opens there, nor while a drawing tool is picked. Before the page is
    // drawn, as its rows change the layout.
    if app.layout.tool.is_none()
        && let Some(id) = app.layout.selected.filter(|&id| layout.element(id).is_some())
    {
        resp.context_menu(|ui| element_menu(app, ui, &layout, li, id));
    }
    // The properties, a drag or the menu may have just changed the layout: draw the page as it is
    // now, or the texture would be keyed to the new revision but show the old layout (#325).
    let Some(layout) = shown_layout(app, li) else { return };
    let Some(placed) = placed_layout(app, li) else { return };
    let (page, s) = page_rect(&app.layout, area, &layout);
    // The picture stays when a page can't be drawn, so it goes with its layout, whatever its name:
    // never another's, nor another project's. So does why it couldn't be, as last said.
    if app.layout.pictured != layout.instance_id() {
        app.layout.pictured = layout.instance_id();
        app.layout.texture = None;
        app.layout.key = None;
        app.layout.page_error = None;
        app.layout.page_wait = None;
    }

    // Render the page at screen resolution when it changes.
    let ppp = ui.ctx().pixels_per_point();
    let px_per_mm = s * ppp;
    // The texture can't be larger than the GPU allows: zoomed far in, the page draws coarser.
    let max_side = ui.ctx().input(|i| i.max_texture_side) as f64;
    let dpi = (px_per_mm as f64 * 25.4).min(max_side / layout.width.max(layout.height) * 25.4).clamp(20.0, 300.0);
    let size = [(page.width() * ppp) as usize, (page.height() * ppp) as usize];
    let key = (app.session.revision, li, size, (dpi * 10.0) as i64, layout.width as i64, layout.height as i64);
    // Read before drawing: something landing while it draws is a reason to draw again.
    let landed = landings();
    let now = ui.input(|i| i.time);
    if let Some(w) = &mut app.layout.page_wait {
        w.drawn.get_or_insert(now);
    }
    // Not under a drag or a frame's zoom still to be applied, which it would only make stutter.
    let busy = app.layout.drag.is_some() || app.layout.frame_zoom.is_some();
    let due = !busy
        && app.layout.page_wait.is_some_and(|w| {
            redraw_due(w, landed, now, || rustgis_engine::render::layout::legends_pending(&layout, &app.session.project.maps))
        });
    let blocked = layout.series_index(&app.session.project.maps).err().map(|error| match error.source_error {
        Some(cause) => crate::i18n::fmt("Map series index layer '{layer}': {error}", &[("layer", error.layer), ("error", &cause)]),
        None => crate::i18n::fmt(rustgis_engine::map::layout::INCOMPLETE_SERIES_INDEX, &[("layer", error.layer)]),
    });
    if blocked.is_some() {
        app.layout.texture = None;
        app.layout.key = None;
        app.layout.series = None;
        app.layout.page_wait = None;
        app.layout.page_error = None;
        app.layout.text_losses = None;
    }
    worker::land(app, ui.ctx(), blocked.is_none().then(|| layout.instance_id()));
    worker::stop_stale(app, blocked.is_none().then(|| (layout.instance_id(), key)));
    // Before a page is started: a pan's map lands first, with the copy of the maps it drew on.
    worker::land_pan(app, ui.ctx());
    // One drawing at a time; and under a drag, with a picture to show, none starts on the thread.
    let drawing = app.layout.worker.drawing() || worker::pan_drawing(app) || (app.reads_off_frame && busy && app.layout.texture.is_some());
    if blocked.is_none() && !drawing && (app.layout.key != Some(key) || due) && size[0] > 2 && size[1] > 2 {
        let info = page_info(app, li);
        let pictures = app.layout.pictures_checked != Some((li, key.0));
        // The thread wakes the interface when it is done; without one it is drawn here.
        if !worker::start(app, ui.ctx(), &layout, key, dpi, &info, pictures) {
            worker::say_checks_here(app, &layout);
            let started = web_time::Instant::now();
            let preview = polygon_flow::preview(&app.layout, li, &layout);
            let drawn = app.session.on_page(&layout, |page, maps| {
                let mut page = std::borrow::Cow::Borrowed(page);
                polygon_flow::apply(&mut page, preview);
                rustgis_engine::cmd::layout::draw_view_page(&page, maps, dpi, &info, pictures)
            });
            match drawn {
                Ok(drawn) => show_page(app, ui.ctx(), li, key, landed, started, drawn),
                Err(failed) => page_failed(app, ui.ctx(), (layout.instance_id(), &layout.name), key, landed, started.elapsed(), failed),
            }
        }
    }
    // A series with no page to draw has nothing else to say them.
    if blocked.is_some() {
        worker::say_checks_here(app, &layout);
    }
    // A page that failed waits too: nothing else may wake the interface when something lands.
    if app.layout.page_wait.is_some() {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
    }
    // A pan's preview is drawn as the pan starts, and let go when it ends. On the page's thread it
    // comes when it is drawn, and the page slides until then.
    let ctx = ui.ctx().clone();
    match app.layout.drag {
        Some(Drag::PanFrame(id, _)) if app.layout.pan_preview.as_ref().is_none_or(|(p, _)| *p != id) && worker::pan_can_start(app) => {
            let map = pan_size(&ctx, &layout, id, s).filter(|_| pan_map_exists(app, &layout, id)).and_then(|size| {
                if worker::start_pan(app, &ctx, &layout, id, size) {
                    return None;
                }
                app.session.on_page(&layout, |page, maps| pan_pixmap(page, maps, id, size)).map(|pm| pan_texture(&ctx, &pm))
            });
            app.layout.pan_preview = Some((id, map));
        }
        Some(Drag::PanFrame(..)) => {}
        _ => {
            app.layout.pan_preview = None;
            app.layout.worker.stop_pan();
        }
    }
    // Shadow, page, elements.
    painter.rect_filled(page.translate(vec2(3.0, 4.0)), 2.0, Color32::from_black_alpha(50));
    // The page's colour (#2855), shown until the page's texture is drawn over it.
    painter.rect_filled(page, 0.0, layout.paper.map_or(Color32::WHITE, crate::theme::c32));
    let pointer = ui.input(|i| i.pointer.latest_pos());
    if let Some(tex) = &app.layout.texture {
        painter.image(tex.id(), page, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        // A map frame being panned or zoomed: its part of the page drawn shifted or scaled at
        // once, until the change is applied and the page redrawn.
        let preview = match (app.layout.drag, pointer) {
            (Some(Drag::PanFrame(id, start)), Some(p)) => {
                let (mx, my) = to_mm(page, s, p);
                Some((id, 1.0, (mx - start.0, my - start.1), (0.0, 0.0)))
            }
            _ => app.layout.frame_zoom.as_ref().filter(|z| z.0 == layout.name).map(|z| (z.1, z.2, (0.0, 0.0), z.3)),
        };
        if let Some((id, k, (dx, dy), (ax, ay))) = preview
            && let Some(e) = layout.element(id)
        {
            let frame = Rect::from_min_max(to_screen(page, s, (e.x, e.y)), to_screen(page, s, (e.x + e.w, e.y + e.h)));
            // The page region the frame now shows: moved back by the pan, scaled about the anchor.
            let src = |(x, y): (f64, f64)| {
                let (u, v) = (ax + (x - ax) * k - dx, ay + (y - ay) * k - dy);
                pos2((u / layout.width) as f32, (v / layout.height) as f32)
            };
            let uv = Rect::from_min_max(src((e.x, e.y)), src((e.x + e.w, e.y + e.h)));
            let clip = painter.with_clip_rect(frame);
            // The page under it in its own colour (#2950), as a see-through frame shows once redrawn.
            clip.rect_filled(frame, 0.0, layout.paper.map_or(Color32::WHITE, crate::theme::c32));
            match &app.layout.pan_preview {
                // A pan: the frame's map with the overscan around it, moved with the pointer, so
                // what comes into view is map, not the page beside the frame.
                Some((pid, Some(map))) if *pid == id && k == 1.0 => {
                    let o = PAN_OVERSCAN as f32;
                    let around = Rect::from_min_max(frame.min - frame.size() * o, frame.max + frame.size() * o);
                    let full = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                    clip.image(map.id(), around.translate(vec2(dx as f32, dy as f32) * s), full, Color32::WHITE);
                }
                _ => {
                    clip.image(tex.id(), frame, uv, Color32::WHITE);
                }
            }
        }
    }
    let accent = t.accent;
    // Guides across the view; one being moved is drawn at the pointer instead.
    let moving = match app.layout.drag {
        Some(Drag::Guide(v, i)) => Some((v, i)),
        _ => None,
    };
    let vline = |x: f32, c: Color32| painter.line_segment([pos2(x, area.top()), pos2(x, area.bottom())], Stroke::new(1.0, c));
    let hline = |y: f32, c: Color32| painter.line_segment([pos2(area.left(), y), pos2(area.right(), y)], Stroke::new(1.0, c));
    for (_, x) in layout.guides.x.iter().enumerate().filter(|(i, _)| moving != Some((true, *i))) {
        vline(to_screen(page, s, (*x, 0.0)).x, GUIDE_COLOR);
    }
    for (_, y) in layout.guides.y.iter().enumerate().filter(|(i, _)| moving != Some((false, *i))) {
        hline(to_screen(page, s, (0.0, *y)).y, GUIDE_COLOR);
    }
    if let (Some(Drag::NewGuide(v) | Drag::Guide(v, _)), Some(p)) = (app.layout.drag, pointer) {
        let (mx, my) = to_mm(page, s, p);
        let label = if v {
            vline(p.x, GUIDE_COLOR);
            format!("{mx:.1} mm")
        } else {
            hline(p.y, GUIDE_COLOR);
            format!("{my:.1} mm")
        };
        painter.text(p + vec2(8.0, 8.0), Align2::LEFT_TOP, label, regular(11.0), GUIDE_COLOR);
    }
    // The dragged element's outline where it will land, and the lines it snapped to.
    if let Some(p) = pointer
        && let Some((dragged, r, sx, sy)) = drag_landing(&app.layout, ui, &placed, s, to_mm(page, s, p))
    {
        if let Some(x) = sx {
            vline(to_screen(page, s, (x, 0.0)).x, SNAP_COLOR);
        }
        if let Some(y) = sy {
            hline(to_screen(page, s, (0.0, y)).y, SNAP_COLOR);
        }
        // Turned as the element being dragged is.
        let rot = placed.element(dragged).map_or(0.0, |e| e.rotation());
        painter.add(egui::Shape::closed_line(turned_corners(page, s, r, rot).to_vec(), Stroke::new(1.5, accent)));
    }
    if !polygon_flow::active(&app.layout, &layout)
        && let Some(e) = app.layout.selected.and_then(|id| placed.element(id))
    {
        let r = Rect::from_min_max(to_screen(page, s, (e.x, e.y)), to_screen(page, s, (e.x + e.w, e.y + e.h)));
        // A turned text's box turned with it.
        let [lt, rt, rb, lb] = turned_corners(page, s, (e.x, e.y, e.w, e.h), e.rotation());
        painter.extend(egui::Shape::dashed_line(&[lt, rt, rb, lb, lt], Stroke::new(1.2, accent), 5.0, 3.0));
        if let Some(ring) = e.kind.flow_polygon() {
            let path = ring
                .points()
                .iter()
                .map(|&(u, v)| screen_turn(to_screen(page, s, (e.x + u * e.w, e.y + v * e.h)), r.center(), e.rotation()))
                .collect();
            painter.add(egui::Shape::closed_line(path, Stroke::new(1.5, accent)));
        }
        // The handle under the pointer, or being dragged, is filled.
        let active = match app.layout.drag {
            Some(Drag::Resize(id, h, _)) if id == e.id => Some(h),
            None => pointer.and_then(|p| handle_at(app, &placed, page, s, p)).map(|(_, h)| h),
            _ => None,
        };
        if e.locked {
            // No handles: a lock at the top-right corner says why.
            crate::icons::paint(&painter, Rect::from_center_size(rt, vec2(16.0, 16.0)), "lock", accent, accent);
        } else {
            for (i, h) in handles(r).map(|h| screen_turn(h, r.center(), e.rotation())).into_iter().enumerate() {
                let hr = Rect::from_center_size(h, vec2(HANDLE, HANDLE));
                painter.rect_filled(hr, 2.0, if active == Some(i) { accent } else { Color32::WHITE });
                painter.rect_stroke(hr, 2.0, Stroke::new(1.5, accent), egui::StrokeKind::Middle);
            }
            // A line's rotation handle: a round knob on a stem above it, filled while it's under
            // the pointer or turning.
            if let Some((_, knob, _)) = rotate_handle(app, &placed, page, s) {
                let on = matches!(app.layout.drag, Some(Drag::Rotate(..)))
                    || (app.layout.drag.is_none() && pointer.is_some_and(|p| rotate_at(app, &placed, page, s, p).is_some()));
                painter.line_segment([pos2(r.center().x, r.top()), knob], Stroke::new(1.2, accent));
                painter.circle(knob, HANDLE * 0.6, if on { accent } else { Color32::WHITE }, Stroke::new(1.5, accent));
            }
        }
        // The name over the turned box's topmost corner.
        let top = [rt, rb, lb].into_iter().fold(lt, |a, p| if p.y < a.y - 0.5 { p } else { a });
        painter.text(top + vec2(0.0, -4.0), Align2::LEFT_BOTTOM, &e.name, regular(11.0), accent);
    }
    // A section line being dragged: where it will be, and its place.
    if let (Some(Drag::Section(id, i, line, start)), Some(p)) = (app.layout.drag, pointer)
        && let Some((e, name, at, ends)) = section_landing(app, &layout, (id, i, line, start), to_mm(page, s, p))
    {
        painter.line_segment(section_on_screen(e, page, s, ends), Stroke::new(2.0, accent));
        let label = format!("{name}: {:.4}°, {:.4}°", at.x, at.y);
        painter.text(p + vec2(12.0, 12.0), Align2::LEFT_TOP, label, semibold(12.0), accent);
    }
    // A line being turned: where it will point, and its angle.
    if let (Some(Drag::Rotate(id, a0, from)), Some(p)) = (app.layout.drag, pointer)
        && let Some(e) = layout.element(id)
        && let ElementKind::Line { dir, .. } = e.kind
    {
        let r = Rect::from_min_max(to_screen(page, s, (e.x, e.y)), to_screen(page, s, (e.x + e.w, e.y + e.h)));
        let c = r.center();
        let a = turned(a0, from, screen_angle(c, p), ui.input(|i| i.modifiers.shift));
        let half = (line_length((e.x, e.y, e.w, e.h), dir) * f64::from(s) / 2.0) as f32;
        let u = vec2(a.to_radians().cos() as f32, -(a.to_radians().sin() as f32));
        painter.line_segment([c - u * half, c + u * half], Stroke::new(2.0, accent));
        painter.circle_filled(c + u * half, 3.5, accent);
        painter.text(p + vec2(12.0, 12.0), Align2::LEFT_TOP, format!("{a:.0}°"), semibold(12.0), accent);
    }
    // A frame being drawn.
    if app.layout.tool.is_some() && !app.layout.sketch.is_empty() {
        let mut pts: Vec<Pos2> = app.layout.sketch.iter().map(|p| to_screen(page, s, *p)).collect();
        if let (Some("polygon"), Some(p)) = (app.layout.tool, pointer) {
            pts.push(p);
        }
        painter.add(egui::Shape::closed_line(pts, Stroke::new(2.0, Color32::from_rgb(0x16, 0x9A, 0x5A))));
    }
    polygon_flow::paint(&app.layout, &layout, &painter, page, s);
    // The rulers, and room for them beside the notes drawn over the view.
    let inset = if app.layout.no_rulers {
        0.0
    } else {
        rulers(&painter, area, page, s, &layout, pointer, &t);
        RULER
    };
    // The page is short of something still on its way (`page_wait`): a busy mark in the view's
    // corner, so it doesn't pass for the whole page.
    if (app.layout.page_wait.is_some() && app.layout.page_error.is_none()) || app.layout.worker.drawing() {
        busy_mark(ui, area.right_top() + vec2(-20.0, inset + 20.0), tl!("Page still loading"));
    }
    // Status: page size, zoom and hint.
    let hint = match app.layout.tool {
        _ if polygon_flow::active(&app.layout, &layout) => tl!("Paragraph boundary · Enter to finish · Esc to cancel").to_string(),
        Some("polygon") => tl!("Click the frame's corners · double-click to finish · Esc to stop").to_string(),
        Some(_) => tl!("Drag the frame's outline · Esc to stop").to_string(),
        None if app.layout.navigate => tl!("Drag a map frame to pan its map, wheel to zoom it · Esc to stop").to_string(),
        None if app.layout.selected.is_some_and(|id| locked(&layout, id)) => {
            tl!("Locked: unlock it in the Format pane to move or change it").to_string()
        }
        None => crate::i18n::fmt(
            "{w} × {h} mm · {zoom}% · drag to move (Alt: no snapping), Shift-drag a map frame to pan it, wheel to zoom",
            &[
                ("w", &format!("{:.0}", layout.width)),
                ("h", &format!("{:.0}", layout.height)),
                ("zoom", &format!("{:.0}", (if app.layout.zoom > 0.0 { app.layout.zoom } else { 1.0 }) * 100.0)),
            ],
        ),
    };
    let g = painter.layout_no_wrap(hint, regular(11.5), t.text_dim);
    let bg = Rect::from_min_size(pos2(area.min.x + inset + 10.0, area.max.y - g.size().y - 14.0), g.size() + vec2(14.0, 8.0));
    painter.rect_filled(bg, CornerRadius::same(10), t.ribbon.gamma_multiply(0.9));
    painter.galley(bg.min + vec2(7.0, 4.0), g, t.text_dim);
    let wrap_width = if blocked.is_some() { (area.width() - inset - 36.0).max(0.0) } else { f32::INFINITY };
    let label = blocked.or_else(|| {
        let page_no = layout.series.as_ref()?.page;
        let (total, name) = series_label(app, li)?;
        Some(crate::i18n::fmt(
            "Page {n} of {total}: {name}",
            &[("n", &(page_no + 1).to_string()), ("total", &total.to_string()), ("name", &name)],
        ))
    });
    if let Some(label) = label {
        let g = painter.layout(label, semibold(12.0), t.text, wrap_width);
        let bg = Rect::from_min_size(pos2(area.min.x + inset + 10.0, area.min.y + inset + 10.0), g.size() + vec2(16.0, 10.0));
        painter.rect_filled(bg, CornerRadius::same(10), t.ribbon);
        painter.galley(bg.min + vec2(8.0, 5.0), g, t.text);
    }
}

/// The map series page count and the current page's name, worked out once per project change.
fn series_label(app: &mut RustGisApp, li: usize) -> Option<(usize, String)> {
    let rev = app.session.revision;
    if let Some((i, r, n, name)) = &app.layout.series
        && *i == li
        && *r == rev
    {
        return Some((*n, name.clone()));
    }
    let page = app.session.project.layouts.get(li).and_then(|l| l.series.as_ref()).map_or(0, |s| s.page);
    let (n, name) = rustgis_engine::cmd::layout::series_info(&app.session, li, page).ok()??;
    app.layout.series = Some((li, rev, n, name.clone()));
    Some((n, name))
}

/// Page values for dynamic text in the view.
pub fn page_info(app: &mut RustGisApp, li: usize) -> rustgis_engine::render::layout::PageInfo {
    let page = app.session.project.layouts.get(li).and_then(|l| l.series.as_ref()).map_or(0, |s| s.page);
    let (pages, page_name) = series_label(app, li).unwrap_or((1, String::new()));
    rustgis_engine::render::layout::PageInfo { page: page + 1, pages, page_name }
}

/// Saves the text typed into fields the Format pane didn't draw this frame: the selection or the
/// layout changed, or the pane was closed or hidden, before the field could notice it lost focus.
/// A text kept after a refusal is dropped with its field. A legend's label box goes only with its
/// legend, as its row can be closed or filtered out while the legend stays shown, and its text is
/// kept while the legend's is still the one it was typed over, so an accepted one isn't (#3436).
/// Runs once a frame, after the panes, the view and the layout's window.
pub(crate) fn save_drafts(app: &mut RustGisApp) {
    follow_project(app);
    let shown = app.layout.drawn.take();
    save_typed(app, shown);
    // What save_typed has no value for goes with an element no longer shown.
    app.layout.typing.retain(|(l, id, _), _| Some((*l, *id)) == shown);
    // A refused text goes with the field that showed it, a legend label's with its legend: then it
    // is dropped, never sent again, one just saved for such an element too.
    let layouts = &app.session.project.layouts;
    app.layout.sent.retain(|(l, id, field), sent| {
        let drawn = std::mem::take(&mut sent.drawn);
        let kept = match field {
            format::Field::Own(_) | format::Field::Grid(_) | format::Field::Section(..) => drawn,
            format::Field::Label { layer, class } => layouts
                .get(*l)
                .and_then(|x| x.element(*id))
                .is_some_and(|e| format::legend_text(&e.kind, layer, class.as_deref()) == sent.was),
        };
        kept && Some((*l, *id)) == shown
    });
}

/// Saves the text typed into the fields of every element but `shown` (all of them when `shown` is
/// `None`), as far as their values are known here.
fn save_typed(app: &mut RustGisApp, shown: Option<(usize, u32)>) {
    let stale = app.layout.typing.keys().filter(|(l, id, _)| Some((*l, *id)) != shown).cloned().collect();
    save_fields(app, stale);
}

/// Saves the text typed into the label boxes of legend `id` that aren't in `drawn`: a row closed
/// or filtered out takes its boxes while the legend stays shown (#3436).
fn save_hidden_labels(app: &mut RustGisApp, li: usize, id: u32, drawn: &std::collections::HashSet<format::Field>) {
    let hidden = app
        .layout
        .typing
        .keys()
        .filter(|(l, i, field)| (*l, *i) == (li, id) && matches!(field, format::Field::Label { .. }) && !drawn.contains(field))
        .cloned()
        .collect();
    save_fields(app, hidden);
}

/// Saves the text typed into the fields `keys`, as far as their values are known here.
fn save_fields(app: &mut RustGisApp, keys: Vec<format::DraftKey>) {
    use format::Field;
    for key in keys {
        let (l, id, field) = &key;
        let grid = match field {
            Field::Grid(g) => app.session.project.layouts.get(*l).and_then(|x| x.element(*id)).and_then(|e| format::grid_at(&e.kind, *g)),
            _ => None,
        };
        let place = grid.map(|(n, _)| n);
        let grid_crs = grid.map(|(_, g)| g.crs.clone().unwrap_or_default());
        let current = app.session.project.layouts.get(*l).and_then(|x| x.element(*id)).and_then(|e| match (field, &e.kind) {
            (Field::Own("name"), _) => Some(e.name.clone()),
            (Field::Own("text"), ElementKind::Text { text, .. }) => Some(text.clone()),
            (Field::Own("title"), ElementKind::Legend { title, .. } | ElementKind::Colorbar { title, .. }) => Some(title.clone()),
            (Field::Own("subtitle"), ElementKind::Legend { subtitle, .. }) => Some(subtitle.clone()),
            (Field::Own("title"), ElementKind::Chart { title, .. }) => title.clone(),
            (Field::Own("xTitle"), ElementKind::Bivariate(key)) => Some(key.x_title.clone()),
            (Field::Own("yTitle"), ElementKind::Bivariate(key)) => Some(key.y_title.clone()),
            (Field::Own(axis @ ("xClasses" | "yClasses")), ElementKind::Bivariate(key)) => {
                let layout = app.session.project.layouts.get(*l);
                let [x, y] = layout.map(|layout| format::class_orders(&app.session.project.maps, layout, key)).unwrap_or_default();
                Some(if *axis == "xClasses" { x } else { y })
            }
            (Field::Own("unitLabel"), ElementKind::ScaleBar { unit_label, .. }) => Some(unit_label.clone().unwrap_or_default()),
            (Field::Label { layer, class }, kind @ ElementKind::Legend { .. }) => Some(format::legend_text(kind, layer, class.as_deref())),
            (Field::Grid(_), _) => grid_crs.clone(),
            (Field::Own(format::SHAPE_FILTER), ElementKind::MapFrame { shape: FrameShape::Layer { filter, .. }, .. }) => {
                Some(filter.clone().unwrap_or_default())
            }
            (Field::Section(instance, name), kind) => format::section_of(kind, *instance, name).map(|line| line.name.clone()),
            _ => None,
        });
        // A field with no value here (a chart's automatic title) stays being typed.
        let Some(current) = current else { continue };
        let Some(text) = app.layout.typing.remove(&key) else { continue };
        // The CRS box sends its text trimmed, so an untouched box sends nothing.
        let text = if matches!(field, Field::Grid(_)) { text.trim().to_string() } else { text };
        // A shape's filter goes with its layer, as the Filter box sends it.
        let shape_layer = match field {
            Field::Own(format::SHAPE_FILTER) => {
                app.session.project.layouts.get(*l).and_then(|x| x.element(*id)).and_then(|e| match &e.kind {
                    ElementKind::MapFrame { shape: FrameShape::Layer { layer, buffer, selected_only, .. }, .. } => {
                        Some((layer.clone(), *buffer, *selected_only))
                    }
                    _ => None,
                })
            }
            _ => None,
        };
        if let Some(text) = format::send(app, &key, &current, text) {
            let settles = format::order_settles(field, &current, &text);
            let mut p = match shape_layer {
                Some((layer, buffer, only)) => json!({"shape": {"layer": layer, "where": text, "buffer": buffer, "selectedOnly": only}}),
                None => format::field_change(&key.2, &current, text, place),
            };
            p["layout"] = json!(key.0);
            p["element"] = json!(key.1);
            let _ = app.run("layout.update", p);
            if settles {
                app.layout.sent.remove(&key);
            }
        }
    }
}

/// Saves the text being typed, the field the Format pane shows included: for a command that
/// draws the page before the pane runs this frame (the ribbon is drawn first), and as the layout's
/// window moves or its system window loses the keys (`window::Window`). A chart's
/// automatic title has no value in [`save_typed`] and stays being typed.
pub(crate) fn commit_drafts(app: &mut RustGisApp) {
    follow_project(app);
    save_typed(app, None);
}
