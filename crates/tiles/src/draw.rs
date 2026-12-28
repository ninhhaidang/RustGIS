//! Drawing a tile layer into a pixmap in Web Mercator.
//!
//! The style's layers draw in order; each one draws from every tile of its source in view.
//! A tile that hasn't arrived yet is stood in for by the nearest ancestor already in the cache
//! (or, for raster tiles, its children), clipped to the missing tile's square.

use std::collections::HashMap;
use std::sync::Arc;

use rustgis_geom::Extent;
use tiny_skia::{
    FillRule, FilterQuality, LineCap, LineJoin, Paint, PathBuilder, Pattern, Pixmap, PixmapPaint, Rect, SpreadMode, Stroke, StrokeDash,
    Transform,
};

use crate::cache::{self, Payload, State, Want};
use crate::dem;
use crate::mvt::GeomKind;
use crate::shapes::{MAX_CIRCLE_RADIUS, MAX_CIRCLE_STROKE, MAX_LINE_WIDTH, OUTLINE_WIDTH, sane};
use crate::source::{Resolve, Resolved, Spec, resolve};
use crate::sprite::{self, Load, Sprite};
use crate::style::{FeatureCtx, LayerKind, Rgba, Source, StyleLayer};
use crate::template::{self, Placed, TileId};

/// Where the pixmap is: the Web Mercator point at its top-left corner and the metres per
/// (device) pixel, with the device pixels per logical point.
#[derive(Clone, Copy, Debug)]
pub struct Frame {
    pub left: f64,
    pub top: f64,
    pub m_per_px: f64,
    pub ppp: f32,
}

impl Frame {
    fn px(&self, x: f64, y: f64) -> (f32, f32) {
        (((x - self.left) / self.m_per_px) as f32, ((self.top - y) / self.m_per_px) as f32)
    }
    pub(crate) fn extent(&self, w: u32, h: u32) -> Extent {
        Extent::new(self.left, self.top - f64::from(h) * self.m_per_px, self.left + f64::from(w) * self.m_per_px, self.top)
    }
}

pub use crate::symbols::{Collide, Label, LabelIcon};

/// What drawing a layer found.
#[derive(Debug, Default)]
pub struct Drawn {
    pub labels: Vec<Label>,
    pub attribution: Vec<String>,
    /// Some of it is still on its way: drawing again later shows more.
    pub pending: bool,
    pub error: Option<String>,
    /// That its server has none of its tiles in view ([`none_on_the_server`]): said as an error is,
    /// but drawing again gives no more.
    pub absent: Option<String>,
    /// Its elevation tiles in view that drew nothing (#3282).
    pub elevation: ElevationGaps,
}

/// The tiles in view of `raster-dem` sources that drew nothing: those the server has no data for,
/// routine over the sea, and those that couldn't be read, a loss (#3282). A relief layer leaves
/// their ground flat; a plain raster layer leaves their part of its picture out. These are said
/// here rather than in a drawing's `error`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ElevationGaps {
    /// Gaps in tiles used by a hillshade or color-relief layer.
    pub relief: ElevationGapCounts,
    /// Gaps in tiles used by plain raster layers.
    pub raster: ElevationGapCounts,
}

/// One kind of gap in tiles from `raster-dem` sources.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ElevationGapCounts {
    /// Tiles the server answered it hasn't (HTTP 404 or 410).
    pub no_data: usize,
    /// Tiles that couldn't be read: a server error, a timeout, a tile that isn't a picture of
    /// heights. A tile whose address is refused stays the drawing's error, as for any source.
    pub failed: usize,
    /// Why the first of those that failed couldn't be read.
    pub reason: Option<String>,
}

impl ElevationGapCounts {
    fn add(&mut self, other: ElevationGapCounts) {
        self.no_data = self.no_data.saturating_add(other.no_data);
        self.failed = self.failed.saturating_add(other.failed);
        if self.reason.is_none() {
            self.reason = other.reason;
        }
    }

    fn is_empty(&self) -> bool {
        self.no_data == 0 && self.failed == 0
    }
}

impl ElevationGaps {
    /// Adds what another selection of elevation tiles found (`other`).
    pub fn add(&mut self, other: ElevationGaps) {
        self.relief.add(other.relief);
        self.raster.add(other.raster);
    }

    /// Whether every elevation tile in view drew.
    pub fn is_empty(&self) -> bool {
        self.relief.is_empty() && self.raster.is_empty()
    }

    /// How many tiles couldn't be read, across both kinds of layer.
    pub fn failed(&self) -> usize {
        self.relief.failed.saturating_add(self.raster.failed)
    }
}

/// Retains each distinct refusal alongside any earlier source or sprite warning.
pub(crate) fn add_error(to: &mut Option<String>, error: String) {
    for message in error.split("; ") {
        match to {
            Some(previous) if !previous.split("; ").any(|kept| kept == message) => {
                previous.push_str("; ");
                previous.push_str(message);
            }
            None => *to = Some(message.to_string()),
            _ => {}
        }
    }
}

/// One tile's worth of drawing: the tile data, where that tile is, and the square it stands in for.
#[derive(Clone)]
pub(crate) struct Item {
    pub(crate) payload: Arc<Payload>,
    pub(crate) at: Extent,
    pub(crate) z: u8,
    pub(crate) clip: Extent,
}

/// A read failure seen while picking vector tile features (failed tiles in a source, or the
/// layer's archive or style failing to resolve).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TileFailure {
    /// How many tiles failed in that source (`0` when the archive or style itself couldn't resolve).
    pub count: usize,
    /// Why they couldn't be read.
    pub reason: String,
}

/// Records `failure`, summing counts when the same reason was already recorded.
fn add_failure(to: &mut Vec<TileFailure>, failure: TileFailure) {
    if let Some(existing) = to.iter_mut().find(|e| e.reason == failure.reason) {
        existing.count = existing.count.saturating_add(failure.count);
    } else {
        to.push(failure);
    }
}

/// Selected tiles and whether their vector data leaves part of the view without a mesh.
/// A visible style background needs ordinary drawing when mesh squares cannot cover it.
pub(crate) struct TileSelection {
    pub(crate) items: Vec<Item>,
    pub(crate) mesh_gaps: bool,
    /// A failed or partial read may supply more pixels after the tile cache changes.
    pub(crate) retry: bool,
    /// See [`Drawn::absent`].
    pub(crate) absent: Option<String>,
    /// Visible-tile fetch counts for non-blocking per-layer status (#4086).
    pub(crate) outcome: crate::status::FetchOutcome,
    /// Structured tile read failures recorded alongside the string `error` summary.
    pub(crate) failures: Vec<TileFailure>,
    /// See [`Drawn::elevation`]: an elevation source's failures are counted here, not in `error`.
    pub(crate) elevation: ElevationGaps,
}

/// The parts of an elevation selection whose gaps contribute to each kind of drawn layer.
#[derive(Clone, Copy)]
struct ElevationViews<'a> {
    raster: Option<&'a Extent>,
    relief: Option<ReliefView<'a>>,
}

/// The view of a relief layer (`hillshade` or `color-relief`) and whether any relief layer on
/// this source blends neighbouring source texels across tile edges.
#[derive(Clone, Copy)]
struct ReliefView<'a> {
    view: &'a Extent,
    bilinear: bool,
}

#[derive(Default)]
struct GapTally {
    no_data: Vec<TileId>,
    failed: Vec<TileId>,
    reason: Option<String>,
}

impl GapTally {
    fn record(&mut self, id: TileId, area: &Extent, counted: Option<&Extent>, reason: Option<&str>) {
        if !counted.is_some_and(|extent| {
            area.min_x < extent.max_x && area.max_x > extent.min_x && area.min_y < extent.max_y && area.max_y > extent.min_y
        }) {
            return;
        }
        let ids = if reason.is_some() { &mut self.failed } else { &mut self.no_data };
        if !ids.contains(&id) {
            ids.push(id);
        }
        if let Some(reason) = reason {
            self.reason.get_or_insert_with(|| reason.to_string());
        }
    }

    fn into_counts(self) -> ElevationGapCounts {
        ElevationGapCounts { no_data: self.no_data.len(), failed: self.failed.len(), reason: self.reason }
    }
}

/// What of a resolved style was left out, as a drawing's error (the style still draws): what
/// resolving it left out, and any sprites that couldn't be read, for the images shown at `frame`.
/// A drawing takes its images at the frame's density; a mesh (`mesh`) its pattern fills at 1×.
pub(crate) fn left_out(r: &Resolved, frame: &Frame, mesh: bool) -> Option<String> {
    left_out_at(r, frame, frame, mesh)
}

/// Reports icons at their live frame and patterns and relief at their prepared shape frame.
pub(crate) fn left_out_at(r: &Resolved, frame: &Frame, shapes: &Frame, mesh: bool) -> Option<String> {
    let zoom = template::style_zoom(frame.m_per_px * f64::from(frame.ppp));
    let shape_zoom = template::style_zoom(shapes.m_per_px * f64::from(shapes.ppp));
    let shown = |zoom, draws: fn(&StyleLayer) -> bool| r.style.layers.iter().any(|l| l.visible_at(zoom) && draws(l));
    let hi_dpi = frame.ppp >= 1.5;
    let unread = sprite_notes(
        shown(zoom, StyleLayer::draws_icons),
        shown(shape_zoom, StyleLayer::draws_patterns),
        hi_dpi,
        shapes.ppp >= 1.5 && !mesh,
        |hi, what| sprite::unread_note(&r.sprites, r.style.sprites_listed, &r.load_sprites(hi), what),
    );
    let relief = relief_note(&r.style.layers, shape_zoom);
    let all: Vec<&str> = r.left_out.iter().map(String::as_str).chain(unread.iter().map(String::as_str)).chain(relief.as_deref()).collect();
    (!all.is_empty()).then(|| all.join("; "))
}

/// What to say of the `color-relief` layers [`draw_layers`] skips where their
/// `color-relief-color` isn't a ramp on the height: one note naming those that can't be coloured
/// at some zoom they show at, the same at every zoom (a map notes each different text once), and
/// any skipped at `zoom` all the same.
fn relief_note(layers: &[StyleLayer], zoom: f32) -> Option<String> {
    let ids: Vec<&str> = layers
        .iter()
        .filter(|l| {
            l.kind == LayerKind::ColorRelief && (l.color_relief_undrawable() || (l.visible_at(zoom) && l.color_relief_ramp(zoom).is_none()))
        })
        .map(|l| l.id.as_str())
        .collect();
    (!ids.is_empty()).then(|| {
        format!(
            "{} color-relief layer(s) skipped where their color-relief-color isn't a ramp on [\"elevation\"] RustGIS can draw: {}",
            ids.len(),
            ids.join(", ")
        )
    })
}

/// What to say of sprites that couldn't be read (`note`, at a density), for what is shown: a style's
/// `icons` come at one density, and its `patterns` at another or the same.
fn sprite_notes(
    icons: bool,
    patterns: bool,
    icons_hi: bool,
    patterns_hi: bool,
    note: impl Fn(bool, &str) -> Option<String>,
) -> Vec<String> {
    let notes = match (icons, patterns) {
        (false, false) => [None, None],
        (true, false) => [note(icons_hi, "icons"), None],
        (false, true) => [note(patterns_hi, "patterns"), None],
        (true, true) if icons_hi == patterns_hi => [note(icons_hi, "icons and patterns"), None],
        (true, true) => [note(icons_hi, "icons"), note(patterns_hi, "patterns")],
    };
    notes.into_iter().flatten().collect()
}

/// Draws `spec` into `pm` at `opacity`. Labels are collected when `labels` is set.
pub fn draw(pm: &mut Pixmap, spec: &Spec, opacity: f32, frame: &Frame, labels: bool) -> Drawn {
    draw_as(pm, spec, opacity, frame, labels, true)
}

/// Like [`draw`], without updating the layer's shared fetch status (#4086): for off-viewport
/// exports (`share.exportRaster`) that draw another bounding box and must not clear or overwrite
/// the map's status.
pub fn draw_without_status(pm: &mut Pixmap, spec: &Spec, opacity: f32, frame: &Frame, labels: bool) -> Drawn {
    draw_as(pm, spec, opacity, frame, labels, false)
}

fn draw_as(pm: &mut Pixmap, spec: &Spec, opacity: f32, frame: &Frame, labels: bool, record_status: bool) -> Drawn {
    let mut out = Drawn::default();
    let r = match resolve(spec) {
        Resolve::Ready(r) => r,
        Resolve::Pending => {
            out.pending = true;
            return out;
        }
        Resolve::Failed(e) => {
            if record_status {
                crate::status::record_source_failed(spec, &e);
            }
            out.error = Some(e);
            return out;
        }
    };
    out.attribution = r.attribution.clone();
    out.pending |= r.waiting;
    if !(frame.m_per_px.is_finite() && frame.m_per_px > 0.0) || opacity <= 0.0 {
        out.error = left_out(&r, frame, false);
        return out;
    }
    if record_status && r.style.sources.is_empty() && !r.waiting {
        crate::status::record_ready(spec);
    }
    let (w, h) = (pm.width(), pm.height());
    let view = frame.extent(w, h);
    let status_view = record_status.then_some(&view);
    // A style drawing vector shapes draws them from tile pictures drawn once (see `picture`):
    // a map moving across them only puts them in place.
    let mut outcome = crate::status::FetchOutcome::default();
    if let Some(pictures) = crate::picture::cover(
        &r,
        frame,
        &view,
        None,
        status_view,
        &mut out.pending,
        &mut out.error,
        &mut out.absent,
        &mut out.elevation,
        &mut outcome,
    ) {
        for it in &pictures {
            // A picture already holds its raster layers as their `raster-resampling` drew them
            // (crisp blocks for `nearest`): placed between its zoom levels it is blended as the
            // style's shapes in it are, a picture of the map rather than of the source's pixels.
            draw_raster(pm, it, frame, opacity, false);
        }
        if labels {
            let (_, label_outcome) = draw_layers_outcome(None, (w, h), &view, status_view, &r, frame, Pass::Labels, &mut out);
            outcome.merge(label_outcome);
        }
        if record_status {
            crate::status::record_outcome(spec, &outcome);
        }
        return out;
    }
    out.error = left_out(&r, frame, false);
    let mut layer_pm = if opacity < 0.999 { Pixmap::new(w, h) } else { None };
    let target: &mut Pixmap = match layer_pm.as_mut() {
        Some(p) => p,
        None => pm,
    };
    let (_, drawn_outcome) =
        draw_layers_outcome(Some(target), (w, h), &view, status_view, &r, frame, if labels { Pass::All } else { Pass::Shapes }, &mut out);
    if record_status {
        crate::status::record_outcome(spec, &drawn_outcome);
    }
    if let Some(lp) = layer_pm {
        pm.draw_pixmap(0, 0, lp.as_ref(), &PixmapPaint { opacity, ..PixmapPaint::default() }, Transform::identity(), None);
    }
    out
}

/// Which of a style's layers [`draw_layers`] draws.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pass {
    /// Everything, labels collected.
    All,
    /// Everything but labels.
    Shapes,
    /// Only the labels, collected (nothing is drawn).
    Labels,
}

/// Draws the layers of a resolved style for `pass` into `target` (a `w × h` pixmap at `frame`)
/// from the tiles over `view`, collecting labels into `out`. Shape-only selection without a
/// target includes neighbouring vector tiles whose paint can reach the viewport.
/// Returns whether a failed or partial tile read could add pixels when the cache changes.
pub(crate) fn draw_layers(
    target: Option<&mut Pixmap>,
    size: (u32, u32),
    view: &Extent,
    r: &Resolved,
    frame: &Frame,
    pass: Pass,
    out: &mut Drawn,
) -> bool {
    draw_layers_outcome(target, size, view, None, r, frame, pass, out).0
}

/// [`draw_layers`], also returning visible-tile fetch counts across the sources evaluated
/// (restricted to `status_view` when given).
#[expect(clippy::too_many_arguments, reason = "internal layer-drawing pass with optional status viewport")]
pub(crate) fn draw_layers_outcome(
    mut target: Option<&mut Pixmap>,
    (w, h): (u32, u32),
    view: &Extent,
    status_view: Option<&Extent>,
    r: &Resolved,
    frame: &Frame,
    pass: Pass,
    out: &mut Drawn,
) -> (bool, crate::status::FetchOutcome) {
    let mut retry = false;
    let mut outcome = crate::status::FetchOutcome::default();
    let zoom = template::style_zoom(frame.m_per_px * f64::from(frame.ppp));
    let mut items: HashMap<String, Vec<Item>> = HashMap::new();
    let mut boxes: Boxes = HashMap::new();
    // An elevation source's heights, read once for its layers, by source and resampling.
    let mut grids: HashMap<(String, bool), dem::Grid> = HashMap::new();
    // The sprite, fetched the first time a layer needs it.
    let mut sprite_state: Option<Option<Arc<Sprite>>> = None;
    let mut sprite = |pending: &mut bool| -> Option<Arc<Sprite>> {
        sprite_state
            .get_or_insert_with(|| match r.load_sprites(frame.ppp >= 1.5) {
                Load::Ready(s) => Some(s),
                Load::Pending => {
                    *pending = true;
                    None
                }
                Load::Failed => None,
            })
            .clone()
    };
    for (li, layer) in r.style.layers.iter().enumerate() {
        let wanted = match pass {
            Pass::All => true,
            Pass::Shapes => layer.kind != LayerKind::Symbol,
            Pass::Labels => layer.kind == LayerKind::Symbol,
        };
        if !wanted || !layer.visible_at(zoom) || !drawable(layer) {
            continue;
        }
        if layer.kind == LayerKind::Background {
            if let (Some(c), Some(rect), Some(t)) =
                (layer.background_color(zoom), Rect::from_xywh(0.0, 0.0, w as f32, h as f32), target.as_deref_mut())
            {
                let mut p = Paint::default();
                p.set_color(color(c, layer.background_opacity(zoom)));
                t.fill_rect(rect, &p, Transform::identity(), None);
            }
            continue;
        }
        let Some(src_id) = layer.source.as_deref() else { continue };
        // A colour ramp it can't draw needs no heights read.
        if layer.kind == LayerKind::ColorRelief && layer.color_relief_ramp(zoom).is_none() {
            continue;
        }
        if !items.contains_key(src_id) {
            let Some(src) = r.style.sources.iter().find(|s| s.0 == src_id).map(|s| &s.1) else { continue };
            // Hillshade needs neighbouring heights. Picture diagnostics also need vector
            // neighbours whose wide shapes can reach the current viewport, not all of a
            // prepared picture's padding. Raster layers keep the exact viewport.
            let pixels = if target.is_none() && pass == Pass::Shapes && matches!(src, Source::Vector { .. }) {
                r.style
                    .layers
                    .iter()
                    .filter(|l| l.source.as_deref() == Some(src_id) && l.visible_at(zoom) && drawable(l))
                    .map(|l| match l.kind {
                        LayerKind::Line | LayerKind::Circle => overhang(l, zoom) * frame.ppp,
                        LayerKind::Fill | LayerKind::FillExtrusion => 2.0 * frame.ppp.max(1.0),
                        _ => 0.0,
                    })
                    .fold(0.0f32, f32::max)
            } else {
                0.0
            };
            let pad = if matches!(src, Source::RasterDem { .. }) { 2.0 * frame.m_per_px } else { f64::from(pixels) * frame.m_per_px };
            let reach = Extent::new(view.min_x - pad, view.min_y - pad, view.max_x + pad, view.max_y + pad);
            let elevation_views = if matches!(src, Source::RasterDem { .. }) {
                let (raster, relief, relief_bilinear) = r
                    .style
                    .layers
                    .iter()
                    .filter(|candidate| {
                        candidate.source.as_deref() == Some(src_id)
                            && candidate.visible_at(zoom)
                            && drawable(candidate)
                            && (candidate.kind != LayerKind::ColorRelief || candidate.color_relief_ramp(zoom).is_some())
                    })
                    .fold((false, false, false), |(raster, relief, bilinear), candidate| {
                        let is_relief = matches!(candidate.kind, LayerKind::Hillshade | LayerKind::ColorRelief);
                        (
                            raster || candidate.kind == LayerKind::Raster,
                            relief || is_relief,
                            bilinear || (is_relief && !candidate.resampling_nearest(zoom)),
                        )
                    });
                // Gaps count over the viewport (`status_view`), not a fetch margin a picture or GPU placement reaches.
                let counted = status_view.unwrap_or(view);
                Some(ElevationViews {
                    raster: raster.then_some(counted),
                    relief: relief.then_some(ReliefView { view: counted, bilinear: relief_bilinear }),
                })
            } else {
                None
            };
            let selected = tiles_in_with(
                src,
                &reach,
                None,
                frame,
                zoom,
                &mut out.pending,
                &mut out.error,
                status_view.map(|sv| (src_id, sv)),
                false,
                elevation_views,
            );
            retry |= selected.retry;
            outcome.merge(selected.outcome);
            if let Some(none) = selected.absent {
                add_error(&mut out.absent, of_source(r, src_id, none));
            }
            out.elevation.add(selected.elevation);
            items.insert(src_id.to_string(), selected.items);
        }
        let Some(list) = items.get(src_id) else { continue };
        match layer.kind {
            LayerKind::Hillshade | LayerKind::ColorRelief => {
                let Some(t) = target.as_deref_mut() else { continue };
                let Some(Source::RasterDem { encoding, .. }) = r.style.source(src_id) else { continue };
                let nearest = layer.resampling_nearest(zoom);
                let grid =
                    grids.entry((src_id.to_string(), nearest)).or_insert_with(|| dem::Grid::read(list, *encoding, frame, (w, h), nearest));
                dem::draw(t, layer, grid, zoom);
            }
            LayerKind::Raster => {
                let Some(t) = target.as_deref_mut() else { continue };
                let o = layer.raster_opacity(zoom);
                let nearest = layer.raster_resampling_nearest(zoom);
                for it in list {
                    draw_raster(t, it, frame, o, nearest);
                }
            }
            LayerKind::Fill | LayerKind::FillExtrusion | LayerKind::Line | LayerKind::Circle => {
                let Some(t) = target.as_deref_mut() else { continue };
                // A pattern fill without its sprite isn't drawn: its fallback colour is black.
                let sheet = if pattern(layer).is_some() {
                    match sprite(&mut out.pending) {
                        Some(s) => Some(s),
                        None => continue,
                    }
                } else {
                    None
                };
                for it in list {
                    let b = boxes_of(&mut boxes, it, layer);
                    draw_vector(t, it, layer, frame, zoom, sheet.as_deref(), &b);
                }
            }
            LayerKind::Symbol if pass != Pass::Shapes => {
                let sheet = if layer.has_layout("icon-image") { sprite(&mut out.pending) } else { None };
                for it in list {
                    crate::symbols::collect(
                        &mut out.labels,
                        it,
                        layer,
                        frame,
                        zoom,
                        crate::symbols::placement_rank(li),
                        sheet.as_deref(),
                        (w as f32, h as f32),
                    );
                }
            }
            _ => {}
        }
    }
    // The cap keeps the labels placed first, whichever layers they came from.
    crate::symbols::keep_first(&mut out.labels, crate::symbols::MAX_LABELS);
    (retry, outcome)
}

/// One raster tile placed on the map, for a renderer that draws each tile itself (the GPU map
/// keeps a texture per tile picture and moves the tiles with the camera, as MapLibre does).
#[derive(Clone)]
pub struct Placement {
    /// The tile's picture, shared with the cache: always a [`Payload::Image`].
    pub picture: Arc<Payload>,
    /// The Web Mercator square the picture covers.
    pub at: Extent,
    /// The square it is drawn in: `at` itself, or the missing tile a parent or child stands in
    /// for.
    pub clip: Extent,
    pub opacity: f32,
    /// Each of its pixels a block where drawn at another size (`raster-resampling: nearest`).
    pub nearest: bool,
}

/// A tile layer as placed tiles, bottom first, rather than drawn into a pixmap.
#[derive(Default)]
pub struct PlacedTiles {
    pub tiles: Vec<Placement>,
    /// The labels of its symbol layers, when asked for.
    pub labels: Vec<Label>,
    pub attribution: Vec<String>,
    pub pending: bool,
    pub error: Option<String>,
    /// That its server has none of its tiles in view ([`none_on_the_server`]): said as an error is,
    /// but drawing again gives no more.
    pub absent: Option<String>,
    /// See [`Drawn::elevation`].
    pub elevation: ElevationGaps,
}

/// `spec` as placed tiles over `view` (fetching those missing) and out to `reach` (only those
/// already in the cache, so a camera moving there finds tiles to show), or `None` when it can't
/// be, which [`draw`] then draws into a pixmap. Raster tiles are placed as they are, vector tiles
/// as pictures of their shapes (see `picture`); their labels are collected for a `labels`-sized
/// pixmap at `frame` when that is given. Fetch status counts only tiles intersecting `status_view`
/// (the actual viewport, excluding any fetch margin).
pub fn place(
    spec: &Spec,
    opacity: f32,
    frame: &Frame,
    view: &Extent,
    reach: &Extent,
    labels: Option<(u32, u32)>,
    status_view: &Extent,
) -> Option<PlacedTiles> {
    place_as(spec, opacity, frame, view, reach, labels, true, Some(status_view))
}

/// `spec`'s raster tiles placed over `view` and out to `reach`, as [`place`] places them, or
/// `None` when it draws anything but raster tiles. Cheap (cache lookups, nothing drawn): the GPU
/// map's tile layer places them again for every frame it shows (#635). Fetch status counts only
/// tiles intersecting `status_view` (the actual viewport, excluding any fetch margin).
pub fn place_raster(spec: &Spec, opacity: f32, frame: &Frame, view: &Extent, reach: &Extent, status_view: &Extent) -> Option<PlacedTiles> {
    place_as(spec, opacity, frame, view, reach, None, false, Some(status_view))
}

/// Like [`place_raster`], for discarded coarse prefetches that should not overwrite the layer's
/// fetch status (#4086).
pub fn prefetch_raster(spec: &Spec, opacity: f32, frame: &Frame, view: &Extent, reach: &Extent) -> Option<PlacedTiles> {
    place_as(spec, opacity, frame, view, reach, None, false, None)
}

/// Places raster or prepared vector pictures and retains both shape and label refusals.
#[expect(clippy::too_many_arguments, reason = "internal helper shared by place, place_raster and prefetch_raster")]
fn place_as(
    spec: &Spec,
    opacity: f32,
    frame: &Frame,
    view: &Extent,
    reach: &Extent,
    labels: Option<(u32, u32)>,
    pictures: bool,
    status_view: Option<&Extent>,
) -> Option<PlacedTiles> {
    let mut out = PlacedTiles::default();
    let r = match resolve(spec) {
        Resolve::Ready(r) => r,
        // A style still loading may draw more than raster tiles: not placed raster-only yet.
        Resolve::Pending if !pictures => return None,
        Resolve::Pending => {
            out.pending = true;
            return Some(out);
        }
        Resolve::Failed(e) => {
            if status_view.is_some() {
                crate::status::record_source_failed(spec, &e);
            }
            out.error = Some(e);
            return Some(out);
        }
    };
    out.attribution = r.attribution.clone();
    out.pending |= r.waiting;
    if !(frame.m_per_px.is_finite() && frame.m_per_px > 0.0) || opacity <= 0.0 {
        out.error = left_out(&r, frame, false);
        return Some(out);
    }
    if status_view.is_some() && r.style.sources.is_empty() && !r.waiting {
        crate::status::record_ready(spec);
    }
    // Without pictures, a style drawing shapes is left to the check below (no raster layers only).
    let mut pic_outcome = crate::status::FetchOutcome::default();
    if let Some(pictures) = pictures
        .then(|| {
            crate::picture::cover(
                &r,
                frame,
                view,
                Some(reach),
                status_view,
                &mut out.pending,
                &mut out.error,
                &mut out.absent,
                &mut out.elevation,
                &mut pic_outcome,
            )
        })
        .flatten()
    {
        let opacity = opacity.clamp(0.0, 1.0);
        out.tiles =
            pictures.into_iter().map(|it| Placement { picture: it.payload, at: it.at, clip: it.clip, opacity, nearest: false }).collect();
        if let Some(size) = labels {
            let mut d = Drawn::default();
            let (_, label_outcome) =
                draw_layers_outcome(None, size, &frame.extent(size.0, size.1), status_view, &r, frame, Pass::Labels, &mut d);
            pic_outcome.merge(label_outcome);
            if let Some(refused) = d.error {
                add_error(&mut out.error, refused);
            }
            out.labels = d.labels;
            out.pending |= d.pending;
        }
        if status_view.is_some() {
            crate::status::record_outcome(spec, &pic_outcome);
        }
        return Some(out);
    }
    out.error = left_out(&r, frame, false);
    let zoom = template::style_zoom(frame.m_per_px * f64::from(frame.ppp));
    let shown: Vec<&StyleLayer> = r.style.layers.iter().filter(|l| l.visible_at(zoom) && l.kind != LayerKind::Other).collect();
    // Raster layers only; several are composited together before the layer's opacity applies.
    if shown.iter().any(|l| l.kind != LayerKind::Raster) || (shown.len() > 1 && opacity < 0.999) {
        return None;
    }
    let mut items: HashMap<&str, Vec<Item>> = HashMap::new();
    let mut outcome = crate::status::FetchOutcome::default();
    for layer in shown {
        let Some(src_id) = layer.source.as_deref() else { continue };
        if !items.contains_key(src_id) {
            let Some(src) = r.style.sources.iter().find(|s| s.0 == src_id).map(|s| &s.1) else { continue };
            let list = tiles_in_with(
                src,
                view,
                Some(reach),
                frame,
                zoom,
                &mut out.pending,
                &mut out.error,
                status_view.map(|sv| (src_id, sv)),
                false,
                Some(ElevationViews { raster: Some(status_view.unwrap_or(view)), relief: None }),
            );
            outcome.merge(list.outcome);
            if let Some(none) = list.absent {
                add_error(&mut out.absent, of_source(&r, src_id, none));
            }
            out.elevation.add(list.elevation);
            items.insert(src_id, list.items);
        }
        let o = (layer.raster_opacity(zoom) * opacity).clamp(0.0, 1.0);
        let nearest = layer.raster_resampling_nearest(zoom);
        for it in items.get(src_id).into_iter().flatten() {
            if matches!(*it.payload, Payload::Image(_)) {
                out.tiles.push(Placement { picture: it.payload.clone(), at: it.at, clip: it.clip, opacity: o, nearest });
            }
        }
    }
    if status_view.is_some() {
        crate::status::record_outcome(spec, &outcome);
    }
    Some(out)
}

/// A vector tile feature under a point (see [`pick`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Picked {
    /// The tile layer it is in (`roads`, `buildings`).
    pub source_layer: String,
    pub id: Option<u64>,
    pub kind: GeomKind,
    pub props: Vec<(String, crate::mvt::Value)>,
}

/// What [`pick`] found under a point, together with any tile read failures seen while looking
/// there.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Picks {
    /// Features hit under the point, topmost style layer first, up to the requested limit.
    pub features: Vec<Picked>,
    /// Why tiles near the point (or the layer's archive or style) couldn't be read, deduplicated
    /// by reason.
    pub errors: Vec<TileFailure>,
}

/// The vector tile features drawn under the Web Mercator point (`x`, `y`), topmost first: those
/// of the fill, line, circle and symbol layers shown at this scale whose shapes come within
/// `tol_px` pixels of it (lines and circles counting their width). `m_per_px` is the map's metres
/// per (logical) pixel, from which the tile zoom is chosen as drawing chooses it, so the tiles
/// looked at are those the map draws there (one not fetched yet is asked for, and its features
/// come once it arrives). At most `limit` are returned, each once however many style layers
/// draw it, together with any tile read failures across all eligible vector sources (even after
/// `limit` is reached, without scanning more features).
pub fn pick(spec: &Spec, x: f64, y: f64, m_per_px: f64, tol_px: f32, limit: usize) -> Picks {
    let mut out = Picks::default();
    if !(m_per_px.is_finite() && m_per_px > 0.0 && x.is_finite() && y.is_finite()) {
        return out;
    }
    let r = match resolve(spec) {
        Resolve::Ready(r) => r,
        Resolve::Pending => return out,
        Resolve::Failed(e) => {
            add_failure(&mut out.errors, TileFailure { count: 0, reason: e });
            return out;
        }
    };
    let tol_px = tol_px.clamp(0.0, 50.0);
    let tol = f64::from(tol_px) * m_per_px;
    let frame = Frame { left: x - tol, top: y + tol, m_per_px, ppp: 1.0 };
    let view = Extent::new(x - tol, y - tol, x + tol, y + tol);
    let zoom = template::style_zoom(m_per_px);
    let mut items: HashMap<String, Vec<Item>> = HashMap::new();
    // A feature drawn by several style layers (a fill and its outline) is reported once: known by
    // its source, tile and place in the tile.
    let mut seen: std::collections::HashSet<(String, usize, String, usize)> = std::collections::HashSet::new();
    // The layer drawn last is on top.
    for layer in r.style.layers.iter().rev() {
        // The layers `draw` draws, and labels only where they are placed at points.
        let kind_ok = match layer.kind {
            LayerKind::Fill | LayerKind::FillExtrusion | LayerKind::Circle => true,
            LayerKind::Line => drawable(layer),
            LayerKind::Symbol => matches!(layer.symbol_placement(&FeatureCtx::zoom_only(zoom)), crate::style::SymbolPlacement::Point),
            _ => false,
        };
        if !kind_ok || !layer.visible_at(zoom) {
            continue;
        }
        let (Some(src_id), Some(src_layer)) = (layer.source.as_deref(), layer.source_layer.as_deref()) else { continue };
        if !items.contains_key(src_id) {
            let Some(src) = r.style.sources.iter().find(|s| s.0 == src_id).map(|s| &s.1) else { continue };
            if !matches!(src, Source::Vector { .. }) {
                continue;
            }
            let list = tiles_for(src, &view, &frame, zoom, &mut out.errors);
            items.insert(src_id.to_string(), if out.features.len() >= limit { Vec::new() } else { list });
        }
        if out.features.len() >= limit {
            continue;
        }
        let Some(list) = items.get(src_id) else { continue };
        // Every tile within reach (a feature near a tile's edge may be in its neighbour), the real
        // ones (after the stand-ins) first.
        'tiles: for (ti, it) in list.iter().enumerate().rev().filter(|(_, it)| it.clip.intersects(&view)) {
            let Payload::Vector(tile) = &*it.payload else { continue };
            let Some(l) = tile.layers.iter().find(|l| l.name == src_layer) else { continue };
            // The point and tolerance in the tile's units.
            let units = f64::from(l.extent.max(1)) / TileId::span(it.z);
            let p = [((x - it.at.min_x) * units) as f32, ((it.at.max_y - y) * units) as f32];
            let px = (m_per_px * units) as f32;
            for (fi, f) in l.features.iter().enumerate() {
                let ctx = FeatureCtx { zoom, kind: f.kind, id: f.id, props: &f.props, images: None };
                if !layer.matches(&ctx) {
                    continue;
                }
                // How near counts, for what `draw` would draw of it (nothing: not reported).
                let mut shape = layer.kind;
                let reach = match layer.kind {
                    LayerKind::Fill | LayerKind::FillExtrusion if f.kind == GeomKind::Polygon && layer.fill_opacity(&ctx) > 0.0 => {
                        // With only the outline visible, test the rings rather than their interior.
                        if pattern(layer).is_some() || layer.fill_color(&ctx).is_some_and(|c| c[3] > 0) {
                            tol_px
                        } else if layer.fill_outline_color(&ctx).is_some_and(|c| c[3] > 0) {
                            shape = LayerKind::Line;
                            tol_px + OUTLINE_WIDTH / 2.0
                        } else {
                            continue;
                        }
                    }
                    LayerKind::Line
                        if matches!(f.kind, GeomKind::LineString | GeomKind::Polygon)
                            && layer.line_opacity(&ctx) > 0.0
                            && layer.line_color(&ctx).is_some_and(|c| c[3] > 0) =>
                    {
                        let w = layer.line_width(&ctx);
                        if !(w.is_finite() && w > 0.0) {
                            continue;
                        }
                        tol_px + w.min(MAX_LINE_WIDTH) / 2.0
                    }
                    LayerKind::Circle if f.kind == GeomKind::Point && layer.circle_opacity(&ctx) > 0.0 => {
                        let r = layer.circle_radius(&ctx);
                        if !(r.is_finite() && r > 0.0) {
                            continue;
                        }
                        let stroke = if layer.circle_stroke_color(&ctx).is_some_and(|c| c[3] > 0) {
                            layer.circle_stroke_width(&ctx).clamp(0.0, MAX_CIRCLE_STROKE)
                        } else {
                            0.0
                        };
                        let radius = r.min(MAX_CIRCLE_RADIUS);
                        if layer.circle_color(&ctx).is_none_or(|c| c[3] == 0) {
                            // Only the stroke is visible. The centre of a hollow point isn't a hit.
                            let inner = (radius - stroke / 2.0 - tol_px).max(0.0) * px;
                            let outer = (radius + stroke / 2.0 + tol_px) * px;
                            if stroke == 0.0
                                || !f.geometry.iter().flatten().any(|q| {
                                    let d = (q[0] - p[0]).hypot(q[1] - p[1]);
                                    inner <= d && d <= outer
                                })
                            {
                                continue;
                            }
                        }
                        tol_px + radius + stroke / 2.0
                    }
                    // A label or icon's point, as near as a small symbol.
                    LayerKind::Symbol
                        if f.kind == GeomKind::Point
                            && (layer.has_layout("icon-image") || layer.text_field(&ctx).is_some_and(|t| !t.trim().is_empty())) =>
                    {
                        tol_px + 6.0
                    }
                    _ => continue,
                };
                if !hits(f, shape, p, reach * px) || !seen.insert((src_id.to_string(), ti, l.name.clone(), fi)) {
                    continue;
                }
                out.features.push(Picked { source_layer: l.name.clone(), id: f.id, kind: f.kind, props: f.props.clone() });
                if out.features.len() >= limit {
                    break 'tiles;
                }
            }
        }
    }
    out
}

/// Whether a feature's shape (in tile units) comes within `reach` of `p`: inside a polygon fill,
/// or near its outline, a line or a point.
fn hits(f: &crate::mvt::Feature, kind: LayerKind, p: [f32; 2], reach: f32) -> bool {
    let near = |a: [f32; 2], b: [f32; 2]| {
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let len2 = dx * dx + dy * dy;
        let t = if len2 > 0.0 { (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
        let (ex, ey) = (a[0] + t * dx - p[0], a[1] + t * dy - p[1]);
        ex * ex + ey * ey <= reach * reach
    };
    let along = |part: &[[f32; 2]], closed: bool| {
        part.windows(2).any(|w| matches!(w, [a, b] if near(*a, *b)))
            || (closed && matches!((part.last(), part.first()), (Some(a), Some(b)) if near(*a, *b)))
            || (part.len() == 1 && part.first().is_some_and(|a| near(*a, *a)))
    };
    match f.kind {
        GeomKind::Point => f.geometry.iter().flatten().any(|a| near(*a, *a)),
        GeomKind::LineString => f.geometry.iter().any(|part| along(part, false)),
        GeomKind::Polygon if kind == LayerKind::Line => f.geometry.iter().any(|part| along(part, true)),
        // Inside by the even-odd rule over every ring (holes and separate parts alike), or on an edge.
        GeomKind::Polygon => {
            let mut inside = false;
            for ring in &f.geometry {
                let n = ring.len();
                for i in 0..n {
                    let (Some(a), Some(b)) = (ring.get(i), ring.get((i + n - 1) % n)) else { continue };
                    if (a[1] > p[1]) != (b[1] > p[1]) && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0] {
                        inside = !inside;
                    }
                }
            }
            inside || f.geometry.iter().any(|part| along(part, true))
        }
        GeomKind::Unknown => false,
    }
}

/// The tiles of a source in view, with stand-ins for those not here yet, recording any read
/// failures into `errors`.
fn tiles_for(src: &Source, view: &Extent, frame: &Frame, zoom: f32, errors: &mut Vec<TileFailure>) -> Vec<Item> {
    let mut pending = false;
    let mut error = None;
    let selected = tiles_in_with(src, view, None, frame, zoom, &mut pending, &mut error, None, true, None);
    for failure in selected.failures {
        add_failure(errors, failure);
    }
    selected.items
}

/// The zoom of a raster source's `tile_size`-pixel tiles drawn at `frame` over `view`: by the
/// display's own pixels on a HiDPI one when sharp tiles are on (#2390), up to twice a logical
/// pixel's detail; back towards a logical pixel's zoom where the view's tiles there would pass the
/// most a source draws (a 5K or 6K display), rather than leave the view's corners out.
fn raster_zoom(frame: &Frame, view: &Extent, tile_size: u32, min_zoom: u8, max_zoom: u8) -> u8 {
    let logical = template::zoom_for(frame.m_per_px * f64::from(frame.ppp), tile_size, max_zoom);
    let sharp = template::zoom_for(frame.m_per_px * f64::from(frame.ppp / template::detail(frame.ppp)), tile_size, max_zoom);
    // Never below the source's own coarsest zoom, which would draw nothing.
    if sharp > logical { template::fitting_zoom(view, sharp, logical.max(min_zoom)) } else { sharp }
}

/// The tiles of a source in view and out to `reach` (those in the cache only), with stand-ins
/// for those not here yet. Expanded destinations retain the supplying document's reach;
/// refused tiles are counted in `error` and network history without requesting or reusing bytes. Valid
/// tiles still draw, even when another shard of the same source is refused. A picture tile the
/// server hasn't (404, 410) is routine past a source's coverage and left clear unsaid, but when
/// the server has none of those in view, which is how a moved or retired service looks, that
/// is its `absent` ([`none_on_the_server`]). Elevation gaps are counted for plain raster layers
/// against `view` only; relief callers use `tiles_in_with`.
#[expect(clippy::too_many_arguments, reason = "tile selection carries fetch/cache extents and optional status viewport")]
pub(crate) fn tiles_in(
    src: &Source,
    view: &Extent,
    reach: Option<&Extent>,
    frame: &Frame,
    zoom: f32,
    pending: &mut bool,
    error: &mut Option<String>,
    status: Option<(&str, &Extent)>,
) -> TileSelection {
    tiles_in_with(src, view, reach, frame, zoom, pending, error, status, false, Some(ElevationViews { raster: Some(view), relief: None }))
}

#[expect(clippy::too_many_arguments, reason = "tile selection carries fetch/cache extents, optional status viewport and point-edge mode")]
fn tiles_in_with(
    src: &Source,
    view: &Extent,
    reach: Option<&Extent>,
    frame: &Frame,
    zoom: f32,
    pending: &mut bool,
    error: &mut Option<String>,
    status: Option<(&str, &Extent)>,
    point_edges: bool,
    elevation_views: Option<ElevationViews<'_>>,
) -> TileSelection {
    // Only a source of pictures says it has no tile in view (see `none_on_the_server`); one of
    // elevations counts its tiles that drew nothing instead ([`ElevationGaps`]).
    let pictures = matches!(src, Source::Raster { .. });
    let heights = matches!(src, Source::RasterDem { .. });
    let elevation_views = elevation_views.unwrap_or(ElevationViews { raster: None, relief: None });
    let (tiles, from, min_z, max_z, want, z) = match src {
        Source::Raster { tiles, from, tile_size, min_zoom, max_zoom, .. }
        | Source::RasterDem { tiles, from, tile_size, min_zoom, max_zoom, .. } => {
            (tiles, from, *min_zoom, *max_zoom, Want::Image, raster_zoom(frame, view, *tile_size, *min_zoom, *max_zoom))
        }
        Source::Vector { tiles, from, min_zoom, max_zoom, .. } => {
            (tiles, from, *min_zoom, *max_zoom, Want::Vector, (zoom.floor() as u8).min(*max_zoom))
        }
        Source::Other => {
            return TileSelection {
                items: Vec::new(),
                mesh_gaps: true,
                retry: false,
                absent: None,
                outcome: crate::status::FetchOutcome::default(),
                failures: Vec::new(),
                elevation: ElevationGaps::default(),
            };
        }
    };
    if tiles.is_empty() || z < min_z || zoom + 0.5 < f32::from(min_z) {
        return TileSelection {
            items: Vec::new(),
            mesh_gaps: true,
            retry: false,
            absent: None,
            outcome: crate::status::FetchOutcome::default(),
            failures: Vec::new(),
            elevation: ElevationGaps::default(),
        };
    }
    // A mosaic over half the world wide (the globe's, a world projection's) takes the zoom whose
    // tiles all fit, as its far edges are in view; a flat view keeps those nearest its centre.
    let z = if view.width() > template::HALF_WORLD { template::fitting_zoom(view, z, min_z) } else { z };
    let url = |t: TileId| -> Result<Option<String>, (String, String)> {
        let i = (t.x as usize).wrapping_add(t.y as usize) % tiles.len();
        let Some(tpl) = tiles.get(i) else { return Ok(None) };
        let expanded = template::expand(tpl, t, 256, false, &[]);
        // Archive tile keys are made here from the archive the layer explicitly names. They
        // aren't network destinations; their HTTP range reads pass the transport checks.
        let checked = if let Some(from) = from {
            // A document cannot supply internal archive keys, even with local reach.
            from.check(&expanded)
        } else if !crate::pmtiles::is_tile(&expanded) && !crate::mbtiles::is_tile(&expanded) && !crate::cog::is_tile(&expanded) {
            crate::address::check(&expanded, None)
        } else {
            Ok(())
        };
        checked.map_err(|e| (expanded.clone(), e))?;
        Ok(Some(expanded))
    };
    // Ancestors and children are cache-only, but an invalid destination must not read a tile
    // previously cached by an explicitly local layer either.
    let cached_url = |t| url(t).ok().flatten();
    let mut exact = Vec::new();
    let mut stand_ins = Vec::new();
    // Like prepared pictures, a mesh cannot cover a view larger than selection's tile cap.
    let span = TileId::span(z);
    let mut mesh_gaps = ((view.width() / span).ceil() + 1.0) * ((view.height() / span).ceil() + 1.0) > template::MAX_TILES as f64;
    let mut omitted = 0;
    let mut first_error = None;
    let mut failures = Vec::new();
    let mut retry = false;
    let mut partial = 0;
    let mut first_partial = None;
    // Tiles in view asked for, and those of them the server hasn't (404, 410).
    let (mut asked, mut not_there, mut first_status) = (0, 0, None);
    let mut outcome = crate::status::FetchOutcome::default();
    // An elevation source's tiles in view the server hasn't, and those that failed, each once: a
    // view of the whole world places a tile again a world over. Relief candidates are held until
    // the loop finishes so a bilinear border can take its source texel size from a ready decoded
    // tile rather than only the declared `tile_size`.
    let mut raster_gaps = GapTally::default();
    let mut relief_candidates: Vec<(TileId, Extent, Option<String>)> = Vec::new();
    // A missing tile is stood in for by its nearest ancestor in the cache and, for raster tiles,
    // by its children in the cache, the ancestor only in the quarters they leave: zooming in, the
    // tiles of the zoom being passed through are often missing while those of the zoom it ends
    // at are already here, and they are sharper. Nothing is drawn twice, so a see-through layer
    // stays even.
    let stand_in = |out: &mut Vec<Item>, p: &Placed| {
        let parent = ancestor(p, min_z, &cached_url, from.as_ref());
        if want != Want::Image || p.id.z >= max_z {
            out.extend(parent);
            return;
        }
        for c in p.id.children() {
            let cp = Placed { id: c, wx: p.wx * 2 + i64::from(c.x & 1) };
            match cached_url(c).and_then(|u| cache::peek_from(&u, from.as_ref())) {
                Some(payload) => out.push(Item { payload, at: cp.extent(), z: c.z, clip: cp.extent() }),
                None => out.extend(parent.as_ref().map(|a| Item { clip: cp.extent(), ..a.clone() })),
            }
        }
    };
    let mut placed = reach.map(|e| template::covering(e, z)).unwrap_or_default();
    if placed.is_empty() || placed.len() >= template::MAX_TILES {
        placed = template::covering(view, z);
    }
    mesh_gaps |= placed.is_empty();
    for p in placed {
        let area = p.extent();
        // A tile merely touching a non-degenerate view's edge has no visible pixels; a degenerate
        // point extent (zero-tolerance pick) still includes the tile containing its coordinate.
        let x_hit = if point_edges && view.min_x == view.max_x {
            area.min_x <= view.min_x && view.min_x <= area.max_x
        } else {
            area.min_x < view.max_x && area.max_x > view.min_x
        };
        let y_hit = if point_edges && view.min_y == view.max_y {
            area.min_y <= view.min_y && view.min_y <= area.max_y
        } else {
            area.min_y < view.max_y && area.max_y > view.min_y
        };
        let visible = x_hit && y_hit;
        let in_status = status
            .filter(|(_, sv)| visible && area.min_x < sv.max_x && area.max_x > sv.min_x && area.min_y < sv.max_y && area.max_y > sv.min_y)
            .map(|(src_id, _)| src_id);
        asked += usize::from(visible);
        let u = match url(p.id) {
            Ok(Some(u)) => u,
            Ok(None) => continue,
            Err((url, e)) => {
                if visible {
                    cache::note_refusal(&url, &e);
                    mesh_gaps = true;
                    omitted += 1;
                    if let Some(src_id) = in_status {
                        outcome.record_tile(src_id, p.id, crate::status::TileState::Failed, Some(&e));
                    }
                    add_failure(&mut failures, TileFailure { count: 1, reason: e.clone() });
                    first_error.get_or_insert(e);
                }
                continue;
            }
        };
        // Past the view, only what the cache already has.
        let state = if visible {
            let (state, note) = cache::tile_noted(&u, want, from.as_ref());
            if let Some(note) = note {
                retry = true;
                partial += 1;
                first_partial.get_or_insert(note);
            }
            state
        } else {
            match cache::peek_from(&u, from.as_ref()) {
                Some(payload) => State::Ready(payload),
                None => {
                    stand_in(&mut stand_ins, &p);
                    continue;
                }
            }
        };
        match state {
            State::Ready(payload) => {
                if let Some(src_id) = in_status {
                    outcome.record_tile(src_id, p.id, crate::status::TileState::Ready, None);
                }
                mesh_gaps |= visible && !matches!(payload.as_ref(), Payload::Vector(_));
                exact.push(Item { payload, at: area, z: p.id.z, clip: area });
            }
            State::Failed(e) => {
                retry |= visible;
                mesh_gaps |= visible;
                if !cache::routine_tile_failure(&e) {
                    if let Some(src_id) = in_status {
                        outcome.record_tile(src_id, p.id, crate::status::TileState::Failed, Some(&e));
                    }
                    add_failure(&mut failures, TileFailure { count: 1, reason: e.clone() });
                    // An elevation tile that couldn't be read is counted as one ([`ElevationGaps`]);
                    // a refused address (one a redirect led to, too) stays the drawing's error, as
                    // for any source.
                    if heights && !crate::address::is_refusal(&e) {
                        raster_gaps.record(p.id, &area, elevation_views.raster, Some(&e));
                        if elevation_views.relief.is_some() {
                            relief_candidates.push((p.id, area, Some(e)));
                        }
                    } else {
                        omitted += 1;
                        first_error.get_or_insert(e);
                    }
                } else if e == cache::DROPPED && visible {
                    if let Some(src_id) = in_status {
                        outcome.record_tile(src_id, p.id, crate::status::TileState::Pending, None);
                    }
                } else if let Some(status_code) = cache::http_status(&e).filter(|_| visible) {
                    not_there += 1;
                    first_status.get_or_insert(status_code);
                    if heights {
                        raster_gaps.record(p.id, &area, elevation_views.raster, None);
                        if elevation_views.relief.is_some() {
                            relief_candidates.push((p.id, area, None));
                        }
                    }
                    if let Some(src_id) = in_status {
                        outcome.record_tile(src_id, p.id, crate::status::TileState::Absent, None);
                    }
                }
            }
            State::Pending => {
                *pending = true;
                if let Some(src_id) = in_status {
                    outcome.record_tile(src_id, p.id, crate::status::TileState::Pending, None);
                }
                let first = stand_ins.len();
                stand_in(&mut stand_ins, &p);
                // Vector stand-ins are a single ancestor covering this tile's whole square.
                mesh_gaps |= visible && !stand_ins.get(first).is_some_and(|it| matches!(it.payload.as_ref(), Payload::Vector(_)));
            }
        }
    }
    // Stand-ins first, so the real tiles draw over their edges.
    stand_ins.extend(exact);
    let mut relief_gaps = GapTally::default();
    if let Some(relief) = elevation_views.relief
        && !relief_candidates.is_empty()
    {
        let (mut border_x, mut border_y) = (frame.m_per_px, frame.m_per_px);
        if relief.bilinear
            && let Source::RasterDem { tile_size, .. } = src
        {
            let fallback = TileId::span(z) / f64::from((*tile_size).max(1));
            let (mut texel_x, mut texel_y) = (0.0f64, 0.0f64);
            for it in &stand_ins {
                if let Payload::Image(pm) = &*it.payload
                    && pm.width() > 0
                    && pm.height() > 0
                    && it.at.width() > 0.0
                    && it.at.height() > 0.0
                {
                    texel_x = texel_x.max(it.at.width() / f64::from(pm.width()));
                    texel_y = texel_y.max(it.at.height() / f64::from(pm.height()));
                }
            }
            let (tx, ty) = if texel_x > 0.0 && texel_y > 0.0 { (texel_x, texel_y) } else { (fallback, fallback) };
            border_x = border_x.max(0.5 * frame.m_per_px + 0.5 * tx);
            border_y = border_y.max(0.5 * frame.m_per_px + 0.5 * ty);
        }
        let relief_extent = Extent::new(
            relief.view.min_x - border_x,
            relief.view.min_y - border_y,
            relief.view.max_x + border_x,
            relief.view.max_y + border_y,
        );
        for (id, area, reason) in relief_candidates {
            relief_gaps.record(id, &area, Some(&relief_extent), reason.as_deref());
        }
    }
    let elevation = ElevationGaps { relief: relief_gaps.into_counts(), raster: raster_gaps.into_counts() };
    if let Some(reason) = first_error {
        add_error(error, format!("{omitted} tiles left out: {reason}"));
    }
    if let Some(reason) = first_partial {
        add_error(error, format!("{partial} tiles are partial (first: {reason})"));
    }
    let absent = first_status.filter(|_| pictures && not_there == asked).map(none_on_the_server);
    TileSelection { items: stand_ins, mesh_gaps, retry, absent, outcome, failures, elevation }
}

/// What says that source `id` has no tile in view: named in a style of several, as the others may
/// have drawn theirs.
fn of_source(r: &Resolved, id: &str, none: String) -> String {
    if r.style.sources.len() < 2 {
        return none;
    }
    let at = r.style.sources.iter().position(|(s, _)| s == id).map_or(0, |i| i + 1);
    format!("its source \"{}\": {none}", source_name(id, at))
}

/// Source `id`, a style's own text, as a notice names it: at most 60 characters, and without what a
/// drawing's errors are split at. When any of it is left out it ends in "…" and the source's place
/// in the style (`at`), as another's name may begin the same.
fn source_name(id: &str, at: usize) -> String {
    let name: String = id.chars().filter(|c| !c.is_control() && *c != ';').take(60).collect();
    if name == id { name } else { format!("{name}… ({at})") }
}

/// What to say of a picture source whose server has none of the tiles in view, answering
/// `status` (404 or 410): a moved or retired service draws nothing, as does a view wholly past a
/// source's coverage or its deepest zoom, and each looks like an empty map. Without their count,
/// which changes with every pan: the map view says each kind of a layer's error once. Vector and
/// elevation sources aren't said: their servers often answer 404 for every tile with nothing in
/// it, as over the sea. An elevation source counts those as tiles with no data instead
/// ([`ElevationGaps`]).
pub fn none_on_the_server(status: u16) -> String {
    let why = match status {
        404 | 410 => ": the service may have moved or been retired, or have nothing here at this scale",
        // A WMTS tile's other refusals, such as a request it doesn't understand.
        _ => "",
    };
    format!("none of the tiles in view are on the server (HTTP {status}){why}")
}

/// The nearest ancestor of a missing tile already in the cache, clipped to the missing tile.
fn ancestor(p: &Placed, min_z: u8, url: &dyn Fn(TileId) -> Option<String>, from: Option<&crate::address::Origin>) -> Option<Item> {
    for lv in 1..=p.id.z.saturating_sub(min_z).min(8) {
        let a = p.id.ancestor(lv)?;
        if let Some(payload) = url(a).and_then(|u| cache::peek_from(&u, from)) {
            let ap = Placed { id: a, wx: p.wx.div_euclid(1 << lv) };
            return Some(Item { payload, at: ap.extent(), z: a.z, clip: p.extent() });
        }
    }
    None
}

/// Whether a fill, line or circle layer can be drawn. Lines painted with a pattern can't (the
/// pattern would have to turn along the line), and the colour the spec falls back to, black,
/// would cover the map.
pub(crate) fn drawable(layer: &StyleLayer) -> bool {
    !layer.has_paint("line-pattern")
}

/// The paint property a fill layer takes its pattern from, if it has one.
fn pattern(layer: &StyleLayer) -> Option<&'static str> {
    ["fill-pattern", "fill-extrusion-pattern"].into_iter().find(|p| layer.has_paint(p))
}

fn color(c: Rgba, opacity: f32) -> tiny_skia::Color {
    let a = (f32::from(c[3]) / 255.0 * opacity.clamp(0.0, 1.0)).clamp(0.0, 1.0);
    tiny_skia::Color::from_rgba(f32::from(c[0]) / 255.0, f32::from(c[1]) / 255.0, f32::from(c[2]) / 255.0, a)
        .unwrap_or(tiny_skia::Color::TRANSPARENT)
}

/// The square an item draws in, on whole pixels: neighbouring tiles then meet on a pixel edge,
/// so anti-aliased fills cut there neither leave a seam nor overlap.
pub(crate) fn clip_rect(it: &Item, frame: &Frame) -> Option<Rect> {
    let (x0, y0) = frame.px(it.clip.min_x, it.clip.max_y);
    let (x1, y1) = frame.px(it.clip.max_x, it.clip.min_y);
    Rect::from_ltrb(x0.round(), y0.round(), x1.round(), y1.round())
}

/// Draws a picture tile in place: its pixels blended where it is drawn at another size, or each
/// a block when `nearest`.
fn draw_raster(pm: &mut Pixmap, it: &Item, frame: &Frame, opacity: f32, nearest: bool) {
    let Payload::Image(img) = &*it.payload else { return };
    let Some(clip) = clip_rect(it, frame) else { return };
    let (x0, y0) = frame.px(it.at.min_x, it.at.max_y);
    let side = (TileId::span(it.z) / frame.m_per_px) as f32;
    let k = side / img.width().max(1) as f32;
    if !(k.is_finite() && k > 0.0) {
        return;
    }
    if (k - 1.0).abs() < 0.01 {
        copy_over(pm, img, clip, (x0, y0), k, opacity);
        return;
    }
    let quality = if nearest { FilterQuality::Nearest } else { FilterQuality::Bilinear };
    let shader = Pattern::new(img.as_ref(), SpreadMode::Pad, quality, opacity.clamp(0.0, 1.0), Transform::from_row(k, 0.0, 0.0, k, x0, y0));
    // Without anti-aliasing, neighbouring tiles meet without a seam.
    let paint = Paint { shader, anti_alias: false, ..Paint::default() };
    // Only the part in the pixmap.
    let Some(clip) = clip.intersect(&Rect::from_ltrb(0.0, 0.0, pm.width() as f32, pm.height() as f32).unwrap_or(clip)) else { return };
    pm.fill_rect(clip, &paint, Transform::identity(), None);
}

/// Draws a picture at its own size (`k`, the pixmap's pixels to one of its own, near 1) over the
/// `clip` pixels of `pm`, its top-left corner at `at`: each pixel takes the picture's nearest,
/// source over. Much faster than a pattern fill, for a map made of tile pictures.
fn copy_over(pm: &mut Pixmap, img: &Pixmap, clip: Rect, at: (f32, f32), k: f32, opacity: f32) {
    let (w, h) = (i64::from(pm.width()), i64::from(pm.height()));
    let (x0, y0) = ((clip.left() as i64).max(0), (clip.top() as i64).max(0));
    let (x1, y1) = ((clip.right() as i64).min(w), (clip.bottom() as i64).min(h));
    let (iw, ih) = (i64::from(img.width()), i64::from(img.height()));
    if x0 >= x1 || y0 >= y1 || iw == 0 || ih == 0 {
        return;
    }
    let nearest = |p: i64, o: f32, n: i64| (((p as f32 + 0.5 - o) / k).floor() as i64).clamp(0, n - 1) as usize;
    let cols: Vec<usize> = (x0..x1).map(|x| nearest(x, at.0, iw)).collect();
    let o = (opacity.clamp(0.0, 1.0) * 255.0).round() as u32;
    let (src, dst) = (img.data(), pm.data_mut());
    for y in y0..y1 {
        let from = nearest(y, at.1, ih) * iw as usize * 4;
        let to = (y as usize * w as usize + x0 as usize) * 4;
        for (i, &sx) in cols.iter().enumerate() {
            let (si, di) = (from + sx * 4, to + i * 4);
            let (Some(s), Some(d)) = (src.get(si..si + 4), dst.get_mut(di..di + 4)) else { continue };
            // Premultiplied: the picture's pixel at the opacity, over what is there.
            let s = [s[0], s[1], s[2], s[3]].map(|c| u32::from(c) * o / 255);
            let a = s[3];
            if a == 255 {
                for (d, s) in d.iter_mut().zip(s) {
                    *d = s as u8;
                }
            } else if a > 0 {
                for (d, s) in d.iter_mut().zip(s) {
                    *d = (s + u32::from(*d) * (255 - a) / 255).min(255) as u8;
                }
            }
        }
    }
}

/// A tile's geometry in pixels, clipped to the item's square (lines and polygons) or kept only
/// inside it (points).
pub(crate) fn to_px(it: &Item, layer_extent: u32, frame: &Frame) -> impl Fn(&[f32; 2]) -> (f32, f32) + use<> {
    let (x0, y0) = frame.px(it.at.min_x, it.at.max_y);
    let k = (TileId::span(it.z) / frame.m_per_px) as f32 / layer_extent.max(1) as f32;
    move |p: &[f32; 2]| (x0 + p[0] * k, y0 + p[1] * k)
}

/// The bounding boxes of a tile layer's features (in tile units), by the tile's payload and the
/// layer's name: found once for every style layer and picture drawing it.
type Boxes = HashMap<(usize, String), Arc<Vec<[f32; 4]>>>;

/// The boxes of the features `layer` draws from `it`, from those known (`known`, for this draw)
/// or those kept for every draw.
type Kept = HashMap<(usize, String), (std::sync::Weak<Payload>, Arc<Vec<[f32; 4]>>)>;
static KEPT: std::sync::OnceLock<std::sync::Mutex<Kept>> = std::sync::OnceLock::new();

/// Forgets the features' boxes kept for every draw (with [`crate::cache::clear`]).
pub(crate) fn forget_boxes() {
    if let Some(k) = KEPT.get() {
        k.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

fn boxes_of(known: &mut Boxes, it: &Item, layer: &StyleLayer) -> Arc<Vec<[f32; 4]>> {
    let (Payload::Vector(tile), Some(name)) = (&*it.payload, layer.source_layer.as_deref()) else { return Arc::default() };
    let key = (Arc::as_ptr(&it.payload) as usize, name.to_string());
    if let Some(b) = known.get(&key) {
        return b.clone();
    }
    let kept = KEPT.get_or_init(Default::default);
    let lock = || kept.lock().unwrap_or_else(|e| e.into_inner());
    let found = lock().get(&key).filter(|(p, _)| p.upgrade().is_some_and(|p| Arc::ptr_eq(&p, &it.payload))).map(|(_, b)| b.clone());
    let b = found.unwrap_or_else(|| {
        let b: Vec<[f32; 4]> = tile
            .layers
            .iter()
            .find(|l| l.name == name)
            .map(|l| {
                l.features
                    .iter()
                    .map(|f| {
                        f.geometry.iter().flatten().fold([f32::MAX, f32::MAX, f32::MIN, f32::MIN], |b, p| {
                            [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])]
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let b = Arc::new(b);
        let mut k = lock();
        // Those of tiles the cache let go go too.
        if k.len() > 1024 {
            k.retain(|_, (p, _)| p.strong_count() > 0);
        }
        k.insert(key.clone(), (Arc::downgrade(&it.payload), b.clone()));
        b
    });
    known.insert(key, b.clone());
    b
}

/// How far past the pixmap a line or circle may lie and still be drawn into it, in points, at
/// least: its half width.
const OVERHANG: f32 = 16.0;

/// How far a layer's shapes reach past their geometry at `zoom`, in points: a line's half width
/// (twice its width at a mitred corner), a circle's radius and outline. Known expression caps
/// narrow the reach; unbounded widths keep the 512-point margin, with at least [`OVERHANG`].
pub(crate) fn overhang(layer: &StyleLayer, zoom: f32) -> f32 {
    let ctx = FeatureCtx::zoom_only(zoom);
    let reach = match layer.kind {
        LayerKind::Line => {
            let miter = layer.layout_uses_features("line-join") || layer.line_join(&ctx) == crate::style::LineJoin::Miter;
            let Some(width) = layer.paint_width_bound("line-width", zoom, 1.0) else { return 512.0 };
            width * if miter { 2.0 } else { 0.75 }
        }
        LayerKind::Circle => {
            let (Some(radius), Some(stroke)) =
                (layer.paint_width_bound("circle-radius", zoom, 5.0), layer.paint_width_bound("circle-stroke-width", zoom, 0.0))
            else {
                return 512.0;
            };
            radius + stroke
        }
        _ => 0.0,
    };
    if reach.is_finite() { reach.clamp(OVERHANG, 512.0) } else { 512.0 }
}

fn draw_vector(pm: &mut Pixmap, it: &Item, layer: &StyleLayer, frame: &Frame, zoom: f32, sheet: Option<&Sprite>, boxes: &[[f32; 4]]) {
    let Payload::Vector(tile) = &*it.payload else { return };
    let Some(src_layer) = layer.source_layer.as_deref() else { return };
    let Some(l) = tile.layers.iter().find(|l| l.name == src_layer) else { return };
    let Some(clip) = clip_rect(it, frame) else { return };
    let bounds = [clip.left(), clip.top(), clip.right(), clip.bottom()];
    let to = to_px(it, l.extent, frame);
    let ppp = frame.ppp;
    // The part of the tile drawn into the pixmap, in tile units: features outside it are skipped
    // before the style looks at them (a picture of a tile's corner has most of its features
    // outside).
    let (x0, y0) = frame.px(it.at.min_x, it.at.max_y);
    let k = (TileId::span(it.z) / frame.m_per_px) as f32 / l.extent.max(1) as f32;
    // A fill reaches past its shape only by its outline.
    let pad = if matches!(layer.kind, LayerKind::Fill | LayerKind::FillExtrusion) { 2.0 } else { overhang(layer, zoom) * ppp };
    let (pw, ph) = (pm.width() as f32, pm.height() as f32);
    // Shapes are cut a little past the pixmap too (in pixels, by `pad`), so a long road or a
    // large park reaching far past it costs no more than the part in it.
    let cut = |pad: f32| [bounds[0].max(-pad), bounds[1].max(-pad), bounds[2].min(pw + pad), bounds[3].min(ph + pad)];
    let reach = cut(pad);
    if reach[0] >= reach[2] || reach[1] >= reach[3] {
        return;
    }
    let area = [(reach[0] - x0) / k, (reach[1] - y0) / k, (reach[2] - x0) / k, (reach[3] - y0) / k];
    for (i, f) in l.features.iter().enumerate() {
        if boxes.get(i).is_some_and(|b| b[0] > area[2] || b[2] < area[0] || b[1] > area[3] || b[3] < area[1]) {
            continue;
        }
        let ctx = FeatureCtx { zoom, kind: f.kind, id: f.id, props: &f.props, images: None };
        if !layer.matches(&ctx) {
            continue;
        }
        match layer.kind {
            LayerKind::Fill | LayerKind::FillExtrusion if f.kind == GeomKind::Polygon => {
                let Some(c) = layer.fill_color(&ctx) else { continue };
                let mut pb = PathBuilder::new();
                for ring in &f.geometry {
                    let pts: Vec<(f32, f32)> = ring.iter().map(&to).collect();
                    let clipped = clip_polygon(&pts, cut(1.0));
                    push_ring(&mut pb, &clipped);
                }
                let Some(path) = pb.finish() else { continue };
                let opacity = layer.fill_opacity(&ctx);
                let mut paint = Paint::default();
                paint.set_color(color(c, opacity));
                paint.anti_alias = true;
                // A pattern from the sprite, repeated from a fixed point of the world so it
                // lines up across tiles and stays put as the map moves.
                // (Its name may be an `image` expression, which asks the sprite.)
                let image = pattern(layer).and_then(|p| {
                    let name = layer.paint_value(p, &FeatureCtx { images: sheet, ..ctx })?;
                    sheet?.image(name.as_str()?, None)
                });
                if pattern(layer).is_some() && image.is_none() {
                    continue;
                }
                if let Some(img) = &image {
                    let s = frame.ppp / img.ratio;
                    let (iw, ih) = (img.pixmap.width() as f32 * s, img.pixmap.height() as f32 * s);
                    let (ox, oy) = frame.px(0.0, 0.0);
                    let at = Transform::from_row(s, 0.0, 0.0, s, ox.rem_euclid(iw.max(1.0)), oy.rem_euclid(ih.max(1.0)));
                    paint.shader =
                        Pattern::new(Pixmap::as_ref(&img.pixmap), SpreadMode::Repeat, FilterQuality::Bilinear, opacity.clamp(0.0, 1.0), at);
                }
                pm.fill_path(&path, &paint, FillRule::EvenOdd, Transform::identity(), None);
                // The outline follows the rings themselves, not where the tile cut them.
                if let Some(oc) = layer.fill_outline_color(&ctx) {
                    let mut ob = PathBuilder::new();
                    for ring in &f.geometry {
                        let mut pts: Vec<(f32, f32)> = ring.iter().map(&to).collect();
                        if let (Some(&a), Some(&b)) = (pts.first(), pts.last())
                            && a != b
                        {
                            pts.push(a);
                        }
                        for piece in clip_line(&pts, cut(2.0)) {
                            push_line(&mut ob, &piece);
                        }
                    }
                    if let Some(outline) = ob.finish() {
                        paint.set_color(color(oc, opacity));
                        pm.stroke_path(
                            &outline,
                            &paint,
                            &Stroke { width: ppp.max(1.0) * OUTLINE_WIDTH, ..Stroke::default() },
                            Transform::identity(),
                            None,
                        );
                    }
                }
            }
            LayerKind::Line if matches!(f.kind, GeomKind::LineString | GeomKind::Polygon) => {
                let Some(c) = layer.line_color(&ctx) else { continue };
                let width = sane(layer.line_width(&ctx), MAX_LINE_WIDTH) * ppp;
                if !(width.is_finite() && width > 0.0) {
                    continue;
                }
                let join = layer.line_join(&ctx);
                // Cut past the pixmap by as far as its stroke reaches (a mitred corner up to
                // twice the width).
                let edge = cut(if join == crate::style::LineJoin::Miter { 2.0 } else { 0.75 } * width + 2.0);
                let mut paint = Paint::default();
                paint.set_color(color(c, layer.line_opacity(&ctx)));
                paint.anti_alias = true;
                let mut stroke = Stroke {
                    width,
                    line_cap: match layer.line_cap(&ctx) {
                        crate::style::LineCap::Round => LineCap::Round,
                        crate::style::LineCap::Square => LineCap::Square,
                        crate::style::LineCap::Butt => LineCap::Butt,
                    },
                    line_join: match join {
                        crate::style::LineJoin::Round => LineJoin::Round,
                        crate::style::LineJoin::Bevel => LineJoin::Bevel,
                        crate::style::LineJoin::Miter => LineJoin::Miter,
                    },
                    ..Stroke::default()
                };
                let dashes = layer.line_dasharray(&ctx).map(|d| {
                    let mut v: Vec<f32> = d.iter().take(32).map(|x| (x * width.max(1.0)).max(0.5)).collect();
                    // An odd number of lengths repeats once over (as in SVG).
                    if !v.len().is_multiple_of(2) {
                        v.extend(v.clone());
                    }
                    v
                });
                let Some(dashes) = dashes else {
                    let mut pb = PathBuilder::new();
                    for line in &f.geometry {
                        let pts: Vec<(f32, f32)> = line.iter().map(&to).collect();
                        for piece in clip_line(&pts, edge) {
                            push_line(&mut pb, &piece);
                        }
                    }
                    if let Some(path) = pb.finish() {
                        pm.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
                    }
                    continue;
                };
                // The dashes start at the tile's edge, as the line is cut there; each piece of it
                // near the pixmap goes on from as far along as it is, so they line up with those
                // drawn next to the pixmap.
                let period: f32 = dashes.iter().sum();
                for line in &f.geometry {
                    let pts: Vec<(f32, f32)> = line.iter().map(&to).collect();
                    for piece in clip_line(&pts, bounds) {
                        for (part, along) in clip_line_along(&piece, edge) {
                            let mut pb = PathBuilder::new();
                            push_line(&mut pb, &part);
                            let Some(path) = pb.finish() else { continue };
                            stroke.dash = StrokeDash::new(dashes.clone(), along.rem_euclid(period.max(1e-3)));
                            pm.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
                        }
                    }
                }
            }
            LayerKind::Circle if f.kind == GeomKind::Point => {
                let Some(c) = layer.circle_color(&ctx) else { continue };
                let r = sane(layer.circle_radius(&ctx), MAX_CIRCLE_RADIUS) * ppp;
                if !(r.is_finite() && r > 0.0) {
                    continue;
                }
                let opacity = layer.circle_opacity(&ctx);
                let stroke = layer.circle_stroke_color(&ctx).map(|sc| (sc, sane(layer.circle_stroke_width(&ctx), MAX_CIRCLE_STROKE) * ppp));
                for pt in f.geometry.iter().flatten() {
                    let (x, y) = to(pt);
                    if !inside(x, y, bounds) {
                        continue;
                    }
                    let Some(path) = PathBuilder::from_circle(x, y, r) else { continue };
                    let mut paint = Paint::default();
                    paint.set_color(color(c, opacity));
                    paint.anti_alias = true;
                    pm.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
                    if let Some((sc, sw)) = stroke
                        && sw > 0.0
                    {
                        paint.set_color(color(sc, opacity));
                        pm.stroke_path(&path, &paint, &Stroke { width: sw, ..Stroke::default() }, Transform::identity(), None);
                    }
                }
            }
            _ => {}
        }
    }
}

fn inside(x: f32, y: f32, b: [f32; 4]) -> bool {
    x >= b[0] && x < b[2] && y >= b[1] && y < b[3]
}

fn push_ring(pb: &mut PathBuilder, pts: &[(f32, f32)]) {
    let mut first = true;
    for &(x, y) in pts {
        if !(x.is_finite() && y.is_finite()) {
            continue;
        }
        if first {
            pb.move_to(x, y);
            first = false;
        } else {
            pb.line_to(x, y);
        }
    }
    if !first {
        pb.close();
    }
}

fn push_line(pb: &mut PathBuilder, pts: &[(f32, f32)]) {
    if pts.len() < 2 {
        return;
    }
    for (i, &(x, y)) in pts.iter().enumerate() {
        if i == 0 { pb.move_to(x, y) } else { pb.line_to(x, y) }
    }
}

/// Sutherland–Hodgman: a ring clipped to a rectangle `[left, top, right, bottom]`.
pub(crate) fn clip_polygon(pts: &[(f32, f32)], b: [f32; 4]) -> Vec<(f32, f32)> {
    // Fully inside: nothing to clip.
    if pts.iter().all(|&(x, y)| x >= b[0] && x <= b[2] && y >= b[1] && y <= b[3]) {
        return pts.to_vec();
    }
    let mut poly = pts.to_vec();
    for edge in 0..4 {
        if poly.is_empty() {
            break;
        }
        let inside = |p: (f32, f32)| match edge {
            0 => p.0 >= b[0],
            1 => p.0 <= b[2],
            2 => p.1 >= b[1],
            _ => p.1 <= b[3],
        };
        let cross = |a: (f32, f32), c: (f32, f32)| -> (f32, f32) {
            let t = match edge {
                0 => (b[0] - a.0) / (c.0 - a.0),
                1 => (b[2] - a.0) / (c.0 - a.0),
                2 => (b[1] - a.1) / (c.1 - a.1),
                _ => (b[3] - a.1) / (c.1 - a.1),
            };
            let t = if t.is_finite() { t.clamp(0.0, 1.0) } else { 0.0 };
            (a.0 + (c.0 - a.0) * t, a.1 + (c.1 - a.1) * t)
        };
        let mut next = Vec::with_capacity(poly.len() + 4);
        let mut prev = poly.last().copied().unwrap_or((0.0, 0.0));
        for &p in &poly {
            match (inside(prev), inside(p)) {
                (true, true) => next.push(p),
                (true, false) => next.push(cross(prev, p)),
                (false, true) => {
                    next.push(cross(prev, p));
                    next.push(p);
                }
                (false, false) => {}
            }
            prev = p;
        }
        poly = next;
    }
    poly
}

/// A polyline clipped to a rectangle: the pieces inside it.
pub(crate) fn clip_line(pts: &[(f32, f32)], b: [f32; 4]) -> Vec<Vec<(f32, f32)>> {
    let mut out: Vec<Vec<(f32, f32)>> = Vec::new();
    let mut cur: Vec<(f32, f32)> = Vec::new();
    for w in pts.windows(2) {
        let (Some(&a), Some(&c)) = (w.first(), w.get(1)) else { continue };
        match clip_segment(a, c, b) {
            Some((p, q)) => {
                if cur.last().is_none_or(|l| (l.0 - p.0).abs() > 1e-3 || (l.1 - p.1).abs() > 1e-3) {
                    if cur.len() >= 2 {
                        out.push(std::mem::take(&mut cur));
                    }
                    cur.clear();
                    cur.push(p);
                }
                cur.push(q);
            }
            None => {
                if cur.len() >= 2 {
                    out.push(std::mem::take(&mut cur));
                }
                cur.clear();
            }
        }
    }
    if cur.len() >= 2 {
        out.push(cur);
    }
    out
}

/// A polyline clipped to a rectangle: the pieces inside it, each with how far along the line it
/// starts.
pub(crate) fn clip_line_along(pts: &[(f32, f32)], b: [f32; 4]) -> Vec<(Vec<(f32, f32)>, f32)> {
    let mut out: Vec<(Vec<(f32, f32)>, f32)> = Vec::new();
    let mut cur: Vec<(f32, f32)> = Vec::new();
    let mut start = 0.0;
    let mut along = 0.0f32;
    for w in pts.windows(2) {
        let (Some(&a), Some(&c)) = (w.first(), w.get(1)) else { continue };
        let len = (c.0 - a.0).hypot(c.1 - a.1);
        match clip_segment(a, c, b) {
            Some((p, q)) => {
                if cur.last().is_none_or(|l| (l.0 - p.0).abs() > 1e-3 || (l.1 - p.1).abs() > 1e-3) {
                    if cur.len() >= 2 {
                        out.push((std::mem::take(&mut cur), start));
                    }
                    cur.clear();
                    cur.push(p);
                    start = along + (p.0 - a.0).hypot(p.1 - a.1);
                }
                cur.push(q);
            }
            None => {
                if cur.len() >= 2 {
                    out.push((std::mem::take(&mut cur), start));
                }
                cur.clear();
            }
        }
        if len.is_finite() {
            along += len;
        }
    }
    if cur.len() >= 2 {
        out.push((cur, start));
    }
    out
}

/// Liang–Barsky.
fn clip_segment(a: (f32, f32), c: (f32, f32), b: [f32; 4]) -> Option<((f32, f32), (f32, f32))> {
    let (dx, dy) = (c.0 - a.0, c.1 - a.1);
    let (mut t0, mut t1) = (0.0f32, 1.0f32);
    for (p, q) in [(-dx, a.0 - b[0]), (dx, b[2] - a.0), (-dy, a.1 - b[1]), (dy, b[3] - a.1)] {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
        } else {
            let r = q / p;
            if p < 0.0 {
                t0 = t0.max(r);
            } else {
                t1 = t1.min(r);
            }
            if t0 > t1 {
                return None;
            }
        }
    }
    Some(((a.0 + t0 * dx, a.1 + t0 * dy), (a.0 + t1 * dx, a.1 + t1 * dy)))
}

/// Area of a ring in tile units (for the tests).
#[cfg(test)]
fn area(r: &[(f32, f32)]) -> f32 {
    let mut s = 0.0;
    for i in 0..r.len() {
        let (a, b) = (r[i], r[(i + 1) % r.len()]);
        s += a.0 * b.1 - b.0 * a.1;
    }
    (s / 2.0).abs()
}

#[cfg(test)]
pub(crate) mod tests {
    /// On a HiDPI display a raster source takes the next zoom's tiles while the view's fit the most
    /// a source draws, and goes back towards a logical pixel's zoom where they don't (#2390).
    #[test]
    fn sharp_raster_tiles_keep_to_the_tile_budget() {
        use super::{Frame, raster_zoom, template};
        // A zoom-10 logical pixel (152.9 m), at 2 device pixels a point.
        let logical = 2.0 * template::HALF_WORLD / (256.0 * 1024.0);
        let zoom_of = |w: f64, h: f64, ppp: f32, min: u8| {
            let frame = Frame { left: 0.0, top: h * logical, m_per_px: logical / f64::from(ppp), ppp };
            raster_zoom(&frame, &rustgis_geom::Extent::new(0.0, 0.0, w * logical, h * logical), 256, min, 22)
        };
        // A 1500 × 900 point view: 6 × 4 tiles of zoom 10, 12 × 7 of zoom 11.
        assert_eq!(zoom_of(1500.0, 900.0, 1.0, 0), 10);
        assert_eq!(zoom_of(1500.0, 900.0, 2.0, 0), 11);
        // A 6000 × 3400 point one: 47 × 27 of zoom 11 pass 400; zoom 10's fit.
        assert_eq!(zoom_of(6000.0, 3400.0, 2.0, 0), 10);
        // A source drawn from zoom 11 keeps it, its tiles nearest the view's centre, rather than
        // falling back to a zoom it has none of.
        assert_eq!(zoom_of(6000.0, 3400.0, 2.0, 11), 11);
    }

    #[test]
    fn a_source_name_says_when_it_is_shortened() {
        assert_eq!(super::source_name("satellite", 1), "satellite");
        assert_eq!(super::source_name(&"é".repeat(60), 2), "é".repeat(60));
        assert_eq!(super::source_name(&"é".repeat(61), 3), "é".repeat(60) + "… (3)");
        assert_eq!(super::source_name("a; b", 4), "a b… (4)");
        let long = "x".repeat(60);
        assert_ne!(super::source_name(&format!("{long}a"), 1), super::source_name(&format!("{long}b"), 2), "each is said");
    }

    /// A source of pictures with no tile in view says so; one of elevations or vector tiles, whose
    /// servers answer 404 for every empty tile, doesn't.
    #[test]
    fn only_a_picture_source_says_it_has_no_tile_in_view() {
        use crate::cache;
        let _turn = cache::turn();
        cache::set_fetcher(|_, done| done(Err("http status: 404".into())));
        // Only a status that says it isn't there is put down to that.
        assert!(super::none_on_the_server(410).contains("retired") && !super::none_on_the_server(400).contains("retired"));
        for kind in ["raster", "raster-dem", "vector"] {
            let doc = serde_json::json!({"version": 8, "layers": [],
                "sources": {"s": {"type": kind, "maxzoom": 0, "tiles": [format!("http://no-tile.example/{kind}/{{z}}/{{x}}/{{y}}")]}}});
            let style = crate::style::Style::parse(&doc).unwrap();
            let src = &style.sources.first().unwrap().1;
            let frame = world_frame();
            let ask = || {
                let (mut pending, mut error) = (false, None);
                let selected = super::tiles_in(src, &frame.extent(64, 64), None, &frame, 0.0, &mut pending, &mut error, None);
                assert_eq!(error, None, "{kind}: not a failure");
                (pending, selected.absent)
            };
            assert_eq!(ask(), (true, None), "{kind}: still on their way");
            cache::wait(std::time::Duration::from_secs(60));
            let said = (kind == "raster").then(|| super::none_on_the_server(404));
            assert_eq!(ask(), (false, said), "{kind}");
        }
    }

    #[test]
    fn refusal_counts_are_not_substring_duplicates() {
        let mut error = Some("12 tiles left out: refused".to_string());
        super::add_error(&mut error, "2 tiles left out: refused".into());
        assert_eq!(error.as_deref(), Some("12 tiles left out: refused; 2 tiles left out: refused"));
        let combined = error.unwrap();
        let mut error = Some("sprite left out".to_string());
        super::add_error(&mut error, combined.clone());
        super::add_error(&mut error, combined);
        assert_eq!(error.as_deref(), Some("sprite left out; 12 tiles left out: refused; 2 tiles left out: refused"));
    }

    #[test]
    fn a_relief_layer_rustgis_cant_colour_is_said_the_same_at_every_zoom() {
        let layer = |id: &str, extra: serde_json::Value| {
            let mut j = serde_json::json!({"id": id, "type": "color-relief", "source": "dem"});
            if let (Some(o), Some(e)) = (j.as_object_mut(), extra.as_object()) {
                o.extend(e.clone());
            }
            StyleLayer::parse(&j).unwrap()
        };
        let colour = |c: serde_json::Value| serde_json::json!({"paint": {"color-relief-color": c}});
        let ramp = colour(serde_json::json!(["interpolate", ["linear"], ["elevation"], 0, "#00f", 1000, "#fff"]));
        let on_zoom = colour(serde_json::json!(["interpolate", ["linear"], ["zoom"], 0, "#00f", 10, "#fff"]));
        let note = |layers: &[StyleLayer]| {
            let at = [0.0, 5.0, 8.4, 8.6, 9.0, 24.0].map(|z| relief_note(layers, z));
            assert!(at.iter().all(|n| n == &at[0]), "{at:?}");
            at[0].clone()
        };
        // A ramp on the height, or one colour, says nothing.
        assert_eq!(note(&[layer("a", ramp.clone()), layer("b", colour(serde_json::json!("#336699")))]), None);
        // Not on the height: one note naming each skipped layer.
        let said = note(&[layer("r0", on_zoom.clone()), layer("r1", ramp), layer("r2", on_zoom)]).unwrap();
        assert!(said.starts_with("2 color-relief layer(s) skipped where"), "{said}");
        assert!(said.ends_with(": r0, r2"), "{said}");
        // A colour that fails only from a zoom between whole ones, worked out from the zoom, or at
        // 24 past a larger maxzoom is said at every zoom...
        let late = |at: f64, max: f64| {
            let mut l = colour(serde_json::json!([
                "interpolate",
                ["linear"],
                ["elevation"],
                0,
                ["step", ["zoom"], "#00f", at, "nope"],
                1000,
                "#fff"
            ]));
            l["maxzoom"] = max.into();
            l
        };
        let odd = colour(serde_json::json!(["case", [">", ["*", ["zoom"], 3], 25.53], "nope", "#00f"]));
        for l in [late(8.5, 9.0), late(24.0, 30.0), odd] {
            assert!(note(&[layer("l", l.clone())]).is_some_and(|s| s.ends_with(": l")), "{l}");
        }
        // ...but not one shown only below that zoom, or hidden.
        assert_eq!(note(&[layer("l", late(8.0, 8.0))]), None);
        assert_eq!(
            note(&[layer("h", serde_json::json!({"layout": {"visibility": "none"}, "paint": {"color-relief-color": "nope"}}))]),
            None
        );
    }

    use super::*;

    #[test]
    fn skips_sprite_patterns() {
        let layer = |paint: serde_json::Value| {
            StyleLayer::parse(&serde_json::json!({"id": "a", "type": "fill", "source": "s", "source-layer": "l", "paint": paint})).unwrap()
        };
        let line =
            StyleLayer::parse(&serde_json::json!({"id": "l", "type": "line", "source": "s", "paint": {"line-pattern": "rail"}})).unwrap();
        assert!(!drawable(&line));
        let fill = layer(serde_json::json!({"fill-pattern": "pedestrian_polygon"}));
        assert!(drawable(&fill) && pattern(&fill) == Some("fill-pattern"));
        assert!(pattern(&layer(serde_json::json!({"fill-color": "#ccc"}))).is_none());
    }

    /// A one-layer tile ("l") holding `features`, as the item for tile 0/0/0.
    pub(crate) fn item(features: Vec<crate::mvt::Feature>) -> Item {
        let tile = crate::mvt::Tile { layers: vec![crate::mvt::Layer { name: "l".into(), extent: 4096, features }] };
        let at = TileId { z: 0, x: 0, y: 0 }.extent();
        Item { payload: Arc::new(Payload::Vector(tile)), at, z: 0, clip: at }
    }

    /// A sprite of two 4×4 images: red "red" and an SDF "dot".
    pub(crate) fn sheet() -> Sprite {
        let mut p = Pixmap::new(8, 4).unwrap();
        p.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
        let index = serde_json::json!({
            "red": {"x": 0, "y": 0, "width": 4, "height": 4, "pixelRatio": 1},
            "dot": {"x": 4, "y": 0, "width": 4, "height": 4, "pixelRatio": 1, "sdf": true}
        });
        Sprite::new(&index, p)
    }

    /// The whole world in a 64×64 pixmap.
    pub(crate) fn world_frame() -> Frame {
        let half = crate::template::HALF_WORLD;
        Frame { left: -half, top: half, m_per_px: 2.0 * half / 64.0, ppp: 1.0 }
    }

    #[test]
    fn fills_with_sprite_patterns() {
        let square = crate::mvt::Feature {
            id: None,
            kind: GeomKind::Polygon,
            geometry: vec![vec![[0.0, 0.0], [4096.0, 0.0], [4096.0, 4096.0], [0.0, 4096.0], [0.0, 0.0]]],
            props: Vec::new(),
        };
        let layer = StyleLayer::parse(
            &serde_json::json!({"id": "a", "type": "fill", "source": "s", "source-layer": "l", "paint": {"fill-pattern": "red"}}),
        )
        .unwrap();
        let mut pm = Pixmap::new(64, 64).unwrap();
        draw_vector(&mut pm, &item(vec![square.clone()]), &layer, &world_frame(), 0.0, Some(&sheet()), &[]);
        let px = pm.pixel(32, 32).unwrap();
        assert_eq!((px.red(), px.green(), px.alpha()), (255, 0, 255));
        // Without the sprite, or with an image it lacks, nothing is drawn (not black).
        let mut pm = Pixmap::new(64, 64).unwrap();
        draw_vector(&mut pm, &item(vec![square.clone()]), &layer, &world_frame(), 0.0, None, &[]);
        let missing = StyleLayer::parse(
            &serde_json::json!({"id": "a", "type": "fill", "source": "s", "source-layer": "l", "paint": {"fill-pattern": "nope"}}),
        )
        .unwrap();
        draw_vector(&mut pm, &item(vec![square.clone()]), &missing, &world_frame(), 0.0, Some(&sheet()), &[]);
        assert_eq!(pm.pixel(32, 32).unwrap().alpha(), 0);
        // A pattern chosen with `image`: the first the sprite has.
        let chosen = StyleLayer::parse(&serde_json::json!({"id": "a", "type": "fill", "source": "s", "source-layer": "l",
            "paint": {"fill-pattern": ["coalesce", ["image", "nope"], ["image", "red"]]}}))
        .unwrap();
        let mut pm = Pixmap::new(64, 64).unwrap();
        draw_vector(&mut pm, &item(vec![square]), &chosen, &world_frame(), 0.0, Some(&sheet()), &[]);
        let px = pm.pixel(32, 32).unwrap();
        assert_eq!((px.red(), px.green(), px.alpha()), (255, 0, 255));
    }

    #[test]
    fn sprite_notes_say_what_each_density_loses() {
        // Only the 1× sprites failed.
        let note = |hi: bool, what: &str| (!hi).then(|| what.to_owned());
        // A drawing at high density takes all from `@2x`: nothing lost.
        assert!(sprite_notes(true, true, true, true, note).is_empty());
        // A mesh at high density: its icons from `@2x`, its patterns from 1×.
        assert_eq!(sprite_notes(true, true, true, false, note), ["patterns"]);
        // At 1×, both, in one line.
        assert_eq!(sprite_notes(true, true, false, false, note), ["icons and patterns"]);
        assert_eq!(sprite_notes(true, false, false, false, note), ["icons"]);
        assert_eq!(sprite_notes(false, true, false, false, note), ["patterns"]);
        // Nothing shown that needs them: nothing to say, however they fared.
        assert!(sprite_notes(false, false, false, false, note).is_empty());
        // Each density failing: a line each.
        assert_eq!(sprite_notes(true, true, true, false, |_, what| Some(what.to_owned())), ["icons", "patterns"]);
    }

    #[test]
    fn fills_with_a_pattern_of_a_named_sprite() {
        let picture = |c: tiny_skia::Color| {
            let mut p = Pixmap::new(4, 4).unwrap();
            p.fill(c);
            p
        };
        let at = serde_json::json!({"x": 0, "y": 0, "width": 4, "height": 4});
        let (red, green) = (tiny_skia::Color::from_rgba8(255, 0, 0, 255), tiny_skia::Color::from_rgba8(0, 255, 0, 255));
        // Two sprites with an image of the same name: the id picks.
        let sprites = crate::sprite::Sprite::of(vec![
            ("base", serde_json::json!({"dots": at}), picture(red)),
            ("nautical", serde_json::json!({"dots": at}), picture(green)),
        ]);
        let square = crate::mvt::Feature {
            id: None,
            kind: GeomKind::Polygon,
            geometry: vec![vec![[0.0, 0.0], [4096.0, 0.0], [4096.0, 4096.0], [0.0, 4096.0], [0.0, 0.0]]],
            props: Vec::new(),
        };
        let layer = StyleLayer::parse(&serde_json::json!({"id": "a", "type": "fill", "source": "s", "source-layer": "l",
            "paint": {"fill-pattern": ["image", "nautical:dots"]}}))
        .unwrap();
        let mut pm = Pixmap::new(64, 64).unwrap();
        draw_vector(&mut pm, &item(vec![square]), &layer, &world_frame(), 0.0, Some(&sprites), &[]);
        let px = pm.pixel(32, 32).unwrap();
        assert_eq!((px.red(), px.green(), px.alpha()), (0, 255, 255));
    }

    /// A one-feature MVT layer with one string property, `name`.
    fn mvt_layer(name: &str, kind: GeomKind, pts: &[[f32; 2]], value: &str) -> crate::mvt::Layer {
        let geometry = match kind {
            GeomKind::Point => pts.iter().map(|p| vec![*p]).collect(),
            _ => vec![pts.to_vec()],
        };
        let props = vec![("name".to_string(), crate::mvt::Value::String(value.into()))];
        crate::mvt::Layer { name: name.into(), extent: 4096, features: vec![crate::mvt::Feature { id: Some(7), kind, geometry, props }] }
    }

    #[test]
    fn picks_the_vector_tile_features_under_a_point() {
        let _turn = crate::cache::turn();
        let tile = crate::mvt::encode(&crate::mvt::Tile {
            layers: vec![
                mvt_layer("parks", GeomKind::Polygon, &[[1024.0, 1024.0], [3072.0, 1024.0], [3072.0, 3072.0], [1024.0, 3072.0]], "Central"),
                mvt_layer("roads", GeomKind::LineString, &[[0.0, 500.0], [4096.0, 500.0]], "Main Street"),
                mvt_layer("pois", GeomKind::Point, &[[3500.0, 3500.0]], "Cafe"),
                // Two unnamed squares alike in every property, one over the other.
                crate::mvt::Layer {
                    name: "plots".into(),
                    extent: 4096,
                    features: vec![
                        crate::mvt::Feature {
                            id: None,
                            kind: GeomKind::Polygon,
                            geometry: vec![vec![[200.0, 2500.0], [800.0, 2500.0], [800.0, 3100.0], [200.0, 3100.0], [200.0, 2500.0]]],
                            props: Vec::new(),
                        };
                        2
                    ],
                },
            ],
        });
        let dir = std::env::temp_dir().join(format!("rustgis-pick-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("pick.pmtiles");
        let meta = r#"{"vector_layers":[{"id":"parks"},{"id":"roads"},{"id":"pois"},{"id":"plots"}]}"#;
        std::fs::write(&path, crate::pmtiles::tests::archive(&[(0, 0, 0, tile)], 1, false, meta)).unwrap();
        let spec = Spec {
            kind: crate::source::Kind::PmTiles,
            url: path.display().to_string(),
            subdomains: Vec::new(),
            min_zoom: 0,
            max_zoom: 14,
            tile_size: 512,
            tms: false,
            attribution: String::new(),
            layers: Vec::new(),
            style_layers: String::new(),
            hidden_layers: Vec::new(),
            nearest: false,
        };
        // Zoom 0: one tile over the world, 4096 units across it.
        let half = 20_037_508.342_789_244;
        let at = |u: f64, v: f64| (-half + u / 4096.0 * 2.0 * half, half - v / 4096.0 * 2.0 * half);
        let m_per_px = 2.0 * half / 256.0;
        let names = |(x, y): (f64, f64)| -> Vec<String> {
            // The archive and its tile arrive in the background.
            for _ in 0..500 {
                let got = pick(&spec, x, y, m_per_px, 3.0, 10);
                if !got.features.is_empty() {
                    assert!(got.errors.is_empty(), "{got:?}");
                    return got.features.iter().map(|p| format!("{}:{:?}", p.source_layer, p.props.first().map(|v| &v.1))).collect();
                }
                std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: legacy polling for vector tile picks
            }
            Vec::new()
        };
        assert_eq!(names(at(2048.0, 2048.0)), vec![r#"parks:Some(String("Central"))"#]);
        assert_eq!(names(at(200.0, 505.0)), vec![r#"roads:Some(String("Main Street"))"#]);
        assert_eq!(names(at(3510.0, 3495.0)), vec![r#"pois:Some(String("Cafe"))"#]);
        // Alike, but two features: both.
        assert_eq!(names(at(500.0, 2800.0)), vec!["plots:None", "plots:None"]);
        // On the park's edge, from outside: within the tolerance. Farther: nothing (the tile is in).
        assert_eq!(names(at(1024.0 - 40.0, 2048.0)).len(), 1);
        let (x, y) = at(100.0, 3900.0);
        let empty = pick(&spec, x, y, m_per_px, 3.0, 10);
        assert!(empty.features.is_empty() && empty.errors.is_empty(), "{empty:?}");
        let (x, y) = at(1024.0 - 80.0, 2048.0);
        let empty = pick(&spec, x, y, m_per_px, 3.0, 10);
        assert!(empty.features.is_empty() && empty.errors.is_empty(), "{empty:?}");
        // The same loaded tile, with an edited fill, stroke and point. Check pixels
        // and the reach of identify, including a transparent stroke and a hollow circle.
        let painted = Spec {
            style_layers: r##"[
                {"id":"p","type":"fill","source-layer":"parks","paint":{"fill-color":"#ff0000","fill-opacity":0.5}},
                {"id":"r","type":"line","source-layer":"roads","paint":{"line-color":"#00ff00","line-width":12,"line-opacity":0}},
                {"id":"c","type":"circle","source-layer":"pois","paint":{"circle-color":"transparent","circle-radius":9,"circle-stroke-width":6,"circle-stroke-color":"#0000ff"}}
            ]"##.into(),
            ..spec.clone()
        };
        let mut image = Pixmap::new(256, 256).unwrap();
        let frame = Frame { left: -half, top: half, m_per_px, ppp: 1.0 };
        let drawn = draw(&mut image, &painted, 1.0, &frame, false);
        assert!(drawn.error.is_none(), "{:?}", drawn.error);
        let park = image.pixel(128, 128).unwrap();
        assert!((127..=128).contains(&park.alpha()) && park.red() == park.alpha());
        assert_eq!(image.pixel(128, 31).unwrap().alpha(), 0);
        assert_eq!(image.pixel(218, 218).unwrap().alpha(), 0);
        assert_eq!(image.pixel(229, 218).unwrap().blue(), 255);
        for (u, v, count) in [(2048.0, 2048.0, 1), (200.0, 500.0, 0), (3500.0, 3500.0, 0), (3676.0, 3500.0, 1)] {
            let (x, y) = at(u, v);
            assert_eq!(pick(&painted, x, y, m_per_px, 0.1, 10).features.len(), count, "{u}, {v}");
        }
        // Large circles and wide lines are as large at any pixels per point, so identify finds
        // the ring where it is drawn.
        let large = Spec {
            style_layers: r##"[{"id":"c","type":"circle","source-layer":"pois","paint":{"circle-color":"transparent","circle-radius":200,"circle-stroke-width":8,"circle-stroke-color":"#0000ff"}}]"##.into(),
            ..spec.clone()
        };
        let mut image = Pixmap::new(512, 512).unwrap();
        let frame = Frame { left: -half, top: half, m_per_px: m_per_px / 2.0, ppp: 2.0 };
        assert!(draw(&mut image, &large, 1.0, &frame, false).error.is_none());
        // The point is at (218.75, 218.75) points; 200 to its left the ring, 128 away nothing.
        for (left, ring) in [(200.0, true), (128.0, false), (0.0, false)] {
            let (px, py) = (((218.75 - left) * 2.0) as u32, 437);
            assert_eq!(image.pixel(px, py).unwrap().alpha() > 0, ring, "{left}");
            let (x, y) = at((218.75 - left) * 16.0, 3500.0);
            assert_eq!(pick(&large, x, y, m_per_px, 1.0, 10).features.len(), usize::from(ring), "{left}");
        }
        // What a style doesn't draw isn't picked: a label with no text, a line drawn with a pattern.
        let styled = Spec {
            style_layers: r#"[{"id": "l", "type": "symbol", "source": "x", "source-layer": "pois", "layout": {"text-field": "{missing}"}},
                {"id": "r", "type": "line", "source": "x", "source-layer": "roads", "paint": {"line-pattern": "dots"}},
                {"id": "p", "type": "fill", "source": "x", "source-layer": "plots", "paint": {"fill-color": "green"}}]"#
                .into(),
            ..spec.clone()
        };
        // (The style is read: its fill is picked.)
        let (x, y) = at(500.0, 2800.0);
        let mut got = Vec::new();
        for _ in 0..500 {
            got = pick(&styled, x, y, m_per_px, 3.0, 10).features;
            if !got.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: legacy polling for vector tile picks
        }
        assert_eq!(got.len(), 2);
        for (u, v) in [(3510.0, 3495.0), (200.0, 505.0)] {
            let (x, y) = at(u, v);
            for _ in 0..50 {
                assert!(pick(&styled, x, y, m_per_px, 3.0, 10).features.is_empty());
                std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: legacy delay while asserting hidden features stay unpickable
            }
        }
        // A hidden source layer is left out of the style: not picked, the others still are. Other
        // tests running at once may clear the cache, so wait for the archive to be read again.
        let mut layers = None;
        for _ in 0..500 {
            layers = crate::source::source_layers(spec.kind, &spec.url);
            if layers.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: legacy polling for tile source layers
        }
        assert_eq!(layers.unwrap(), ["parks", "roads", "pois", "plots"]);
        let without_roads = Spec { hidden_layers: vec!["roads".into()], ..spec.clone() };
        let (x, y) = at(2048.0, 2048.0);
        let mut park = Vec::new();
        for _ in 0..500 {
            park = pick(&without_roads, x, y, m_per_px, 3.0, 10).features;
            if !park.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: legacy polling for park features
        }
        assert_eq!(park.len(), 1, "the park is still there");
        let (x, y) = at(200.0, 505.0);
        assert!(pick(&without_roads, x, y, m_per_px, 3.0, 10).features.is_empty(), "the road isn't");
        // An own style's layers too.
        let (x, y) = at(500.0, 2800.0);
        assert_eq!(pick(&Spec { hidden_layers: vec!["roads".into()], ..styled.clone() }, x, y, m_per_px, 3.0, 10).features.len(), 2);
        assert!(pick(&Spec { hidden_layers: vec!["plots".into()], ..styled.clone() }, x, y, m_per_px, 3.0, 10).features.is_empty());
        // Hostile scales and points pick nothing.
        for (x, y, m) in [(f64::NAN, 0.0, m_per_px), (0.0, 0.0, 0.0), (0.0, 0.0, f64::INFINITY)] {
            let p = pick(&spec, x, y, m, 3.0, 10);
            assert!(p.features.is_empty() && p.errors.is_empty(), "{p:?}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn picks_a_feature_across_a_tile_edge() {
        let _turn = crate::cache::turn();
        // Zoom 1: a point at the right edge of the western tile (1/0/0); the click is just over
        // the edge, in the eastern one (1/1/0).
        let tile = crate::mvt::encode(&crate::mvt::Tile { layers: vec![mvt_layer("pois", GeomKind::Point, &[[4094.0, 2048.0]], "Edge")] });
        let new = crate::pmtiles::NewArchive {
            tile_type: crate::pmtiles::TileType::Mvt,
            gzipped_tiles: false,
            bounds: [-180.0, -85.0, 180.0, 85.0],
            metadata: serde_json::json!({"vector_layers": [{"id": "pois"}]}),
        };
        let tiles = vec![(1, 0, 0, tile), (1, 1, 0, crate::mvt::encode(&crate::mvt::Tile::default()))];
        let dir = std::env::temp_dir().join(format!("rustgis-pick-edge-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("edge.pmtiles");
        std::fs::write(&path, crate::pmtiles::write(tiles, &new).unwrap()).unwrap();
        let spec = Spec {
            kind: crate::source::Kind::PmTiles,
            url: path.display().to_string(),
            subdomains: Vec::new(),
            min_zoom: 0,
            max_zoom: 14,
            tile_size: 512,
            tms: false,
            attribution: String::new(),
            layers: Vec::new(),
            style_layers: String::new(),
            hidden_layers: Vec::new(),
            nearest: false,
        };
        let half = 20_037_508.342_789_244;
        // Just inside zoom 1 (the archive has no other).
        let m_per_px = half / 512.0 * 0.9;
        // 4094 of 4096 units: under a pixel west of the edge at this scale; the click a pixel east of it.
        let (x, y) = (m_per_px, half / 2.0);
        let mut got = Vec::new();
        for _ in 0..500 {
            got = pick(&spec, x, y, m_per_px, 3.0, 10).features;
            if !got.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: legacy polling for cross-tile feature picks
        }
        assert_eq!(got.iter().map(|p| p.source_layer.as_str()).collect::<Vec<_>>(), vec!["pois"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn pick_reports_unreadable_tiles() {
        let _turn = crate::cache::turn();
        let half = 20_037_508.342_789_244;
        let m_per_px = 2.0 * half / 256.0;
        let dir = std::env::temp_dir().join(format!("rustgis-pick-err-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let bad = dir.join("bad.pmtiles");
        let meta = r#"{"vector_layers":[{"id":"pts"}]}"#;
        // 64 bytes that are not a valid protobuf vector tile: decodes as "malformed field key".
        std::fs::write(&bad, crate::pmtiles::tests::archive(&[(0, 0, 0, vec![0u8; 64])], 1, false, meta)).unwrap();
        let make_spec = |kind, url: String, layers: Vec<String>| Spec {
            kind,
            url,
            subdomains: Vec::new(),
            min_zoom: 0,
            max_zoom: 14,
            tile_size: 512,
            tms: false,
            attribution: String::new(),
            layers,
            style_layers: String::new(),
            hidden_layers: Vec::new(),
            nearest: false,
        };
        let bad_spec = make_spec(crate::source::Kind::PmTiles, bad.display().to_string(), Vec::new());
        let mut got = Picks::default();
        for _ in 0..500 {
            got = pick(&bad_spec, 0.0, 0.0, m_per_px, 10.0, 10);
            if !got.errors.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: archive and tile load on background threads
        }
        assert!(got.features.is_empty(), "{got:?}");
        assert_eq!(got.errors, vec![TileFailure { count: 1, reason: "malformed field key".into() }]);

        // An archive that fails to resolve reports the error instead of an empty list.
        let missing_spec = make_spec(crate::source::Kind::PmTiles, dir.join("missing.pmtiles").display().to_string(), Vec::new());
        let mut missing = Picks::default();
        for _ in 0..500 {
            missing = pick(&missing_spec, 0.0, 0.0, m_per_px, 10.0, 10);
            if !missing.errors.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: archive header failure settles on background thread
        }
        assert!(missing.features.is_empty() && missing.errors.len() == 1 && missing.errors[0].count == 0, "{missing:?}");

        // A pending vector tile reports no error.
        let held: Arc<std::sync::Mutex<Vec<Box<dyn FnOnce(Result<Vec<u8>, String>) + Send>>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
        let held_cb = Arc::clone(&held);
        crate::cache::set_fetcher(move |_, done| {
            held_cb.lock().unwrap().push(done);
        });
        let pending_spec =
            make_spec(crate::source::Kind::Vector, "https://pick-pending.example/{z}/{x}/{y}.pbf".into(), vec!["pts".into()]);
        let pending = pick(&pending_spec, 0.0, 0.0, m_per_px, 10.0, 10);
        assert!(pending.features.is_empty() && pending.errors.is_empty(), "{pending:?}");
        for done in held.lock().unwrap().drain(..) {
            done(Err("http status: 404".into()));
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Once `pick` reaches `limit` on an upper source of a multi-source Style, it still checks the
    /// remaining eligible vector sources for read errors without collecting more features, and
    /// deduplicates failure reasons while summing their tile counts.
    #[test]
    fn pick_collects_errors_from_lower_sources_after_reaching_limit() {
        let _turn = cache::turn();
        cache::clear();
        let limit = 10;
        let upper_tile = crate::mvt::encode(&crate::mvt::Tile {
            layers: vec![crate::mvt::Layer {
                name: "pts".into(),
                extent: 4096,
                features: (0..limit)
                    .map(|i| crate::mvt::Feature {
                        id: Some(i as u64 + 1),
                        kind: GeomKind::Point,
                        geometry: vec![vec![[2048.0, 2048.0]]],
                        props: vec![("n".into(), crate::mvt::Value::Number(i as f64))],
                    })
                    .collect(),
            }],
        });
        let upper_bytes = Arc::new(upper_tile);
        let upper_for_fetch = Arc::clone(&upper_bytes);
        cache::set_fetcher(move |url, done| {
            if url == "https://pick-limit-errors.example/style.json" {
                done(Ok(serde_json::json!({
                    "version": 8,
                    "sources": {
                        "lower": {"type": "vector", "tiles": ["https://pick-lower.example/{z}/{x}/{y}.pbf"], "maxzoom": 0},
                        "upper": {"type": "vector", "tiles": ["https://pick-upper.example/{z}/{x}/{y}.pbf"], "maxzoom": 0}
                    },
                    "layers": [
                        {"id": "low", "type": "circle", "source": "lower", "source-layer": "pts", "paint": {"circle-color": "#00f", "circle-radius": 5}},
                        {"id": "up", "type": "circle", "source": "upper", "source-layer": "pts", "paint": {"circle-color": "#f00", "circle-radius": 5}}
                    ]
                })
                .to_string()
                .into_bytes()));
            } else if url == "https://pick-dedup-errors.example/style.json" {
                done(Ok(serde_json::json!({
                    "version": 8,
                    "sources": {
                        "err500": {"type": "vector", "tiles": ["https://pick-err500.example/{z}/{x}/{y}.pbf"], "maxzoom": 0},
                        "bad2": {"type": "vector", "tiles": ["https://pick-bad2.example/{z}/{x}/{y}.pbf"], "maxzoom": 0},
                        "bad1": {"type": "vector", "tiles": ["https://pick-bad1.example/{z}/{x}/{y}.pbf"], "maxzoom": 0}
                    },
                    "layers": [
                        {"id": "e", "type": "circle", "source": "err500", "source-layer": "pts", "paint": {"circle-color": "#00f", "circle-radius": 5}},
                        {"id": "b2", "type": "circle", "source": "bad2", "source-layer": "pts", "paint": {"circle-color": "#0f0", "circle-radius": 5}},
                        {"id": "b1", "type": "circle", "source": "bad1", "source-layer": "pts", "paint": {"circle-color": "#f00", "circle-radius": 5}}
                    ]
                })
                .to_string()
                .into_bytes()));
            } else if url == "https://pick-upper.example/0/0/0.pbf" {
                done(Ok((*upper_for_fetch).clone()));
            } else if url == "https://pick-lower.example/0/0/0.pbf"
                || url == "https://pick-bad1.example/0/0/0.pbf"
                || url == "https://pick-bad2.example/0/0/0.pbf"
            {
                done(Ok(vec![0u8; 64]));
            } else if url == "https://pick-err500.example/0/0/0.pbf" {
                done(Err("http status: 500".into()));
            } else {
                done(Err("http status: 404".into()));
            }
        });
        let half = crate::template::HALF_WORLD;
        let m_per_px = 2.0 * half / 256.0;
        let spec = test_spec(crate::source::Kind::Style, "https://pick-limit-errors.example/style.json");
        let _ = pick(&spec, 0.0, 0.0, m_per_px, 10.0, limit);
        cache::wait(std::time::Duration::from_secs(5));
        let _ = pick(&spec, 0.0, 0.0, m_per_px, 10.0, limit);
        cache::wait(std::time::Duration::from_secs(5));
        let got = pick(&spec, 0.0, 0.0, m_per_px, 10.0, limit);
        assert_eq!(got.features.len(), limit, "{got:?}");
        assert_eq!(got.errors, vec![TileFailure { count: 1, reason: "malformed field key".into() }]);
        // Strict cap when upper has more points than limit, and zero-limit error-only probe.
        let capped = pick(&spec, 0.0, 0.0, m_per_px, 10.0, 5);
        assert_eq!(capped.features.len(), 5, "{capped:?}");
        assert_eq!(capped.errors, vec![TileFailure { count: 1, reason: "malformed field key".into() }]);
        let zero = pick(&spec, 0.0, 0.0, m_per_px, 10.0, 0);
        assert!(zero.features.is_empty(), "{zero:?}");
        assert_eq!(zero.errors, vec![TileFailure { count: 1, reason: "malformed field key".into() }]);

        // Multiple failing sources: identical reasons merge their counts, distinct reasons stay in order.
        let dedup_spec = test_spec(crate::source::Kind::Style, "https://pick-dedup-errors.example/style.json");
        let _ = pick(&dedup_spec, 0.0, 0.0, m_per_px, 10.0, limit);
        cache::wait(std::time::Duration::from_secs(5));
        let _ = pick(&dedup_spec, 0.0, 0.0, m_per_px, 10.0, limit);
        cache::wait(std::time::Duration::from_secs(5));
        let dedup = pick(&dedup_spec, 0.0, 0.0, m_per_px, 10.0, limit);
        assert!(dedup.features.is_empty(), "{dedup:?}");
        assert_eq!(
            dedup.errors,
            vec![
                TileFailure { count: 2, reason: "malformed field key".into() },
                TileFailure { count: 1, reason: "http status: 500".into() },
            ]
        );
        cache::clear();
    }

    /// Zero-tolerance `pick` on a tile boundary still reads and reports the tile owning that
    /// boundary coordinate, while rendering (`tiles_in`) keeps its strict edge exclusion.
    #[test]
    fn pick_zero_tolerance_on_tile_boundary_reports_unreadable_tile() {
        let _turn = cache::turn();
        cache::clear();
        cache::set_fetcher(move |url, done| {
            if url == "https://pick-edge.example/1/1/0.pbf" {
                done(Ok(vec![0u8; 64]));
            } else {
                done(Err("http status: 404".into()));
            }
        });
        let half = crate::template::HALF_WORLD;
        let m_per_px = half / 512.0 * 0.9;
        let spec = Spec {
            kind: crate::source::Kind::Vector,
            url: "https://pick-edge.example/{z}/{x}/{y}.pbf".into(),
            subdomains: Vec::new(),
            min_zoom: 1,
            max_zoom: 1,
            tile_size: 512,
            tms: false,
            attribution: String::new(),
            layers: vec!["pts".into()],
            style_layers: String::new(),
            hidden_layers: Vec::new(),
            nearest: false,
        };
        let y = half / 2.0;
        let _ = pick(&spec, 0.0, y, m_per_px, 0.0, 10);
        cache::wait(std::time::Duration::from_secs(5));
        let got = pick(&spec, 0.0, y, m_per_px, 0.0, 10);
        assert!(got.features.is_empty(), "{got:?}");
        assert_eq!(got.errors, vec![TileFailure { count: 1, reason: "malformed field key".into() }]);

        // Rendering (`tiles_in`) still excludes a tile that only touches the view edge.
        let src = Source::Vector {
            tiles: vec!["https://pick-edge.example/{z}/{x}/{y}.pbf".into()],
            options: crate::style::SourceOptions::default(),
            from: None,
            url: None,
            min_zoom: 1,
            max_zoom: 1,
            attribution: String::new(),
        };
        let frame = Frame { left: -half, top: half, m_per_px, ppp: 1.0 };
        let west_only = Extent::new(-half, 0.0, 0.0, half);
        let mut pending = false;
        let mut err = None;
        let sel = tiles_in(&src, &west_only, None, &frame, 1.0, &mut pending, &mut err, None);
        assert!(sel.failures.is_empty(), "edge-touching east tile must stay excluded from rendering: {:?}", sel.failures);

        // Two failing tiles with different reasons in one source keep their own per-reason counts
        // instead of attributing both tiles to the first failure reason.
        cache::clear();
        cache::set_fetcher(move |url, done| {
            if url == "https://pick-mixed.example/1/0/0.pbf" {
                done(Ok(vec![0u8; 64]));
            } else if url == "https://pick-mixed.example/1/1/0.pbf" {
                done(Err("http status: 500".into()));
            } else {
                done(Err("http status: 404".into()));
            }
        });
        let mixed_spec = Spec { url: "https://pick-mixed.example/{z}/{x}/{y}.pbf".into(), ..spec };
        let _ = pick(&mixed_spec, 0.0, y, m_per_px, 10.0, 10);
        cache::wait(std::time::Duration::from_secs(5));
        let mixed = pick(&mixed_spec, 0.0, y, m_per_px, 10.0, 10);
        assert!(mixed.features.is_empty(), "{mixed:?}");
        assert_eq!(mixed.errors.len(), 2, "{mixed:?}");
        assert!(mixed.errors.contains(&TileFailure { count: 1, reason: "malformed field key".into() }), "{mixed:?}");
        assert!(mixed.errors.contains(&TileFailure { count: 1, reason: "http status: 500".into() }), "{mixed:?}");
        cache::clear();
    }

    #[test]
    fn bounded_shape_widths_keep_their_conservative_reach() {
        for (radius, expected) in [
            (serde_json::json!(["min", 2, ["get", "radius"]]), 16.0),
            (serde_json::json!(["max", 0, ["min", 30, ["get", "radius"]]]), 30.0),
            (serde_json::json!(["case", ["has", "radius"], 30, 40]), 40.0),
            (serde_json::json!(["step", ["get", "radius"], 20, 10, 30]), 30.0),
            (serde_json::json!(["interpolate", ["linear"], ["get", "radius"], 0, 20, 100, 30]), 512.0),
            (serde_json::json!(["get", "radius"]), 512.0),
            // NaN is ignored by min: it must not masquerade as a finite cap on the other input.
            (serde_json::json!(["min", ["sqrt", -1], ["get", "radius"]]), 512.0),
        ] {
            let layer = StyleLayer::parse(&serde_json::json!({"id":"p", "type":"circle", "paint":{"circle-radius":radius}})).unwrap();
            assert_eq!(overhang(&layer, 4.0), expected);
            for value in [
                None,
                Some(crate::mvt::Value::Number(-1.0)),
                Some(crate::mvt::Value::Number(500.0)),
                Some(crate::mvt::Value::String("invalid".into())),
            ] {
                let props = value.map(|v| vec![("radius".into(), v)]).unwrap_or_default();
                let f = FeatureCtx { props: &props, ..FeatureCtx::zoom_only(4.0) };
                assert!(overhang(&layer, 4.0) >= layer.circle_radius(&f).min(512.0));
            }
        }
        let line = StyleLayer::parse(&serde_json::json!({"id":"r", "type":"line", "paint":{"line-width":["min", 20, ["get","width"]]},
            "layout":{"line-join":["case", ["has","width"], "miter", "round"]}}))
        .unwrap();
        assert_eq!(overhang(&line, 4.0), 40.0, "a feature may choose a mitred corner");
    }

    #[test]
    fn large_shape_caps_keep_the_full_margin() {
        for (kind, paint) in [
            ("line", serde_json::json!({"line-width":["min",3e38,["get","width"]]})),
            (
                "circle",
                serde_json::json!({"circle-radius":["min",3e38,["get","radius"]],"circle-stroke-width":["min",3e38,["get","stroke"]]}),
            ),
        ] {
            let layer = StyleLayer::parse(&serde_json::json!({"id":"p","type":kind,"paint":paint})).unwrap();
            assert_eq!(overhang(&layer, 4.0), 512.0, "combining large caps must not shrink the margin");
        }
    }

    #[test]
    fn interpolated_width_caps_do_not_hide_nonfinite_outputs() {
        let stop = serde_json::json!(["min", 2, ["/", -1, ["get", "zero"]]]);
        let radius = serde_json::json!(["min", ["interpolate", ["linear"], ["get", "t"], 0, stop, 1, stop], ["get", "radius"]]);
        let layer = StyleLayer::parse(&serde_json::json!({"id":"p","type":"circle","paint":{"circle-radius":radius}})).unwrap();
        let props = vec![
            ("zero".into(), crate::mvt::Value::Number(0.0)),
            ("t".into(), crate::mvt::Value::Number(0.5)),
            ("radius".into(), crate::mvt::Value::Number(100.0)),
        ];
        let f = FeatureCtx { props: &props, ..FeatureCtx::zoom_only(4.0) };
        assert_eq!(layer.circle_radius(&f), 100.0, "min ignores the interpolated NaN");
        assert!(overhang(&layer, 4.0) >= layer.circle_radius(&f), "the inferred cap must contain the actual painted radius");
        let radius = serde_json::json!(["interpolate", ["linear"], ["get", "t"], -2e18, -2e18, 0, 150]);
        let layer = StyleLayer::parse(&serde_json::json!({"id":"p","type":"circle","paint":{"circle-radius":radius}})).unwrap();
        let props = vec![("t".into(), crate::mvt::Value::Number(-1.0))];
        let f = FeatureCtx { props: &props, ..FeatureCtx::zoom_only(4.0) };
        assert_eq!(layer.circle_radius(&f), 256.0, "finite interpolation may lose precision through cancellation");
        assert!(overhang(&layer, 4.0) >= layer.circle_radius(&f), "finite stop values alone do not prove a conservative cap");
    }

    #[test]
    fn wide_lines_reach_in_from_past_the_pixmap() {
        // The top-left 64 pixels of a tile drawn 256 across; a road 120 points wide runs 100
        // pixels down, its edge 40 pixels down: in the pixmap, though its line isn't.
        let road = crate::mvt::Feature {
            id: None,
            kind: GeomKind::LineString,
            geometry: vec![vec![[0.0, 1600.0], [4096.0, 1600.0]]],
            props: Vec::new(),
        };
        let layer = StyleLayer::parse(&serde_json::json!({"id": "r", "type": "line", "source": "s", "source-layer": "l",
            "layout": {"line-join": "round"}, "paint": {"line-color": "#f00", "line-width": 120}}))
        .unwrap();
        assert_eq!(overhang(&layer, 0.0), 90.0);
        let it = item(vec![road]);
        let half = crate::template::HALF_WORLD;
        let frame = Frame { left: -half, top: half, m_per_px: 2.0 * half / 256.0, ppp: 1.0 };
        let mut pm = Pixmap::new(64, 64).unwrap();
        let mut boxes = HashMap::new();
        let b = boxes_of(&mut boxes, &it, &layer);
        draw_vector(&mut pm, &it, &layer, &frame, 0.0, None, &b);
        assert_eq!(pm.pixel(32, 60).unwrap().red(), 255);
        assert_eq!(pm.pixel(32, 30).unwrap().alpha(), 0);
    }

    #[test]
    fn dashed_lines_know_how_far_along_they_are_cut() {
        // In at 10 along, out, and in again at 30 along the line.
        let pieces = clip_line_along(&[(-10.0, 5.0), (5.0, 5.0), (5.0, 15.0), (5.0, 25.0), (5.0, 0.0)], [0.0, 0.0, 10.0, 10.0]);
        let near = |a: &[(f32, f32)], b: &[(f32, f32)]| {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| (a.0 - b.0).abs() + (a.1 - b.1).abs() < 1e-3)
        };
        assert_eq!(pieces.len(), 2);
        assert!(near(&pieces[0].0, &[(0.0, 5.0), (5.0, 5.0), (5.0, 10.0)]) && (pieces[0].1 - 10.0).abs() < 1e-3, "{pieces:?}");
        assert!(near(&pieces[1].0, &[(5.0, 10.0), (5.0, 0.0)]) && (pieces[1].1 - 50.0).abs() < 1e-3, "{pieces:?}");
        assert!(clip_line_along(&[(f32::NAN, 0.0), (1.0, 1.0)], [0.0, 0.0, 10.0, 10.0]).len() <= 1);
    }

    #[test]
    fn a_picture_drawn_larger_is_blended_unless_asked_for_its_pixels() {
        // Two pixels, black and white, drawn 16 times their size.
        let mut img = Pixmap::new(2, 1).unwrap();
        img.pixels_mut()[0] = tiny_skia::ColorU8::from_rgba(0, 0, 0, 255).premultiply();
        img.pixels_mut()[1] = tiny_skia::ColorU8::from_rgba(255, 255, 255, 255).premultiply();
        let id = TileId { z: 0, x: 0, y: 0 };
        let it = Item { payload: Arc::new(Payload::Image(img)), at: id.extent(), z: 0, clip: id.extent() };
        let half = crate::template::HALF_WORLD;
        let frame = Frame { left: -half, top: half, m_per_px: 2.0 * half / 32.0, ppp: 1.0 };
        // Each pixel's shades along the middle row: two, or a ramp between them.
        let shades = |nearest: bool| {
            let mut pm = Pixmap::new(32, 16).unwrap();
            draw_raster(&mut pm, &it, &frame, 1.0, nearest);
            let row: std::collections::BTreeSet<u8> = (0..32).filter_map(|x| pm.pixel(x, 8)).map(|p| p.red()).collect();
            row.len()
        };
        assert_eq!(shades(true), 2);
        assert!(shades(false) > 2);
    }

    #[test]
    fn copies_pictures_as_a_pattern_draws_them() {
        let mut img = Pixmap::new(8, 8).unwrap();
        for (i, p) in img.pixels_mut().iter_mut().enumerate() {
            let a = [255, 128, 0, 40][i % 4];
            *p = tiny_skia::ColorU8::from_rgba((i * 7 % 256) as u8, 90, 200, a).premultiply();
        }
        let it = Item {
            payload: Arc::new(Payload::Image(img.clone())),
            at: TileId { z: 0, x: 0, y: 0 }.extent(),
            z: 0,
            clip: TileId { z: 0, x: 0, y: 0 }.extent(),
        };
        // The world 8 pixels across, its corner 2.4 pixels in.
        let half = crate::template::HALF_WORLD;
        let frame =
            Frame { left: -half - 2.4 * (2.0 * half / 8.0), top: half + 1.6 * (2.0 * half / 8.0), m_per_px: 2.0 * half / 8.0, ppp: 1.0 };
        for opacity in [1.0, 0.5] {
            let mut copied = Pixmap::new(12, 12).unwrap();
            copied.fill(tiny_skia::Color::from_rgba8(10, 200, 30, 255));
            let mut painted = copied.clone();
            draw_raster(&mut copied, &it, &frame, opacity, false);
            // As a pattern fill would.
            let paint = Paint {
                shader: Pattern::new(img.as_ref(), SpreadMode::Pad, FilterQuality::Nearest, opacity, Transform::from_translate(2.4, 1.6)),
                anti_alias: false,
                ..Paint::default()
            };
            painted.fill_rect(clip_rect(&it, &frame).unwrap(), &paint, Transform::identity(), None);
            let worst = copied.data().iter().zip(painted.data()).map(|(a, b)| a.abs_diff(*b)).max();
            assert!(worst <= Some(2), "opacity {opacity}: {worst:?}");
        }
        // Off the pixmap: nothing, and no panic.
        let mut pm = Pixmap::new(4, 4).unwrap();
        copy_over(&mut pm, &Pixmap::new(2, 2).unwrap(), Rect::from_ltrb(-50.0, -50.0, -10.0, -10.0).unwrap(), (-50.0, -50.0), 1.0, 1.0);
        copy_over(&mut pm, &Pixmap::new(2, 2).unwrap(), Rect::from_ltrb(0.0, 0.0, 1e9, 1e9).unwrap(), (f32::NAN, 0.0), 1.0, 1.0);
        assert!(pm.data().iter().all(|b| *b == 0));
    }

    #[test]
    fn clips_polygons_and_lines() {
        let sq = [(-5.0, -5.0), (15.0, -5.0), (15.0, 15.0), (-5.0, 15.0)];
        let c = clip_polygon(&sq, [0.0, 0.0, 10.0, 10.0]);
        assert!((area(&c) - 100.0).abs() < 1e-3);
        assert!(clip_polygon(&[(20.0, 20.0), (30.0, 20.0), (30.0, 30.0)], [0.0, 0.0, 10.0, 10.0]).is_empty());
        let pieces = clip_line(&[(-5.0, 5.0), (5.0, 5.0), (5.0, 15.0), (5.0, 20.0), (8.0, 8.0)], [0.0, 0.0, 10.0, 10.0]);
        assert_eq!(pieces.len(), 2);
        assert_eq!(pieces[0], vec![(0.0, 5.0), (5.0, 5.0), (5.0, 10.0)]);
        assert!(clip_line(&[(f32::NAN, 0.0), (1.0, 1.0)], [0.0, 0.0, 10.0, 10.0]).len() <= 1);
    }

    fn test_spec(kind: crate::source::Kind, url: &str) -> Spec {
        Spec {
            kind,
            url: url.into(),
            subdomains: Vec::new(),
            min_zoom: 0,
            max_zoom: 19,
            tile_size: 256,
            tms: false,
            attribution: String::new(),
            layers: Vec::new(),
            style_layers: String::new(),
            hidden_layers: Vec::new(),
            nearest: false,
        }
    }

    fn tiny_png() -> Vec<u8> {
        let mut pm = Pixmap::new(16, 16).unwrap();
        pm.fill(tiny_skia::Color::from_rgba8(200, 30, 30, 255));
        pm.encode_png().unwrap()
    }

    /// A hillshade's elevation tiles in view that drew nothing are counted (#3282): those the
    /// server has no data for (404, 410) as no data, those that failed or aren't pictures as
    /// failed, with why, and neither in the drawing's error; a source whose tiles all draw has
    /// none; a refused address stays the drawing's error, as for any source. Both drawn straight
    /// (the whole world) and from pictures (a part of it).
    #[test]
    fn elevation_tiles_that_drew_nothing_are_counted() {
        let _turn = cache::turn();
        cache::clear();
        let png = tiny_png();
        cache::set_fetcher(move |url, done| {
            let Some(rest) = url.strip_prefix("https://relief-gaps.example/") else { return done(Err("http status: 404".into())) };
            let (case, _) = rest.split_once('/').unwrap_or((rest, ""));
            if rest.ends_with("style.json") {
                let layers = match case {
                    "mixed" => serde_json::json!([
                        {"id": "picture", "type": "raster", "source": "dem"},
                        {"id": "hs", "type": "hillshade", "source": "dem"}
                    ]),
                    "unused" => serde_json::json!([{"id": "area", "type": "fill", "source": "dem"}]),
                    _ => serde_json::json!([{"id": "hs", "type": "hillshade", "source": "dem"}]),
                };
                let doc = serde_json::json!({"version": 8,
                    "sources": {"dem": {"type": "raster-dem", "maxzoom": 1,
                        "tiles": [format!("https://relief-gaps.example/{case}/{{z}}/{{x}}/{{y}}.png")]}},
                    "layers": layers});
                return done(Ok(doc.to_string().into_bytes()));
            }
            match case {
                "gone" => done(Err("http status: 404".into())),
                "retired" => done(Err("http status: 410".into())),
                "broken" | "mixed" | "unused" => done(Err("http status: 500".into())),
                "garbled" => done(Ok(b"not a picture".to_vec())),
                // A redirect to an address that is never fetched, refused by the transport.
                "redirected" => done(Err("redirected to http://127.0.0.1/: that peer address is never fetched".into())),
                _ => done(Ok(png.clone())),
            }
        });
        let half = crate::template::HALF_WORLD;
        let world = (Frame { left: -half, top: half, m_per_px: 2.0 * half / 512.0, ppp: 1.0 }, 512);
        let nw = TileId { z: 1, x: 0, y: 0 }.extent();
        let part = (Frame { left: nw.min_x, top: nw.max_y, m_per_px: nw.width() / 256.0, ppp: 1.0 }, 256);
        for (case, no_data, failed) in [
            ("gone", true, false),
            ("retired", true, false),
            ("broken", false, true),
            // One failed source tile used by both kinds is counted once in each kind's bucket.
            ("mixed", false, true),
            ("unused", false, false),
            ("garbled", false, true),
            ("fine", false, false),
            ("redirected", false, false),
        ] {
            for (name, (frame, side)) in [("world", world), ("part", part)] {
                let spec = test_spec(crate::source::Kind::Style, &format!("https://relief-gaps.example/{case}/style.json"));
                let mut pm = Pixmap::new(side, side).unwrap();
                let mut d = draw(&mut pm, &spec, 1.0, &frame, false);
                for _ in 0..10 {
                    if !d.pending {
                        break;
                    }
                    cache::wait(std::time::Duration::from_secs(5));
                    d = draw(&mut pm, &spec, 1.0, &frame, false);
                }
                assert!(!d.pending, "{case} {name}: still waiting");
                if case == "mixed" {
                    let expected = ElevationGapCounts { no_data: 0, failed: 1, reason: Some("http status: 500".into()) };
                    assert_eq!(d.elevation.relief, expected, "{case} {name}");
                    assert_eq!(d.elevation.raster, expected, "{case} {name}");
                } else if case == "unused" {
                    assert_eq!(d.elevation.relief, ElevationGapCounts::default(), "{case} {name}");
                    assert_eq!(d.elevation.raster, ElevationGapCounts::default(), "{case} {name}");
                }
                let e = &d.elevation.relief;
                assert_eq!((e.no_data > 0, e.failed > 0), (no_data, failed), "{case} {name}: {e:?}");
                assert_eq!(e.reason.is_some(), failed, "{case} {name}: {e:?}");
                if case != "mixed" {
                    assert_eq!(d.elevation.raster, ElevationGapCounts::default(), "{case} {name}: {:?}", d.elevation);
                }
                if case == "redirected" {
                    assert!(d.error.as_deref().is_some_and(|e| e.contains("never fetched")), "{case} {name}: {:?}", d.error);
                    continue;
                }
                if case == "unused" {
                    assert_eq!(
                        d.error.as_deref(),
                        Some("1 style layer(s) skipped because their source is missing, undefined or unsupported: area"),
                        "{case} {name}"
                    );
                    assert_eq!(d.absent, None, "{case} {name}: an elevation source doesn't say it has none");
                    continue;
                }
                assert_eq!(d.error, None, "{case} {name}: said as elevation gaps, not an error");
                assert_eq!(d.absent, None, "{case} {name}: an elevation source doesn't say it has none");
                if name == "world" && no_data {
                    // The world's one tile of the zoom drawn, once, though the view's edges reach
                    // its copies a world over.
                    assert_eq!(e.no_data, 1, "{case}");
                }
            }
        }
        cache::clear();
    }

    fn solid_png(side: u32, rgba: [u8; 4]) -> Vec<u8> {
        let mut pm = Pixmap::new(side, side).unwrap();
        pm.fill(tiny_skia::Color::from_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]));
        pm.encode_png().unwrap()
    }

    fn raster_dem_padding_gaps(layer: &str) {
        let _turn = cache::turn();
        cache::clear();
        let png = solid_png(256, [200, 30, 30, 255]);
        cache::set_fetcher(move |url, done| {
            let Some(rest) = url.strip_prefix("https://dem-padding.example/") else {
                return done(Err("http status: 404".into()));
            };
            let mut parts = rest.split('/');
            let (Some(layer), Some(case)) = (parts.next(), parts.next()) else {
                return done(Err("unexpected test address".into()));
            };
            if rest.ends_with("style.json") {
                let doc = serde_json::json!({"version": 8,
                    "sources": {"dem": {"type": "raster-dem", "tileSize": 256, "maxzoom": 1,
                        "tiles": [format!("https://dem-padding.example/{layer}/{case}/{{z}}/{{x}}/{{y}}.png")]}},
                    "layers": [{"id": "dem", "type": layer, "source": "dem"}]});
                return done(Ok(doc.to_string().into_bytes()));
            }
            let x = parts.nth(1).and_then(|value| value.parse::<u32>().ok());
            let failed_x = if case.starts_with("padding") { 1 } else { 0 };
            if x == Some(failed_x) {
                if case.ends_with("gone") {
                    done(Err("http status: 404".into()));
                } else {
                    done(Err("http status: 500".into()));
                }
            } else {
                done(Ok(png.clone()));
            }
        });

        let nw = TileId { z: 1, x: 0, y: 0 }.extent();
        let m_per_px = nw.width() / 256.0;
        // Its east edge is 1.5 pixels inside 1/0/0: the two-pixel selection reaches 1/1/0,
        // while neither the drawn pixmap nor Grid's one-pixel border does.
        let frame = Frame { left: nw.max_x - 65.5 * m_per_px, top: nw.max_y - 96.0 * m_per_px, m_per_px, ppp: 1.0 };
        for (case, expected) in [("padding-gone", 0), ("padding-broken", 0), ("visible-gone", 1), ("visible-broken", 1)] {
            let spec = test_spec(crate::source::Kind::Style, &format!("https://dem-padding.example/{layer}/{case}/style.json"));
            let mut pm = Pixmap::new(64, 64).unwrap();
            let mut drawn = draw(&mut pm, &spec, 1.0, &frame, false);
            for _ in 0..10 {
                if !drawn.pending {
                    break;
                }
                cache::wait(std::time::Duration::from_secs(5)); // test-wait: the mock fetch completes on the tile cache's worker
                drawn = draw(&mut pm, &spec, 1.0, &frame, false);
            }
            assert!(!drawn.pending, "{layer} {case}: still waiting");
            let gaps = if layer == "raster" { &drawn.elevation.raster } else { &drawn.elevation.relief };
            assert_eq!(gaps.no_data, usize::from(case.ends_with("gone")) * expected, "{layer} {case}");
            assert_eq!(gaps.failed, usize::from(case.ends_with("broken")) * expected, "{layer} {case}");
            assert_eq!(gaps.reason.as_deref(), (expected == 1 && case.ends_with("broken")).then_some("http status: 500"), "{layer} {case}");
            let other = if layer == "raster" { &drawn.elevation.relief } else { &drawn.elevation.raster };
            assert_eq!(other, &ElevationGapCounts::default(), "{layer} {case}");
        }
        cache::clear();
    }

    /// DEM selection reaches two pixels past the view, but plain raster gap notices describe only
    /// the pixels clipped to the pixmap (#5317).
    #[test]
    fn raster_dem_padding_only_raster_gaps_are_not_counted() {
        raster_dem_padding_gaps("raster");
    }

    /// DEM selection reaches two pixels past the view, but relief gap notices describe only
    /// Grid's one-pixel border around the pixmap (#5317).
    #[test]
    fn raster_dem_padding_only_relief_gaps_are_not_counted() {
        raster_dem_padding_gaps("hillshade");
    }

    /// Overzoomed bilinear relief blends half a source texel past the tile edge, so a failed
    /// neighbour tile within the two-pixel selection still affects shading and is counted, while
    /// nearest resampling does not read across the boundary (#5317).
    #[test]
    fn overzoomed_bilinear_relief_counts_sampled_neighbor_gap() {
        let _turn = cache::turn();
        cache::clear();
        // Terrarium heights: 0 m (R=128, G=0, B=0) on the west tile, 2560 m (R=138, G=0, B=0) on
        // the east tile so bilinear sampling across the boundary changes the shaded edge.
        let west_png = solid_png(256, [128, 0, 0, 255]);
        let east_png = solid_png(256, [138, 0, 0, 255]);
        cache::set_fetcher(move |url, done| {
            let Some(rest) = url.strip_prefix("https://dem-overzoom.example/") else {
                return done(Err("http status: 404".into()));
            };
            let mut parts = rest.split('/');
            let (Some(mode), Some(case)) = (parts.next(), parts.next()) else {
                return done(Err("unexpected test address".into()));
            };
            if rest.ends_with("style.json") {
                let paint = if mode == "nearest" { serde_json::json!({"resampling": "nearest"}) } else { serde_json::json!({}) };
                let doc = serde_json::json!({"version": 8,
                    "sources": {"dem": {"type": "raster-dem", "encoding": "terrarium", "tileSize": 256, "maxzoom": 1,
                        "tiles": [format!("https://dem-overzoom.example/{mode}/{case}/{{z}}/{{x}}/{{y}}.png")]}},
                    "layers": [{"id": "hs", "type": "hillshade", "source": "dem", "paint": paint}]});
                return done(Ok(doc.to_string().into_bytes()));
            }
            let x = parts.nth(1).and_then(|value| value.parse::<u32>().ok());
            if x == Some(1) {
                match case {
                    "ok" => done(Ok(east_png.clone())),
                    "gone" => done(Err("http status: 404".into())),
                    _ => done(Err("http status: 500".into())),
                }
            } else {
                done(Ok(west_png.clone()))
            }
        });

        let nw = TileId { z: 1, x: 0, y: 0 }.extent();
        let m_per_px = nw.width() / 4096.0;
        // East edge is 1.5 screen pixels west of 1/1/0 (outside Grid's 1-pixel screen border,
        // inside the 2-pixel selection and well inside half a 256-px source texel = 8 screen px).
        let frame = Frame { left: nw.max_x - 65.5 * m_per_px, top: nw.max_y - 96.0 * m_per_px, m_per_px, ppp: 1.0 };
        let run = |mode: &str, case: &str| {
            let spec = test_spec(crate::source::Kind::Style, &format!("https://dem-overzoom.example/{mode}/{case}/style.json"));
            let mut pm = Pixmap::new(64, 64).unwrap();
            let mut drawn = draw(&mut pm, &spec, 1.0, &frame, false);
            for _ in 0..10 {
                if !drawn.pending {
                    break;
                }
                cache::wait(std::time::Duration::from_secs(5)); // test-wait: the mock fetch completes on the tile cache's worker
                drawn = draw(&mut pm, &spec, 1.0, &frame, false);
            }
            assert!(!drawn.pending, "{mode} {case}: still waiting");
            (pm, drawn)
        };

        let (pm_ok, drawn_ok) = run("linear", "ok");
        let (pm_broken, drawn_broken) = run("linear", "broken");
        assert_ne!(pm_ok.data(), pm_broken.data(), "overzoomed bilinear hillshade should read the east neighbour tile");
        assert_eq!(drawn_ok.elevation, ElevationGaps::default());
        assert_eq!(drawn_broken.elevation.relief, ElevationGapCounts { no_data: 0, failed: 1, reason: Some("http status: 500".into()) });

        let (_, drawn_gone) = run("linear", "gone");
        assert_eq!(drawn_gone.elevation.relief, ElevationGapCounts { no_data: 1, failed: 0, reason: None });

        let (_, nearest_broken) = run("nearest", "broken");
        assert_eq!(nearest_broken.elevation, ElevationGaps::default(), "nearest resampling does not sample across tile edges");
        cache::clear();
    }

    /// On the GPU live placement path, `place_raster` fetches a margin past `status_view`; plain
    /// raster gaps on a `raster-dem` source count only over `status_view`, not the off-screen
    /// fetch margin (#5317).
    #[test]
    fn place_raster_excludes_margin_only_raster_dem_gaps() {
        let _turn = cache::turn();
        cache::clear();
        let png = tiny_png();
        cache::set_fetcher(move |url, done| {
            let Some(rest) = url.strip_prefix("https://dem-live-margin.example/") else {
                return done(Err("http status: 404".into()));
            };
            let mut parts = rest.split('/');
            let Some(case) = parts.next() else {
                return done(Err("unexpected test address".into()));
            };
            if rest.ends_with("style.json") {
                let doc = serde_json::json!({"version": 8,
                    "sources": {"dem": {"type": "raster-dem", "tileSize": 256, "maxzoom": 1,
                        "tiles": [format!("https://dem-live-margin.example/{case}/{{z}}/{{x}}/{{y}}.png")]}},
                    "layers": [{"id": "dem", "type": "raster", "source": "dem"}]});
                return done(Ok(doc.to_string().into_bytes()));
            }
            let x = parts.nth(1).and_then(|value| value.parse::<u32>().ok());
            let failed_x = if case.starts_with("margin") { 1 } else { 0 };
            if x == Some(failed_x) {
                if case.ends_with("gone") {
                    done(Err("http status: 404".into()));
                } else {
                    done(Err("http status: 500".into()));
                }
            } else {
                done(Ok(png.clone()));
            }
        });

        let half = crate::template::HALF_WORLD;
        let nw = TileId { z: 1, x: 0, y: 0 }.extent();
        let ne = TileId { z: 1, x: 1, y: 0 }.extent();
        let frame = Frame { left: nw.min_x, top: nw.max_y, m_per_px: 2.0 * half / 512.0, ppp: 1.0 };
        let screen = Extent::new(
            nw.min_x + nw.width() * 0.25,
            nw.min_y + nw.height() * 0.25,
            nw.max_x - nw.width() * 0.25,
            nw.max_y - nw.height() * 0.25,
        );
        let fetch = Extent::new(screen.min_x, screen.min_y, ne.min_x + ne.width() * 0.25, screen.max_y);

        for (case, expected) in [
            ("margin-gone", ElevationGapCounts::default()),
            ("margin-broken", ElevationGapCounts::default()),
            ("screen-gone", ElevationGapCounts { no_data: 1, failed: 0, reason: None }),
            ("screen-broken", ElevationGapCounts { no_data: 0, failed: 1, reason: Some("http status: 500".into()) }),
        ] {
            let spec = test_spec(crate::source::Kind::Style, &format!("https://dem-live-margin.example/{case}/style.json"));
            let mut placed = None;
            for _ in 0..10 {
                let next = place_raster(&spec, 1.0, &frame, &fetch, &fetch, &screen);
                if next.as_ref().is_some_and(|p| !p.pending) {
                    placed = next;
                    break;
                }
                cache::wait(std::time::Duration::from_secs(5)); // test-wait: the mock fetch completes on the tile cache's worker
            }
            let p = placed.unwrap_or_else(|| panic!("{case}: still waiting or declined"));
            assert_eq!(p.elevation.raster, expected, "{case}");
            assert_eq!(p.elevation.relief, ElevationGapCounts::default(), "{case}");
        }
        cache::clear();
    }

    /// Bilinear relief gap filtering uses the decoded image's texel width when a tile is ready,
    /// not only the source's declared `tileSize` (#5317).
    #[test]
    fn bilinear_relief_border_uses_decoded_texel_size() {
        let _turn = cache::turn();
        cache::clear();
        let png_256 = solid_png(256, [128, 0, 0, 255]);
        let png_512 = solid_png(512, [128, 0, 0, 255]);
        cache::set_fetcher(move |url, done| {
            let Some(rest) = url.strip_prefix("https://dem-texel-size.example/") else {
                return done(Err("http status: 404".into()));
            };
            let mut parts = rest.split('/');
            let Some(case) = parts.next() else {
                return done(Err("unexpected test address".into()));
            };
            if rest.ends_with("style.json") {
                let tile_size = if case == "declared-512-actual-256" { 512 } else { 256 };
                let doc = serde_json::json!({"version": 8,
                    "sources": {"dem": {"type": "raster-dem", "encoding": "terrarium", "tileSize": tile_size, "maxzoom": 1,
                        "tiles": [format!("https://dem-texel-size.example/{case}/{{z}}/{{x}}/{{y}}.png")]}},
                    "layers": [{"id": "hs", "type": "hillshade", "source": "dem"}]});
                return done(Ok(doc.to_string().into_bytes()));
            }
            let x = parts.nth(1).and_then(|value| value.parse::<u32>().ok());
            if x == Some(1) {
                done(Err("http status: 500".into()))
            } else if case == "declared-512-actual-256" {
                done(Ok(png_256.clone()))
            } else {
                done(Ok(png_512.clone()))
            }
        });

        let nw = TileId { z: 1, x: 0, y: 0 }.extent();
        let m_per_px = nw.width() / 1024.0;
        // East edge is 1.75 frame pixels west of 1/1/0: a 256-px tile has a 4-frame-px source
        // texel (border 2.5 frame px > 1.75 -> sampled and counted), while a 512-px tile has a
        // 2-frame-px source texel (border 1.5 frame px < 1.75 -> unread and excluded).
        let frame = Frame { left: nw.max_x - 65.75 * m_per_px, top: nw.max_y - 96.0 * m_per_px, m_per_px, ppp: 1.0 };
        for (case, expected_failed) in [("declared-512-actual-256", 1), ("declared-256-actual-512", 0)] {
            let spec = test_spec(crate::source::Kind::Style, &format!("https://dem-texel-size.example/{case}/style.json"));
            let mut pm = Pixmap::new(64, 64).unwrap();
            let mut drawn = draw(&mut pm, &spec, 1.0, &frame, false);
            for _ in 0..10 {
                if !drawn.pending {
                    break;
                }
                cache::wait(std::time::Duration::from_secs(5)); // test-wait: the mock fetch completes on the tile cache's worker
                drawn = draw(&mut pm, &spec, 1.0, &frame, false);
            }
            assert!(!drawn.pending, "{case}: still waiting");
            assert_eq!(drawn.elevation.relief.failed, expected_failed, "{case}");
        }
        cache::clear();
    }

    /// On the prepared-picture placement path (`place` -> `picture::cover` -> `draw_layers_outcome`),
    /// raster and relief gaps on a `raster-dem` source count over `status_view`, not the wider
    /// off-screen fetch margin (#5317).
    #[test]
    fn place_excludes_margin_only_picture_dem_gaps() {
        let _turn = cache::turn();
        cache::clear();
        let png = solid_png(256, [128, 0, 0, 255]);
        cache::set_fetcher(move |url, done| {
            let Some(rest) = url.strip_prefix("https://dem-picture-margin.example/") else {
                return done(Err("http status: 404".into()));
            };
            let mut parts = rest.split('/');
            let Some(case) = parts.next() else {
                return done(Err("unexpected test address".into()));
            };
            if rest.ends_with("style.json") {
                let doc = serde_json::json!({"version": 8,
                "sources": {"dem": {"type": "raster-dem", "encoding": "terrarium", "tileSize": 256, "maxzoom": 1,
                    "tiles": [format!("https://dem-picture-margin.example/{case}/{{z}}/{{x}}/{{y}}.png")]}},
                "layers": [
                    {"id": "hs", "type": "hillshade", "source": "dem"},
                    {"id": "img", "type": "raster", "source": "dem"}
                ]});
                return done(Ok(doc.to_string().into_bytes()));
            }
            let x = parts.nth(1).and_then(|value| value.parse::<u32>().ok());
            let failed_x = if case.starts_with("margin") { 1 } else { 0 };
            if x == Some(failed_x) {
                if case.ends_with("gone") {
                    done(Err("http status: 404".into()));
                } else {
                    done(Err("http status: 500".into()));
                }
            } else {
                done(Ok(png.clone()));
            }
        });

        let half = crate::template::HALF_WORLD;
        let nw = TileId { z: 1, x: 0, y: 0 }.extent();
        let ne = TileId { z: 1, x: 1, y: 0 }.extent();
        let frame = Frame { left: nw.min_x, top: nw.max_y, m_per_px: 2.0 * half / 512.0, ppp: 1.0 };
        let screen = Extent::new(
            nw.min_x + nw.width() * 0.25,
            nw.min_y + nw.height() * 0.25,
            nw.max_x - nw.width() * 0.25,
            nw.max_y - nw.height() * 0.25,
        );
        let fetch = Extent::new(screen.min_x, screen.min_y, ne.min_x + ne.width() * 0.25, screen.max_y);

        for (case, expected) in [
            ("margin-gone", ElevationGapCounts::default()),
            ("margin-broken", ElevationGapCounts::default()),
            ("screen-gone", ElevationGapCounts { no_data: 1, failed: 0, reason: None }),
            ("screen-broken", ElevationGapCounts { no_data: 0, failed: 1, reason: Some("http status: 500".into()) }),
        ] {
            let spec = test_spec(crate::source::Kind::Style, &format!("https://dem-picture-margin.example/{case}/style.json"));
            let mut placed = None;
            for _ in 0..10 {
                let next = place(&spec, 1.0, &frame, &fetch, &fetch, None, &screen);
                if next.as_ref().is_some_and(|p| !p.pending) {
                    placed = next;
                    break;
                }
                cache::wait(std::time::Duration::from_secs(5)); // test-wait: the mock fetch completes on the tile cache's worker
            }
            let p = placed.unwrap_or_else(|| panic!("{case}: still waiting or declined"));
            assert_eq!(p.elevation.raster, expected, "{case}");
            assert_eq!(p.elevation.relief, expected, "{case}");
        }
        cache::clear();
    }

    /// A raster layer may name a raster-dem source. When its tiles draw straight rather than as
    /// a prepared picture, placement keeps the source's elevation gaps once, as drawing does.
    #[test]
    fn raster_dem_gaps_reach_straight_placement() {
        let _turn = cache::turn();
        cache::clear();
        cache::set_fetcher(|url, done| {
            let Some(rest) = url.strip_prefix("https://placed-relief-gaps.example/") else {
                return done(Err("http status: 404".into()));
            };
            let (case, _) = rest.split_once('/').unwrap_or((rest, ""));
            if rest.ends_with("style.json") {
                let doc = serde_json::json!({"version": 8,
                "sources": {"dem": {"type": "raster-dem", "maxzoom": 1,
                    "tiles": [format!("https://placed-relief-gaps.example/{case}/{{z}}/{{x}}/{{y}}.png")]}},
                "layers": [
                    {"id": "first", "type": "raster", "source": "dem"},
                    {"id": "second", "type": "raster", "source": "dem"}
                ]});
                return done(Ok(doc.to_string().into_bytes()));
            }
            match case {
                "gone" => done(Err("http status: 404".into())),
                "broken" => done(Err("http status: 500".into())),
                _ => done(Err("unexpected test address".into())),
            }
        });
        let half = crate::template::HALF_WORLD;
        let frame = Frame { left: -half, top: half, m_per_px: 2.0 * half / 512.0, ppp: 1.0 };
        let view = frame.extent(512, 512);
        for (case, expected) in [
            ("gone", ElevationGapCounts { no_data: 1, failed: 0, reason: None }),
            ("broken", ElevationGapCounts { no_data: 0, failed: 1, reason: Some("http status: 500".into()) }),
        ] {
            let spec = test_spec(crate::source::Kind::Style, &format!("https://placed-relief-gaps.example/{case}/style.json"));
            for route in ["place_raster", "place"] {
                let mut placed = None;
                for _ in 0..10 {
                    let next = match route {
                        "place_raster" => place_raster(&spec, 1.0, &frame, &view, &view, &view),
                        _ => place(&spec, 1.0, &frame, &view, &view, None, &view),
                    };
                    if next.as_ref().is_some_and(|p| !p.pending) {
                        placed = next;
                        break;
                    }
                    cache::wait(std::time::Duration::from_secs(5)); // test-wait: the mock fetch completes on the tile cache's worker
                }
                let p = placed.unwrap_or_else(|| panic!("{case} {route}: still waiting or declined"));
                assert_eq!(p.elevation.raster, expected, "{case} {route}");
                assert_eq!(p.elevation.relief, ElevationGapCounts::default(), "{case} {route}");
                assert_eq!(p.error, None, "{case} {route}: elevation gaps are not drawing errors");
                assert_eq!(p.absent, None, "{case} {route}: elevation gaps are not absent sources");
                assert!(p.tiles.is_empty(), "{case} {route}: failed elevation tiles cannot be placed");
            }
        }
        cache::clear();
    }

    #[test]
    fn mixed_400_and_404_tiles_do_not_claim_every_tile_failed() {
        let _turn = cache::turn();
        cache::clear();
        cache::set_fetcher(|url, done| {
            let col = url.strip_prefix("https://mixed-400-404.example/1/").and_then(|s| s.split('/').next()?.parse::<u32>().ok());
            if col == Some(0) {
                done(Err("http status: 400".into()));
            } else {
                done(Err("http status: 404".into()));
            }
        });
        let spec = test_spec(crate::source::Kind::Raster, "https://mixed-400-404.example/{z}/{x}/{y}.png");
        let half = crate::template::HALF_WORLD;
        let frame = Frame { left: -half, top: half, m_per_px: 2.0 * half / 512.0, ppp: 1.0 };
        let mut pm = Pixmap::new(512, 512).unwrap();
        draw(&mut pm, &spec, 1.0, &frame, false);
        cache::wait(std::time::Duration::from_secs(5));
        draw(&mut pm, &spec, 1.0, &frame, false);
        assert_eq!(crate::status::fetch_error(&spec).as_deref(), Some("2 of 4 tiles in view failed: http status: 400"));
        cache::clear();
    }

    #[test]
    fn margin_only_ready_tile_does_not_hide_on_screen_failures() {
        let _turn = cache::turn();
        cache::clear();
        let png = tiny_png();
        cache::set_fetcher(move |url, done| {
            if url.ends_with("/1/0/0.png") {
                done(Err("http status: 400".into()));
            } else {
                done(Ok(png.clone()));
            }
        });
        let spec = test_spec(crate::source::Kind::Raster, "https://margin-ready.example/{z}/{x}/{y}.png");
        let half = crate::template::HALF_WORLD;
        let nw = TileId { z: 1, x: 0, y: 0 }.extent();
        let ne = TileId { z: 1, x: 1, y: 0 }.extent();
        let frame = Frame { left: nw.min_x, top: nw.max_y, m_per_px: 2.0 * half / 512.0, ppp: 1.0 };
        // On-screen view sits strictly inside tile 1/0/0 (which fails); the enlarged fetch extent
        // reaches into tile 1/1/0 (which is Ready).
        let screen = Extent::new(
            nw.min_x + nw.width() * 0.25,
            nw.min_y + nw.height() * 0.25,
            nw.max_x - nw.width() * 0.25,
            nw.max_y - nw.height() * 0.25,
        );
        let fetch = Extent::new(screen.min_x, screen.min_y, ne.min_x + ne.width() * 0.25, screen.max_y);

        assert!(place_raster(&spec, 1.0, &frame, &fetch, &fetch, &screen).is_some());
        cache::wait(std::time::Duration::from_secs(5));
        let placed = place_raster(&spec, 1.0, &frame, &fetch, &fetch, &screen).unwrap();
        assert!(!placed.tiles.is_empty(), "margin tile should still be fetched and placed");
        assert_eq!(
            crate::status::fetch_error(&spec).as_deref(),
            Some("every tile in view failed: http status: 400 (1 tile)"),
            "margin-only Ready tile must not hide all-failed on-screen tiles"
        );
        cache::clear();
    }

    #[test]
    fn empty_source_style_recovers_in_placement_and_preserves_waiting_error() {
        let _turn = cache::turn();
        cache::clear();
        let parked: Arc<std::sync::Mutex<Vec<Box<dyn FnOnce(Result<Vec<u8>, String>) + Send>>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let parked_cb = parked.clone();
        let recover = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let recover_flag = recover.clone();
        cache::set_fetcher(move |url, done| {
            if url == "https://empty-recovery.example/style.json" {
                if recover_flag.load(std::sync::atomic::Ordering::SeqCst) {
                    done(Ok(br#"{"version":8,"sources":{},"layers":[]}"#.to_vec()));
                } else {
                    done(Err("http status: 500".into()));
                }
            } else if url == "https://waiting-recovery.example/style.json" {
                done(Ok(
                    br#"{"version":8,"sources":{"dem":{"type":"raster-dem","url":"https://waiting-recovery.example/dem.json"}},"layers":[{"id":"hs","type":"hillshade","source":"dem"}]}"#
                        .to_vec(),
                ));
            } else if url == "https://waiting-recovery.example/dem.json" {
                parked_cb.lock().unwrap().push(done);
            } else {
                done(Err("http status: 404".into()));
            }
        });

        let frame = world_frame();
        let view = frame.extent(64, 64);
        let spec = test_spec(crate::source::Kind::Style, "https://empty-recovery.example/style.json");
        assert!(place(&spec, 1.0, &frame, &view, &view, None, &view).is_some());
        cache::wait(std::time::Duration::from_secs(5));
        assert!(place(&spec, 1.0, &frame, &view, &view, None, &view).is_some());
        assert_eq!(
            crate::status::fetch_error(&spec).as_deref(),
            Some("the source failed: https://empty-recovery.example/style.json: http status: 500")
        );

        // Style now returns an empty-source document. Simulate retry by clearing the cached style
        // while keeping the recorded failure.
        recover.store(true, std::sync::atomic::Ordering::SeqCst);
        cache::clear();
        crate::status::record_source_failed(&spec, "http status: 500");

        // `prefetch_raster` has `record_status = false` and must not clear the warning.
        let _ = prefetch_raster(&spec, 1.0, &frame, &view, &view);
        cache::wait(std::time::Duration::from_secs(5));
        let _ = prefetch_raster(&spec, 1.0, &frame, &view, &view);
        assert_eq!(
            crate::status::fetch_error(&spec).as_deref(),
            Some("the source failed: http status: 500"),
            "prefetch must not clear recorded status"
        );

        // Placement succeeds with zero tiles (GPU skips `draw`) and clears the recovered error.
        let placed = place(&spec, 1.0, &frame, &view, &view, None, &view).unwrap();
        assert!(placed.tiles.is_empty());
        assert_eq!(crate::status::fetch_error(&spec), None, "empty-source recovery must clear in place_as");

        // A style still waiting on source resolution keeps any recorded error.
        let waiting = test_spec(crate::source::Kind::Style, "https://waiting-recovery.example/style.json");
        crate::status::record_source_failed(&waiting, "http status: 500");
        let _ = place(&waiting, 1.0, &frame, &view, &view, None, &view);
        // Wait briefly for `style.json` to resolve while `dem.json` stays parked.
        let start = std::time::Instant::now();
        while parked.lock().unwrap().is_empty() && start.elapsed() < std::time::Duration::from_secs(5) {
            std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: wait for style.json to queue parked dem.json
            let _ = place(&waiting, 1.0, &frame, &view, &view, None, &view);
        }
        assert!(!parked.lock().unwrap().is_empty(), "dem.json should be pending");
        let _ = place(&waiting, 1.0, &frame, &view, &view, None, &view);
        assert_eq!(
            crate::status::fetch_error(&waiting).as_deref(),
            Some("the source failed: http status: 500"),
            "waiting source resolution must keep the recorded error"
        );
        for done in std::mem::take(&mut *parked.lock().unwrap()) {
            done(Err("http status: 404".into()));
        }
        cache::wait(std::time::Duration::from_secs(5));
        cache::clear();
    }

    #[test]
    fn label_only_sources_add_up_while_shared_source_deduplicates() {
        let _turn = cache::turn();
        cache::clear();
        cache::set_fetcher(|url, done| {
            if url == "https://split-sources.example/style.json" {
                done(Ok(serde_json::json!({
                    "version": 8,
                    "sources": {
                        "fills": {"type": "vector", "tiles": ["https://split-fills.example/{z}/{x}/{y}.pbf"]},
                        "labels": {"type": "vector", "tiles": ["https://split-labels.example/{z}/{x}/{y}.pbf"]}
                    },
                    "layers": [
                        {"id": "f", "type": "fill", "source": "fills", "source-layer": "l", "paint": {"fill-color": "#f00"}},
                        {"id": "l", "type": "symbol", "source": "labels", "source-layer": "l", "layout": {"text-field": "name"}}
                    ]
                })
                .to_string()
                .into_bytes()));
            } else if url == "https://shared-source.example/style.json" {
                done(Ok(serde_json::json!({
                    "version": 8,
                    "sources": {
                        "both": {"type": "vector", "tiles": ["https://shared-both.example/{z}/{x}/{y}.pbf"]}
                    },
                    "layers": [
                        {"id": "f", "type": "fill", "source": "both", "source-layer": "l", "paint": {"fill-color": "#f00"}},
                        {"id": "l", "type": "symbol", "source": "both", "source-layer": "l", "layout": {"text-field": "name"}}
                    ]
                })
                .to_string()
                .into_bytes()));
            } else {
                done(Err("http status: 400".into()));
            }
        });

        // View sits strictly inside z=1 tile (1, 0, 0) and narrower than HALF_WORLD so `draw` uses
        // the two-pass picture (Pass::Shapes) + Pass::Labels path.
        let half = crate::template::HALF_WORLD;
        let nw = TileId { z: 1, x: 0, y: 0 }.extent();
        let m_per_px = 2.0 * half / 1024.0;
        let frame = Frame { left: nw.min_x + nw.width() * 0.25, top: nw.max_y - nw.height() * 0.25, m_per_px, ppp: 1.0 };
        let mut pm = Pixmap::new(128, 128).unwrap();

        let split = test_spec(crate::source::Kind::Style, "https://split-sources.example/style.json");
        draw(&mut pm, &split, 1.0, &frame, true);
        cache::wait(std::time::Duration::from_secs(5));
        draw(&mut pm, &split, 1.0, &frame, true);
        cache::wait(std::time::Duration::from_secs(5));
        draw(&mut pm, &split, 1.0, &frame, true);
        assert_eq!(
            crate::status::fetch_error(&split).as_deref(),
            Some("every tile in view failed: http status: 400 (2 tiles)"),
            "distinct fill and label sources must both be counted"
        );

        let shared = test_spec(crate::source::Kind::Style, "https://shared-source.example/style.json");
        draw(&mut pm, &shared, 1.0, &frame, true);
        cache::wait(std::time::Duration::from_secs(5));
        draw(&mut pm, &shared, 1.0, &frame, true);
        cache::wait(std::time::Duration::from_secs(5));
        draw(&mut pm, &shared, 1.0, &frame, true);
        assert_eq!(
            crate::status::fetch_error(&shared).as_deref(),
            Some("every tile in view failed: http status: 400 (1 tile)"),
            "revisiting the same source in Pass::Labels must not double-count"
        );
        cache::clear();
    }

    #[test]
    fn draw_without_status_leaves_shared_status_unchanged() {
        let _turn = cache::turn();
        cache::clear();
        let png = tiny_png();
        cache::set_fetcher(move |url, done| {
            if url.ends_with("/1/0/0.png") {
                done(Err("http status: 400".into()));
            } else {
                done(Ok(png.clone()));
            }
        });
        let spec = test_spec(crate::source::Kind::Raster, "https://export-no-status.example/{z}/{x}/{y}.png");
        let half = crate::template::HALF_WORLD;
        let nw = TileId { z: 1, x: 0, y: 0 }.extent();
        let ne = TileId { z: 1, x: 1, y: 0 }.extent();
        let fail_frame =
            Frame { left: nw.min_x + nw.width() * 0.25, top: nw.max_y - nw.height() * 0.25, m_per_px: 2.0 * half / 512.0, ppp: 1.0 };
        let ok_frame =
            Frame { left: ne.min_x + ne.width() * 0.25, top: ne.max_y - ne.height() * 0.25, m_per_px: 2.0 * half / 512.0, ppp: 1.0 };
        let mut pm = Pixmap::new(64, 64).unwrap();

        // Off-viewport export drawing a failing bbox does not record status.
        draw_without_status(&mut pm, &spec, 1.0, &fail_frame, false);
        cache::wait(std::time::Duration::from_secs(5));
        draw_without_status(&mut pm, &spec, 1.0, &fail_frame, false);
        assert_eq!(crate::status::fetch_error(&spec), None);

        // Normal map draw records the failing view's status.
        draw(&mut pm, &spec, 1.0, &fail_frame, false);
        assert_eq!(crate::status::fetch_error(&spec).as_deref(), Some("every tile in view failed: http status: 400 (1 tile)"));

        // Off-viewport export drawing a succeeding bbox must not clear the map's status.
        draw_without_status(&mut pm, &spec, 1.0, &ok_frame, false);
        cache::wait(std::time::Duration::from_secs(5));
        draw_without_status(&mut pm, &spec, 1.0, &ok_frame, false);
        assert_eq!(crate::status::fetch_error(&spec).as_deref(), Some("every tile in view failed: http status: 400 (1 tile)"));
        cache::clear();
    }

    /// A render of something other than the map's view (an Assistant picture of another region, a
    /// layout's map frames) draws through `draw` under [`crate::status::off_view`], which leaves
    /// the map's status as it is, failing or clearing, until the guard is dropped.
    #[test]
    fn draws_off_the_view_leave_shared_status_unchanged() {
        let _turn = cache::turn();
        cache::clear();
        let png = tiny_png();
        cache::set_fetcher(move |url, done| {
            if url.ends_with("/1/0/0.png") {
                done(Err("http status: 400".into()));
            } else {
                done(Ok(png.clone()));
            }
        });
        let spec = test_spec(crate::source::Kind::Raster, "https://off-view-status.example/{z}/{x}/{y}.png");
        let half = crate::template::HALF_WORLD;
        let nw = TileId { z: 1, x: 0, y: 0 }.extent();
        let ne = TileId { z: 1, x: 1, y: 0 }.extent();
        let fail_frame =
            Frame { left: nw.min_x + nw.width() * 0.25, top: nw.max_y - nw.height() * 0.25, m_per_px: 2.0 * half / 512.0, ppp: 1.0 };
        let ok_frame =
            Frame { left: ne.min_x + ne.width() * 0.25, top: ne.max_y - ne.height() * 0.25, m_per_px: 2.0 * half / 512.0, ppp: 1.0 };
        let mut pm = Pixmap::new(64, 64).unwrap();
        let failed = Some("every tile in view failed: http status: 400 (1 tile)");

        {
            let _off = crate::status::off_view();
            draw(&mut pm, &spec, 1.0, &fail_frame, false);
            cache::wait(std::time::Duration::from_secs(5));
            draw(&mut pm, &spec, 1.0, &fail_frame, false);
        }
        assert_eq!(crate::status::fetch_error(&spec), None, "a failing region off the view isn't the map's failure");

        draw(&mut pm, &spec, 1.0, &fail_frame, false);
        assert_eq!(crate::status::fetch_error(&spec).as_deref(), failed);

        {
            let _off = crate::status::off_view();
            let _nested = crate::status::off_view();
            draw(&mut pm, &spec, 1.0, &ok_frame, false);
            cache::wait(std::time::Duration::from_secs(5));
            draw(&mut pm, &spec, 1.0, &ok_frame, false);
        }
        assert_eq!(crate::status::fetch_error(&spec).as_deref(), failed, "a region loading off the view doesn't clear it");

        // With the guards dropped, the map's own draw records again.
        draw(&mut pm, &spec, 1.0, &ok_frame, false);
        assert_eq!(crate::status::fetch_error(&spec), None);
        cache::clear();
    }
}
