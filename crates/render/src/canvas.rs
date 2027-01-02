//! What the renderer draws on. Maps, layouts and reports draw through a [`Canvas`] rather than
//! straight onto a `tiny_skia::Pixmap`: its drawing calls are tiny-skia's own, and [`Canvas::pixels`]
//! hands out the pixmap for work that is pixels by nature (rasters, tiles, glyph coverage, effects).
//!
//! A canvas draws onto its pixmap, or records ([`Canvas::recording`]): what it is given then
//! becomes a [`Drawing`] kept as vectors (a vector PDF). A path filled or stroked in one colour
//! is kept as the path; one filled with a shader (a hatch, a gradient) is kept as a picture of it
//! alone, cut to the path; a pixmap drawn is placed as a picture. What is drawn on the pixels
//! gathers on a transparent pixmap of the canvas's size, placed as one picture (cropped to what
//! was drawn) before the next thing kept, so the drawing order stays.
//!
//! A canvas that draws pixels can keep a layer's drawing for bands instead
//! ([`Canvas::begin_bands`], see [`crate::bands`]): drawn band by band on several threads when the
//! layer ends ([`Canvas::end_bands`]), or before anything else touches the pixels.

use std::sync::Arc;

use rustgis_map::effects::Blend;
use tiny_skia::{
    BlendMode, Color, FillRule, IntRect, Mask, Paint, Path, PathBuilder, Pixmap, PixmapPaint, PixmapRef, Rect, Shader, Stroke, Transform,
};

use crate::bands::{Bands, PixelOp};
use crate::line_gradient::{Cell, Made};
use crate::shadow::Pad;
use crate::vector::{self, Brush, Clip, Drawing, GlyphRun};

/// See the module.
pub struct Canvas {
    pm: Pixmap,
    rec: Option<Box<Recording>>,
    /// A sub-picture failed to allocate, so this canvas is incomplete.
    alloc_failed: bool,
    /// The drawing kept for bands ([`Canvas::begin_bands`]); only on a canvas that draws pixels.
    bands: Option<Box<Bands>>,
    /// Round the map on the pixels ([`Canvas::padded`]); none on a recording.
    pad: Pad,
    /// It doesn't record, but is placed as a picture on a canvas that does: a masked layer's.
    pub(crate) pictured: bool,
}

/// A recording canvas's drawing, and what its pixels hold.
struct Recording {
    drawing: Drawing,
    /// The pixmap holds what was drawn on the pixels since it was last placed.
    dirty: bool,
    /// A picture or child recording failed to allocate, so this drawing is incomplete.
    alloc_failed: bool,
    /// Applied to what is kept ([`Canvas::with_transform`]).
    ts: Transform,
    /// A layer is open ([`Canvas::layer`]).
    layer: bool,
    /// The glyphs kept are a halo this wide ([`Canvas::halo`]).
    halo: Option<f32>,
    /// The glyphs kept are outlined so ([`Canvas::outlined`]).
    outline: Option<vector::GlyphOutline>,
    /// The glyphs kept are hatched so ([`Canvas::hatched`]).
    hatch: Option<vector::GlyphHatch>,
    decorative: bool,
    /// How far past the canvas a picture kept of one thing is cut ([`Canvas::keep_past`]).
    past: Pad,
    /// The pictures of strokes that fade along their lines not made yet, each with where it goes,
    /// while a layer is drawn ([`Canvas::begin_bands`]): made several at a time, on threads.
    waiting: Option<Vec<(Cell, Transform)>>,
    /// The memory they take, and their pixels will.
    waiting_bytes: usize,
    /// A feature is open ([`Canvas::next_feature`]).
    feature: bool,
}

/// The most memory the pictures waiting in a recording may take ([`Recording::waiting_bytes`]).
const MAX_WAITING_BYTES: usize = 128 << 20;

#[cfg(test)]
thread_local! {
    /// Test hook: [`Canvas::new`], [`Canvas::try_new`], [`Canvas::try_recording`],
    /// [`Canvas::keep_picture`] and [`Canvas::flush`] fail for this size, as when memory runs out.
    pub(crate) static FAIL_SIDE: std::cell::Cell<Option<(u32, u32)>> = const { std::cell::Cell::new(None) };
}

/// A transparent `width` × `height` pixmap, reserved without aborting; `None` when tiny-skia
/// cannot hold that size or the allocation fails.
pub(crate) fn try_alloc_pixmap(width: u32, height: u32) -> Option<Pixmap> {
    let size = tiny_skia::IntSize::from_wh(width, height)?;
    // Match tiny-skia's row-byte limit before reserving so invalid widths never allocate.
    i32::try_from(width).ok()?.checked_mul(4)?;
    let n = (width as usize).checked_mul(height as usize)?.checked_mul(4)?;
    let mut data = Vec::new();
    data.try_reserve_exact(n).ok()?;
    data.resize(n, 0);
    Pixmap::from_vec(data, size)
}

/// Allocates a pixmap fallibly, honoring [`FAIL_SIDE`] in tests.
fn try_canvas_pixmap(width: u32, height: u32) -> Option<Pixmap> {
    #[cfg(test)]
    if FAIL_SIDE.get() == Some((width, height)) {
        return None;
    }
    try_alloc_pixmap(width, height)
}

/// Copies `rect` out of `pm` into a new pixmap reserved without aborting; `None` if `rect` is
/// out of bounds or the buffer can't be allocated.
fn try_clone_rect(pm: &Pixmap, rect: IntRect) -> Option<Pixmap> {
    let (src_w, dst_w) = (pm.width() as usize, rect.width() as usize);
    let (x0, y0) = (usize::try_from(rect.left()).ok()?, usize::try_from(rect.top()).ok()?);
    let rows = rect.height() as usize;
    if x0.checked_add(dst_w)? > src_w || y0.checked_add(rows)? > pm.height() as usize {
        return None;
    }
    #[cfg(test)]
    if FAIL_SIDE.get() == Some((rect.width(), rect.height())) {
        return None;
    }
    let row_bytes = dst_w.checked_mul(4)?;
    let mut data = Vec::new();
    data.try_reserve_exact(row_bytes.checked_mul(rows)?).ok()?;
    let src = pm.data();
    for row in 0..rows {
        let s = (y0 + row).checked_mul(src_w)?.checked_add(x0)?.checked_mul(4)?;
        data.extend_from_slice(src.get(s..s.checked_add(row_bytes)?)?);
    }
    Pixmap::from_vec(data, tiny_skia::IntSize::from_wh(rect.width(), rect.height())?)
}

impl Canvas {
    /// A transparent canvas `width` × `height` pixels; `None` for a size tiny-skia can't hold.
    pub fn new(width: u32, height: u32) -> Option<Canvas> {
        #[cfg(test)]
        if FAIL_SIDE.get() == Some((width, height)) {
            return None;
        }
        Pixmap::new(width, height).map(Canvas::from_pixmap)
    }

    /// A transparent canvas `width` × `height` pixels, reserved without aborting; `None` for a
    /// size tiny-skia can't hold or when the pixel buffer can't be allocated.
    pub(crate) fn try_new(width: u32, height: u32) -> Option<Canvas> {
        try_canvas_pixmap(width, height).map(Canvas::from_pixmap)
    }

    /// A canvas drawing onto `pm`, keeping what it has.
    pub fn from_pixmap(pm: Pixmap) -> Canvas {
        Canvas { pm, rec: None, alloc_failed: false, bands: None, pad: Pad::default(), pictured: false }
    }

    /// A canvas drawing onto `pm`, which holds a map with `pad` round it: what is drawn on it is
    /// moved by the pad, so the map's drawing lands inside it, and what lies just past the map's
    /// edges lands on the pad, for a layer's drop shadow to be cast from ([`crate::shadow`]). Its
    /// width and height are the map's; [`Canvas::into_map`] cuts the pad off.
    pub(crate) fn padded(pm: Pixmap, pad: Pad) -> Canvas {
        Canvas { pad, ..Canvas::from_pixmap(pm) }
    }

    /// The pad round the map on its pixels ([`Canvas::padded`]).
    pub(crate) fn pad(&self) -> Pad {
        self.pad
    }

    /// How far past the map what is drawn still counts, for a layer's drop shadow: a padded
    /// canvas's pad, or as far as a recording keeps past the canvas ([`Canvas::keep_past`]).
    pub(crate) fn drawn_past(&self) -> Pad {
        if self.pad.is_none() { self.rec.as_ref().map_or(Pad::default(), |r| r.past) } else { self.pad }
    }

    /// `t` followed by the move onto the map on a padded canvas ([`Canvas::padded`]).
    fn moved(&self, t: Transform) -> Transform {
        if self.pad.is_none() { t } else { t.post_translate(self.pad.left as f32, self.pad.top as f32) }
    }

    /// The map alone, the pad round it cut off ([`Canvas::padded`]), on the same pixels; a canvas
    /// without a pad as it is. `None` for a map tiny-skia can't hold.
    pub(crate) fn into_map(mut self) -> Option<Canvas> {
        self.draw_kept();
        // Pixels without part of the drawing are no layer's (a recording passes it on, placed).
        if self.alloc_failed && self.rec.is_none() {
            return None;
        }
        if self.pad.is_none() {
            return Some(self);
        }
        let (w, h) = (self.width() as usize, self.height() as usize);
        let size = tiny_skia::IntSize::from_wh(self.width(), self.height())?;
        let (across, left, top) = (self.pm.width() as usize, self.pad.left as usize, self.pad.top as usize);
        let mut data = self.pm.take();
        // Each row moved back to where it starts on the map's pixels, which is never past where
        // it was, so the rows before it are already moved.
        for row in 0..h {
            let from = ((row + top) * across + left) * 4;
            data.copy_within(from..from + w * 4, row * w * 4);
        }
        data.truncate(w * h * 4);
        Pixmap::from_vec(data, size).map(Canvas::from_pixmap)
    }

    /// A canvas `width` × `height` pixels that records (see the module).
    pub fn recording(width: u32, height: u32) -> Option<Canvas> {
        Pixmap::new(width, height).map(Canvas::recording_on)
    }

    /// A canvas `width` × `height` pixels that records, reserved without aborting; `None` for a
    /// size tiny-skia can't hold or when the pixel buffer can't be allocated.
    pub(crate) fn try_recording(width: u32, height: u32) -> Option<Canvas> {
        try_canvas_pixmap(width, height).map(Canvas::recording_on)
    }

    /// A canvas that records, with the picture `pm` on it. It takes the pixels of `pm` for its own,
    /// so a large picture isn't held twice. `None` when the picture can't be compressed, so that a
    /// map is never lost without a word; one with nothing showing is a canvas with nothing on it.
    pub(crate) fn recording_of(mut pm: Pixmap) -> Option<Canvas> {
        let picture = vector::Pixels::new(pm.as_ref());
        if picture.is_none() && pm.pixels().iter().any(|p| p.alpha() != 0) {
            return None;
        }
        pm.fill(tiny_skia::Color::TRANSPARENT);
        let mut c = Canvas::recording_on(pm);
        if let (Some(r), Some(picture)) = (&mut c.rec, picture) {
            r.drawing.image_compressed(picture, Transform::identity(), 1.0, false);
        }
        Some(c)
    }

    /// A canvas that records, the size of `pm`, which it draws onto before placing (see the
    /// module); `pm` is transparent.
    pub(crate) fn recording_on(pm: Pixmap) -> Canvas {
        let drawing = Drawing::new(pm.width() as f32, pm.height() as f32);
        Canvas {
            pm,
            rec: Some(Box::new(Recording {
                drawing,
                dirty: false,
                alloc_failed: false,
                ts: Transform::identity(),
                layer: false,
                halo: None,
                outline: None,
                hatch: None,
                decorative: false,
                past: Pad::default(),
                waiting: None,
                waiting_bytes: 0,
                feature: false,
            })),
            alloc_failed: false,
            bands: None,
            pad: Pad::default(),
            pictured: false,
        }
    }

    /// Whether it records.
    pub fn is_recording(&self) -> bool {
        self.rec.is_some()
    }

    /// Notes that a sub-picture could not be allocated, so callers must not publish this canvas.
    pub(crate) fn mark_allocation_failed(&mut self) {
        self.alloc_failed = true;
    }

    /// Whether a sub-picture could not be allocated.
    pub(crate) fn allocation_failed(&self) -> bool {
        self.alloc_failed
    }

    /// What a recording canvas's drawing would come to so far ([`Drawing::cost`]); 0 if it
    /// doesn't record.
    pub fn recorded_cost(&self) -> usize {
        self.rec.as_ref().map_or(0, |r| r.drawing.cost())
    }

    /// Whether a recording canvas refused something drawn, its drawing having grown too large
    /// ([`Drawing::overflowed`]).
    pub fn overflowed(&self) -> bool {
        self.rec.as_ref().is_some_and(|r| r.drawing.overflowed())
    }

    /// A canvas for a picture `width` × `height` pixels to be drawn and placed on this one: one
    /// that records if this one does.
    /// A padded canvas ([`Canvas::padded`]) gives one with its pad for a picture of the map's size.
    pub fn sub(&self, width: u32, height: u32) -> Option<Canvas> {
        #[cfg(test)]
        if SUB_LIMIT.with(std::cell::Cell::get).is_some_and(|n| (width as usize).saturating_mul(height as usize) > n) {
            return None;
        }
        if self.is_recording() {
            return Canvas::recording(width, height);
        }
        if !self.pad.is_none() && (width, height) == (self.width(), self.height()) {
            return Canvas::new(self.pm.width(), self.pm.height()).map(|c| Canvas { pad: self.pad, pictured: self.pictured, ..c });
        }
        Canvas::new(width, height).map(|c| Canvas { pictured: self.pictured, ..c })
    }

    /// The pixels drawn (on a recording canvas, those not yet placed).
    pub fn into_pixmap(mut self) -> Pixmap {
        self.draw_kept();
        self.pm
    }

    /// Keeps what is drawn from now on for bands, drawn on several threads (see [`crate::bands`]),
    /// on a large canvas that draws pixels. On a recording only strokes that fade along their lines
    /// wait ([`Canvas::fade`]); on a small canvas, or in the browser, nothing does. Ended by
    /// [`Canvas::end_bands`]; anything that touches the pixels meanwhile first draws what is kept,
    /// so the order stays.
    pub(crate) fn begin_bands(&mut self) {
        if self.rec.is_none() && self.bands.is_none() && crate::bands::applies(self.pm.width(), self.pm.height()) {
            self.bands = Some(Box::default());
        }
        if let Some(r) = self.rec.as_mut().filter(|_| !cfg!(target_arch = "wasm32")) {
            r.waiting.get_or_insert_default();
        }
    }

    /// Draws what is kept for bands and keeps no more ([`Canvas::begin_bands`]).
    pub(crate) fn end_bands(&mut self) {
        self.draw_kept();
        self.bands = None;
        self.make_waiting();
        if let Some(r) = &mut self.rec {
            r.waiting = None;
        }
    }

    /// Starts a feature of a layer whose features blend with each other (#2521), ending the one
    /// before: what is drawn until the next, or [`Canvas::end_features`], is composited as one
    /// picture with `blend`. Nothing for Normal, which drawing in order is. For a canvas of the
    /// layer's own; ended before its bands are.
    pub(crate) fn next_feature(&mut self, blend: Blend) {
        if blend == Blend::Normal {
            return;
        }
        if self.rec.is_some() {
            self.end_features();
            self.keep(|r| {
                r.drawing.begin_feature(blend);
                r.feature = true;
            });
            return;
        }
        // The one before is whole before what waits is measured, and drawn.
        self.end_features();
        self.draw_kept_if_full();
        self.bands.get_or_insert_default().next_feature(crate::blend_mode(blend));
    }

    /// Ends the feature begun, if any ([`Canvas::next_feature`]).
    pub(crate) fn end_features(&mut self) {
        if self.rec.as_ref().is_some_and(|r| r.feature) {
            self.keep(|r| {
                r.drawing.end_group();
                r.feature = false;
            });
        }
        if let Some(b) = &mut self.bands {
            b.end_feature();
        }
    }

    /// Lends `f` pixels to draw on within `bounds` (in this canvas's space), and how far that space
    /// is moved onto them: the canvas's own, or while a feature is kept ([`Canvas::next_feature`]) a
    /// picture of that part, which goes down with the feature.
    pub(crate) fn on_pixels(&mut self, bounds: Option<Rect>, f: impl FnOnce(&mut Pixmap, (f32, f32))) {
        let pad = (self.pad.left as f32, self.pad.top as f32);
        if !self.bands.as_ref().is_some_and(|b| b.in_feature()) {
            return f(self.pixels(), pad);
        }
        let (w, h) = (self.pm.width() as f32, self.pm.height() as f32);
        let Some(b) = bounds else { return };
        let (x0, y0) = ((b.left() + pad.0 - 1.0).max(0.0).floor(), (b.top() + pad.1 - 1.0).max(0.0).floor());
        let (x1, y1) = ((b.right() + pad.0 + 1.0).min(w).ceil(), (b.bottom() + pad.1 + 1.0).min(h).ceil());
        if !(x1 > x0 && y1 > y0) {
            return;
        }
        let Some(mut pic) = try_canvas_pixmap((x1 - x0) as u32, (y1 - y0) as u32) else {
            return self.mark_allocation_failed();
        };
        f(&mut pic, (pad.0 - x0, pad.1 - y0));
        if let Some(b) = &mut self.bands {
            b.picture(x0 as i32, y0 as i32, pic);
        }
        self.draw_kept_if_full();
    }

    /// Draws what is kept for bands, if anything, keeping on.
    fn draw_kept(&mut self) {
        let mut faded = Made::looking(self.pictured);
        // (What lacks a feature is no layer's picture.)
        if let Some(b) = &mut self.bands
            && !b.draw_faded(&mut self.pm, &mut faded)
        {
            self.mark_allocation_failed();
        }
        self.note_faded(&faded);
    }

    /// Notes what came of the pictures of strokes that fade along their lines.
    fn note_faded(&mut self, faded: &Made) {
        self.alloc_failed |= faded.failed;
        if faded.drew {
            crate::approximations::fade_pictured();
        }
    }

    /// Draws `cell`, a picture of a stroke that fades along its line: with the rest of the layer's
    /// where they wait ([`Canvas::begin_bands`]), at once elsewhere.
    pub(crate) fn fade(&mut self, cell: Cell) {
        let mut now = Some(cell);
        if let Some(b) = &mut self.bands {
            now = now.and_then(|cell| b.fade(cell, self.pad.left, self.pad.top));
            self.draw_kept_if_full();
        } else if self.rec.as_ref().is_some_and(|r| r.waiting.is_some() && r.dirty) {
            // What the pixels hold lies beneath it.
            self.flush();
        }
        let Some(cell) = now else { return };
        if let Some(r) = &mut self.rec
            && let Some(waiting) = &mut r.waiting
        {
            r.waiting_bytes += cell.bytes() + cell.width as usize * cell.height as usize * 4;
            waiting.push((cell, r.ts));
            if r.waiting_bytes >= MAX_WAITING_BYTES {
                self.make_waiting();
            }
            return;
        }
        let mut came = Made::looking(self.pictured || self.is_recording());
        if let Some(picture) = cell.picture(0..cell.height, &mut came) {
            self.draw_pixmap(cell.x, cell.y, picture.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        }
        self.note_faded(&came);
    }

    /// Makes the pictures waiting in a recording and places them, in order.
    fn make_waiting(&mut self) {
        let Some(r) = &mut self.rec else { return };
        let cells = r.waiting.as_mut().map(std::mem::take).unwrap_or_default();
        if cells.is_empty() {
            return;
        }
        r.waiting_bytes = 0;
        let mut faded = Made::looking(true);
        for (pixels, (cell, ts)) in crate::bands::compressed(cells.iter().map(|c| &c.0), &mut faded).into_iter().zip(&cells) {
            if let Some(pixels) = pixels {
                r.drawing.image_compressed(pixels, ts.pre_translate(cell.x as f32, cell.y as f32), 1.0, false);
            }
        }
        self.note_faded(&faded);
    }

    /// Draws what is kept once it has grown past its limit.
    fn draw_kept_if_full(&mut self) {
        let Some(b) = self.bands.as_mut().filter(|b| b.full()) else { return };
        if b.in_feature() {
            if let Some(own) = try_canvas_pixmap(self.pm.width(), self.pm.height()) {
                let mut faded = Made::looking(self.pictured);
                if !b.draw_within_feature(&mut self.pm, own, &mut faded) {
                    self.mark_allocation_failed();
                }
                self.note_faded(&faded);
                return;
            }
            self.mark_allocation_failed();
        }
        self.draw_kept();
    }

    /// The bytes of drawing waiting for bands.
    #[cfg(test)]
    pub(crate) fn kept_bytes(&self) -> usize {
        self.bands.as_ref().map_or(0, |b| b.bytes())
    }

    /// Draws `op` straight on the pixels, or keeps it for bands.
    pub(crate) fn pixel_op(&mut self, op: PixelOp) {
        let op = if self.pad.is_none() { op } else { op.moved(self.pad.left, self.pad.top) };
        if let Some(b) = &mut self.bands {
            b.pixels(op);
            self.draw_kept_if_full();
            return;
        }
        op.apply(&mut self.pixels().as_mut(), (0, 0));
    }

    /// What a recording canvas kept, everything drawn placed; `None` if it doesn't record, if a
    /// recorded picture failed to allocate, or if a picture drawn on it was marked as not allocated
    /// ([`Canvas::allocation_failed`]).
    pub fn into_drawing(mut self) -> Option<Drawing> {
        self.flush();
        if self.alloc_failed {
            return None;
        }
        self.rec.filter(|r| !r.alloc_failed).map(|r| r.drawing)
    }

    /// What a recording canvas kept, drawn back onto its own pixels (empty once placed) for `f`
    /// to read, then cleared: a layer's drop shadow is cast from it ([`crate::shadow`]). `None`
    /// on one that doesn't record, or when a group's own pixels couldn't be allocated.
    /// With a `pad`, it is drawn instead on pixels holding the canvas with that pad round it
    /// ([`Canvas::padded`]), reserved without aborting (`None` when they can't be, or when the
    /// pad is past what memory allows), for what it kept just past its edges to be read too.
    pub(crate) fn with_replayed<R>(&mut self, pad: Pad, f: impl FnOnce(&Pixmap) -> R) -> Option<R> {
        self.flush();
        let Some(r) = &self.rec else { return None };
        if !pad.is_none() {
            let mut padded = crate::shadow::try_padded(self.pm.width(), self.pm.height(), pad)?;
            let at = Transform::from_translate(pad.left as f32, pad.top as f32);
            return r.drawing.replay_onto(&mut padded, at).then(|| f(&padded));
        }
        let drawn = r.drawing.replay_onto(&mut self.pm, Transform::identity());
        let read = drawn.then(|| f(&self.pm));
        self.pm.fill(tiny_skia::Color::TRANSPARENT);
        read
    }

    /// Keeps `pic`, its top left at (`x`, `y`) on the canvas's pixels, beneath everything a
    /// recording canvas kept: a layer's drop shadow under its vectors ([`crate::shadow`]).
    pub(crate) fn keep_beneath(&mut self, pic: PixmapRef, x: i32, y: i32) {
        self.flush();
        if let Some(r) = &mut self.rec {
            r.drawing.image_beneath(pic, Transform::from_translate(x as f32, y as f32));
        }
    }

    /// Keeps a picture of one thing drawn (a conical gradient) as far as `past` beyond the canvas on
    /// a recording, for a layer's drop shadow to be cast from what lies just past the map's edges
    /// ([`Canvas::with_replayed`]).
    pub(crate) fn keep_past(&mut self, past: Pad) {
        if let Some(r) = &mut self.rec {
            r.past = past;
        }
    }

    /// Its width in pixels (a padded canvas's map's, [`Canvas::padded`]).
    pub fn width(&self) -> u32 {
        self.pm.width() - self.pad.left - self.pad.right
    }

    /// Its height in pixels (a padded canvas's map's).
    pub fn height(&self) -> u32 {
        self.pm.height() - self.pad.top - self.pad.bottom
    }

    /// The pixels, to read (what is kept for bands not yet drawn: [`Canvas::end_bands`] first).
    pub fn pixmap(&self) -> &Pixmap {
        &self.pm
    }

    /// The pixels, for drawing that is pixels by nature (see the module); on a padded canvas the
    /// map lies on them moved by its pad ([`Canvas::pad`]).
    pub fn pixels(&mut self) -> &mut Pixmap {
        debug_assert!(!self.bands.as_ref().is_some_and(|b| b.in_feature()), "a feature's pixels are `on_pixels`");
        self.draw_kept();
        if let Some(r) = &mut self.rec {
            r.dirty = true;
        }
        &mut self.pm
    }

    /// Fills `path` with `paint`, as `Pixmap::fill_path` does.
    pub fn fill_path(&mut self, path: &Path, paint: &Paint, rule: FillRule, transform: Transform, mask: Option<&Mask>) {
        let on_pixels = self.moved(transform);
        if mask.is_none() && self.bands.as_mut().is_some_and(|b| b.fill(path, paint, rule, on_pixels)) {
            self.draw_kept_if_full();
            return;
        }
        if self.rec.is_none() || mask.is_some() || paint.blend_mode != BlendMode::SourceOver {
            let bounds = path.bounds().transform(transform);
            self.on_pixels(bounds, |pm, (dx, dy)| pm.fill_path(path, paint, rule, transform.post_translate(dx, dy), mask));
            return;
        }
        if let Shader::SolidColor(c) = paint.shader {
            self.keep(|r| r.drawing.fill(path.clone(), Brush::Solid(c), rule, r.ts.pre_concat(transform)));
            return;
        }
        // A shader: a picture of the fill, cut to the path.
        let Some(bounds) = path.clone().transform(transform).map(|p| p.bounds()) else { return };
        let clip = Clip { path: path.clone(), rule, transform };
        self.keep_picture(bounds, Some(clip), |pm, at| pm.fill_path(path, paint, rule, at.pre_concat(transform), None));
    }

    /// Keeps `path` filled with `brush` (a gradient a PDF shades); nothing unless it records.
    pub fn fill_brush(&mut self, path: &Path, brush: Brush, rule: FillRule) {
        self.keep(|r| r.drawing.fill(path.clone(), brush, rule, r.ts));
    }

    /// Strokes `path` with `paint` and `stroke`, as `Pixmap::stroke_path` does.
    pub fn stroke_path(&mut self, path: &Path, paint: &Paint, stroke: &Stroke, transform: Transform, mask: Option<&Mask>) {
        let on_pixels = self.moved(transform);
        if mask.is_none() && self.bands.as_mut().is_some_and(|b| b.stroke(path, paint, stroke, on_pixels)) {
            self.draw_kept_if_full();
            return;
        }
        // The stroke reaches half its width past the path (a mitre further), scaled as the path.
        let bounds = || {
            let (sx, sy) = transform.get_scale();
            let reach = stroke.width.max(1.0) * stroke.miter_limit.max(1.0) * sx.max(sy).max(1.0);
            path.bounds().transform(transform)?.outset(reach, reach)
        };
        if self.rec.is_none() || mask.is_some() || paint.blend_mode != BlendMode::SourceOver {
            self.on_pixels(bounds(), |pm, (dx, dy)| pm.stroke_path(path, paint, stroke, transform.post_translate(dx, dy), mask));
            return;
        }
        if let Shader::SolidColor(c) = paint.shader {
            // Dashes are cut from the path as tiny-skia cuts them, and kept as the pieces.
            let dashed = match &stroke.dash {
                Some(d) => path.dash(d, 1.0),
                None => Some(path.clone()),
            };
            let Some(kept) = dashed else { return };
            let style =
                vector::Stroke { width: stroke.width, cap: stroke.line_cap, join: stroke.line_join, miter_limit: stroke.miter_limit };
            self.keep(|r| r.drawing.stroke(kept, c, style, r.ts.pre_concat(transform)));
            return;
        }
        let Some(bounds) = bounds() else { return };
        self.keep_picture(bounds, None, |pm, at| pm.stroke_path(path, paint, stroke, at.pre_concat(transform), None));
    }

    /// Fills `rect` with `paint`, as `Pixmap::fill_rect` does.
    pub fn fill_rect(&mut self, rect: Rect, paint: &Paint, transform: Transform, mask: Option<&Mask>) {
        let on_pixels = self.moved(transform);
        if mask.is_none() && self.bands.as_mut().is_some_and(|b| b.rect(rect, paint, on_pixels)) {
            self.draw_kept_if_full();
            return;
        }
        if self.rec.is_none() {
            let bounds = rect.transform(transform);
            self.on_pixels(bounds, |pm, (dx, dy)| pm.fill_rect(rect, paint, transform.post_translate(dx, dy), mask));
            return;
        }
        self.fill_path(&PathBuilder::from_rect(rect), paint, FillRule::Winding, transform, mask);
    }

    /// Draws `pixmap` with its top left at (`x`, `y`) moved by `transform`, as
    /// `Pixmap::draw_pixmap` does.
    pub fn draw_pixmap(&mut self, x: i32, y: i32, pixmap: PixmapRef, paint: &PixmapPaint, transform: Transform, mask: Option<&Mask>) {
        let on_pixels = self.moved(transform);
        if mask.is_none() && self.bands.as_mut().is_some_and(|b| b.pixmap(x, y, pixmap, paint, on_pixels)) {
            self.draw_kept_if_full();
            return;
        }
        let blend = blend_of(paint.blend_mode);
        if self.rec.is_none() || mask.is_some() || blend.is_none() {
            let bounds = Rect::from_xywh(x as f32, y as f32, pixmap.width() as f32, pixmap.height() as f32);
            let bounds = bounds.and_then(|b| b.transform(transform));
            let mut drew = true;
            self.on_pixels(bounds, |pm, (dx, dy)| {
                drew = crate::color_blend::draw_pixmap(&mut pm.as_mut(), x, y, pixmap, paint, transform.post_translate(dx, dy), mask);
            });
            if !drew {
                self.mark_allocation_failed();
            }
            return;
        }
        let at = transform.pre_translate(x as f32, y as f32);
        let smooth = paint.quality != tiny_skia::FilterQuality::Nearest;
        let (opacity, blend) = (paint.opacity, blend.unwrap_or_default());
        self.keep(|r| {
            let at = r.ts.pre_concat(at);
            if blend == Blend::Normal {
                r.drawing.image(pixmap, at, opacity, smooth);
            } else {
                let mut one = Drawing::new(r.drawing.width, r.drawing.height);
                one.image(pixmap, at, opacity, smooth);
                r.drawing.place(one, Transform::identity(), 1.0, blend, None);
            }
        });
    }

    /// Draws `pixmap` moved by `transform`, as [`Canvas::draw_pixmap`] does, for a picture drawn
    /// in many places (a picture marker at each point): a recording canvas keeps `pixels`, the
    /// same pixels already compressed, which a writer keeps once ([`Drawing::shared_image`]).
    pub(crate) fn draw_shared(
        &mut self,
        pixmap: &Arc<Pixmap>,
        pixels: Option<&Arc<vector::Pixels>>,
        paint: &PixmapPaint,
        transform: Transform,
    ) {
        // Kept for bands as the shared pixmap, not a copy for each place.
        let on_pixels = self.moved(transform);
        if let Some(b) = &mut self.bands {
            b.shared_pixmap(pixmap, paint, on_pixels);
            self.draw_kept_if_full();
            return;
        }
        let pixmap = Pixmap::as_ref(pixmap);
        let Some(pixels) = pixels.filter(|_| self.rec.is_some() && blend_of(paint.blend_mode) == Some(Blend::Normal)) else {
            self.draw_pixmap(0, 0, pixmap, paint, transform, None);
            return;
        };
        let smooth = paint.quality != tiny_skia::FilterQuality::Nearest;
        let opacity = paint.opacity;
        self.keep(|r| r.drawing.shared_image(pixels, r.ts.pre_concat(transform), opacity, smooth));
    }

    /// Covers the whole canvas with `color`.
    pub fn fill(&mut self, color: Color) {
        if self.rec.is_none() {
            self.pixels().fill(color);
            return;
        }
        let Some(r) = Rect::from_xywh(0.0, 0.0, self.width() as f32, self.height() as f32) else { return };
        self.keep(|rec| rec.drawing.fill(PathBuilder::from_rect(r), Brush::Solid(color), FillRule::Winding, rec.ts));
    }

    /// Keeps a run of glyphs, its transform taken from this canvas's space; nothing unless it
    /// records.
    pub fn glyphs(&mut self, mut run: GlyphRun) {
        self.keep(|r| {
            // Level however the run leans: its own shear, before this canvas places it.
            let lean = run.transform.kx;
            run.transform = r.ts.pre_concat(run.transform);
            run.halo = run.halo.or(r.halo);
            // A halo's copy keeps none: see `GlyphRun::drawn_outline`.
            run.outline = run.outline.or(r.outline);
            run.hatch = run.hatch.or(r.hatch.map(|h| vector::GlyphHatch { slant: lean, ..h }));
            run.decorative |= r.decorative;
            r.drawing.glyphs(run);
        });
    }

    /// Draws another visual strike of existing text. Its recorded glyphs remain visible but
    /// are marked as decoration for PDF selection and SVG accessibility.
    pub fn decoration(&mut self, f: impl FnOnce(&mut Canvas)) {
        let old = self.rec.as_ref().map(|r| r.decorative);
        if let Some(r) = &mut self.rec {
            r.decorative = true;
        }
        f(self);
        if let (Some(r), Some(old)) = (&mut self.rec, old) {
            r.decorative = old;
        }
    }

    /// Draws with `f`, what is kept moved by `t` (from `f`'s space to this canvas's); for drawing
    /// placed with a transform where a canvas that draws pixels would draw a picture and place it.
    /// What `f` draws on the pixels is not moved.
    pub fn with_transform(&mut self, t: Transform, f: impl FnOnce(&mut Canvas)) {
        let old = self.rec.as_ref().map(|r| r.ts);
        if let Some(r) = &mut self.rec {
            r.ts = r.ts.pre_concat(t);
        }
        f(self);
        if let (Some(r), Some(old)) = (&mut self.rec, old) {
            r.ts = old;
        }
    }

    /// Draws with `f` as a halo `width` wide (#1815): the glyphs it keeps are a halo's copy of the
    /// text, filled and stroked that wide (see [`vector::GlyphRun::halo`]), so a PDF writes the
    /// halo as text too. Only a recording keeps halos so; a canvas that draws pixels runs `f`. A
    /// width that isn't a positive number is no halo: nothing is drawn, as on the pixels.
    pub fn halo(&mut self, width: f32, f: impl FnOnce(&mut Canvas)) {
        if !(width.is_finite() && width > 0.0) {
            return;
        }
        let old = self.rec.as_mut().map(|r| r.halo.replace(width));
        f(self);
        if let (Some(r), Some(old)) = (&mut self.rec, old) {
            r.halo = old;
        }
    }

    /// Draws with `f`, the glyphs it keeps outlined as `outline` says (#3459), so a PDF writes the
    /// outline as the text's own stroke. Only a recording keeps outlines so; a canvas that draws
    /// pixels runs `f`, and its caller strokes the outline itself.
    pub fn outlined(&mut self, outline: vector::GlyphOutline, f: impl FnOnce(&mut Canvas)) {
        let old = self.rec.as_mut().map(|r| r.outline.replace(outline));
        f(self);
        if let (Some(r), Some(old)) = (&mut self.rec, old) {
            r.outline = old;
        }
    }

    /// Draws with `f`, the glyphs it keeps hatched as `hatch` says (#3459), so a PDF writes the
    /// lines clipped to the text. Only a recording keeps hatches so; a canvas that draws pixels
    /// runs `f`, and its caller draws the lines itself.
    pub fn hatched(&mut self, hatch: vector::GlyphHatch, f: impl FnOnce(&mut Canvas)) {
        let old = self.rec.as_mut().map(|r| r.hatch.replace(hatch));
        f(self);
        if let (Some(r), Some(old)) = (&mut self.rec, old) {
            r.hatch = old;
        }
    }

    /// Draws with `f` as one group composited at `opacity` (so what `f` draws overlapping shows
    /// once); a canvas that draws pixels runs `f` on itself, for callers that only group what
    /// they record.
    pub fn group(&mut self, opacity: f32, f: impl FnOnce(&mut Canvas)) {
        if self.rec.is_none() {
            f(self);
            return;
        }
        self.keep(|r| r.drawing.begin_group(opacity, Blend::Normal, None));
        f(self);
        self.keep(|r| r.drawing.end_group());
    }

    /// Ends the layer set before, if any, and keeps what is drawn from now on in a layer named
    /// `name` (none for `None`): a layout element, a map layer, its labels (#1815). Only a
    /// recording keeps layers; they change nothing drawn. Layers set this way don't nest: each
    /// ends the one before, so a caller can set one at the top of a loop that may `continue`.
    pub fn layer(&mut self, name: Option<&str>) {
        self.set_layer(name.map(|n| (n, None)));
    }

    /// [`Canvas::layer`] for a layer identified by `id` as well as named (see
    /// [`vector::Group::layer_id`]): a map layer's, or its labels', whose runs make one layer.
    pub fn layer_with_id(&mut self, name: &str, id: u64) {
        self.set_layer(Some((name, Some(id))));
    }

    fn set_layer(&mut self, layer: Option<(&str, Option<u64>)>) {
        self.keep(|r| {
            if std::mem::take(&mut r.layer) {
                r.drawing.end_group();
            }
            if let Some((name, id)) = layer {
                r.drawing.begin_layer(name, id);
                r.layer = true;
            }
        });
    }

    /// Places `child` on this one as a group: moved by `transform`, composited with `opacity` and
    /// `blend`, inside `clip` (in this canvas's space). `child` comes from [`Canvas::sub`] (or
    /// draws pixels), so it records only when this canvas does: its recording is placed on this
    /// one's, its pixels on these pixels.
    pub fn place(&mut self, mut child: Canvas, transform: Transform, opacity: f32, blend: Blend, clip: Option<Clip>) {
        child.draw_kept();
        if child.allocation_failed() {
            self.mark_allocation_failed();
        }
        if self.rec.is_none() || !child.is_recording() {
            let paint = PixmapPaint { opacity, blend_mode: crate::blend_mode(blend), quality: tiny_skia::FilterQuality::Bilinear };
            // Cut to `clip` as the recording is: a mask the size of these pixels.
            let mask = match &clip {
                Some(c) => {
                    let Some(mut m) = Mask::new(self.pm.width(), self.pm.height()) else { return };
                    m.fill_path(&c.path, c.rule, true, self.moved(c.transform));
                    Some(m)
                }
                None => None,
            };
            // A padded child's pixels are moved back onto its map, then onto this one's.
            let at = self.moved(transform).pre_translate(-(child.pad.left as f32), -(child.pad.top as f32));
            if !crate::color_blend::draw_pixmap(&mut self.pixels().as_mut(), 0, 0, child.pm.as_ref(), &paint, at, mask.as_ref()) {
                self.mark_allocation_failed();
            }
            return;
        }
        let Some(drawing) = child.into_drawing() else {
            if let Some(r) = &mut self.rec {
                r.alloc_failed = true;
            }
            return;
        };
        self.keep(|r| {
            let clip = clip.map(|c| Clip { transform: r.ts.pre_concat(c.transform), ..c });
            r.drawing.place(drawing, r.ts.pre_concat(transform), opacity, blend, clip);
        });
    }

    /// Places what the pixels hold, if anything, then runs `f` on the recording.
    fn keep(&mut self, f: impl FnOnce(&mut Recording)) {
        self.flush();
        if let Some(r) = &mut self.rec {
            f(r);
        }
    }

    /// Keeps a picture of one thing drawn by `draw` (given where the picture's pixels lie), over
    /// `bounds` on the canvas, inside `clip`.
    fn keep_picture(&mut self, bounds: Rect, clip: Option<Clip>, draw: impl FnOnce(&mut Pixmap, Transform)) {
        let (w, h) = (self.width() as f32, self.height() as f32);
        // Cut to the canvas (and as far past it as kept, `keep_past`), unless drawn under a
        // transform (its space isn't the canvas's), where it is held to the canvas's size.
        let moved = self.rec.as_ref().is_some_and(|r| !r.ts.is_identity());
        let past = self.rec.as_ref().map_or(Pad::default(), |r| r.past);
        let (lo_x, lo_y, hi_x, hi_y) = if moved {
            (bounds.left(), bounds.top(), bounds.left() + w, bounds.top() + h)
        } else {
            (-(past.left as f32), -(past.top as f32), w + past.right as f32, h + past.bottom as f32)
        };
        let (x0, y0) = (bounds.left().max(lo_x).floor(), bounds.top().max(lo_y).floor());
        let (x1, y1) = (bounds.right().min(hi_x).ceil(), bounds.bottom().min(hi_y).ceil());
        if !(x0.is_finite() && y0.is_finite() && x1 > x0 && y1 > y0) {
            return;
        }
        let Some(mut pic) = try_canvas_pixmap((x1 - x0) as u32, (y1 - y0) as u32) else {
            if let Some(r) = &mut self.rec {
                r.alloc_failed = true;
            }
            return;
        };
        draw(&mut pic, Transform::from_translate(-x0, -y0));
        self.keep(|r| match clip {
            Some(c) => {
                let mut one = Drawing::new(r.drawing.width, r.drawing.height);
                one.image(pic.as_ref(), Transform::from_translate(x0, y0), 1.0, true);
                let c = Clip { transform: r.ts.pre_concat(c.transform), ..c };
                r.drawing.place(one, r.ts, 1.0, Blend::Normal, Some(c));
            }
            None => r.drawing.image(pic.as_ref(), r.ts.pre_concat(Transform::from_translate(x0, y0)), 1.0, true),
        });
    }

    /// Places what the pixels hold since they were last placed, cropped to it, and clears them.
    fn flush(&mut self) {
        self.make_waiting();
        let Some(r) = &mut self.rec else { return };
        if !r.dirty {
            return;
        }
        r.dirty = false;
        let w = self.pm.width() as usize;
        let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
        for (i, p) in self.pm.pixels().iter().enumerate() {
            if p.alpha() > 0 {
                let (x, y) = (i % w, i / w);
                (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
            }
        }
        if x0 <= x1
            && let Some(rect) = IntRect::from_ltrb(x0 as i32, y0 as i32, x1 as i32 + 1, y1 as i32 + 1)
        {
            let Some(pic) = try_clone_rect(&self.pm, rect) else {
                r.alloc_failed = true;
                return;
            };
            // In the canvas's own pixels: drawing on them isn't moved by a transform.
            r.drawing.image(pic.as_ref(), Transform::from_translate(x0 as f32, y0 as f32), 1.0, true);
            // Cleared where it was drawn: everything else is still transparent.
            for row in self.pm.pixels_mut().chunks_mut(w).skip(y0).take(y1 + 1 - y0) {
                if let Some(cells) = row.get_mut(x0..=x1) {
                    cells.fill(tiny_skia::PremultipliedColorU8::TRANSPARENT);
                }
            }
        }
    }
}

/// The blend a recording keeps for tiny-skia's `mode`; `None` for one it can't.
fn blend_of(mode: BlendMode) -> Option<Blend> {
    Some(match mode {
        BlendMode::SourceOver => Blend::Normal,
        BlendMode::Multiply => Blend::Multiply,
        BlendMode::Screen => Blend::Screen,
        BlendMode::Plus => Blend::Add,
        BlendMode::Overlay => Blend::Overlay,
        BlendMode::SoftLight => Blend::SoftLight,
        BlendMode::HardLight => Blend::HardLight,
        BlendMode::Color => Blend::Color,
        BlendMode::Luminosity => Blend::Luminosity,
        BlendMode::Darken => Blend::Darken,
        BlendMode::Lighten => Blend::Lighten,
        BlendMode::Difference => Blend::Difference,
        _ => return None,
    })
}

/// Lends `pm` to a canvas for `f` (tests that draw onto a pixmap and then read it).
#[cfg(test)]
pub(crate) fn with_canvas<R>(pm: &mut Pixmap, f: impl FnOnce(&mut Canvas) -> R) -> R {
    let empty = Pixmap::new(1, 1).expect("a 1 × 1 pixmap");
    let mut c = Canvas::from_pixmap(std::mem::replace(pm, empty));
    let r = f(&mut c);
    *pm = c.into_pixmap();
    r
}

#[cfg(test)]
thread_local! {
    /// The pixels a sub-canvas ([`Canvas::sub`]) may hold, set for a test.
    pub(crate) static SUB_LIMIT: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// Caps [`Canvas::sub`] to a pixel count on this thread until dropped (tests).
#[cfg(test)]
pub(crate) struct SubLimit(Option<usize>);

#[cfg(test)]
impl SubLimit {
    /// Caps [`Canvas::sub`] to at most `pixels` pixels on this thread until dropped.
    pub(crate) fn set(pixels: usize) -> Self {
        Self(SUB_LIMIT.with(|l| l.replace(Some(pixels))))
    }
}

#[cfg(test)]
impl Drop for SubLimit {
    fn drop(&mut self) {
        SUB_LIMIT.with(|l| l.set(self.0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vector::Item;

    fn square(x: f32) -> Path {
        PathBuilder::from_rect(Rect::from_xywh(x, 10.0, 20.0, 20.0).unwrap())
    }

    fn solid(r: u8) -> Paint<'static> {
        let mut p = Paint::default();
        p.set_color_rgba8(r, 0, 0, 255);
        p
    }

    /// What a padded canvas draws (a layer casting a drop shadow, #3734), its pad cut off, is what
    /// a plain canvas the map's size draws: paths, pictures, pixel work, a placed child cut to a
    /// clip, and text written on its pixels, halos included.
    #[test]
    fn a_padded_canvas_cut_to_its_map_draws_as_a_plain_one() {
        use crate::text::{Align, Face};
        let black = rustgis_map::Rgba::rgb(0, 0, 0);
        let italic = Face { bold: false, italic: true, serif: false, family: None };
        let draw = |c: &mut Canvas| {
            c.fill_path(&square(-5.0), &solid(200), FillRule::Winding, Transform::identity(), None);
            let thick = Stroke { width: 3.0, ..Stroke::default() };
            c.stroke_path(&square(30.0), &solid(90), &thick, Transform::from_translate(0.5, 0.5), None);
            let mut pic = Pixmap::new(6, 6).unwrap();
            pic.fill(Color::from_rgba8(10, 200, 30, 255));
            c.draw_pixmap(50, 40, pic.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
            c.pixel_op(PixelOp::Splat { cx: 70.5, cy: 12.5, color: rustgis_map::Rgba::rgb(0, 0, 255), coverage: 1.0 });
            let mut child = c.sub(c.width(), c.height()).unwrap();
            child.fill_path(&square(55.0), &solid(40), FillRule::Winding, Transform::identity(), None);
            let cut = PathBuilder::from_rect(Rect::from_xywh(60.0, 10.0, 10.0, 30.0).unwrap());
            c.place(
                child,
                Transform::identity(),
                1.0,
                Blend::Normal,
                Some(Clip { path: cut, rule: FillRule::Winding, transform: Transform::identity() }),
            );
            crate::text::text_at(c, "Ag 12", 40.0, 60.0, 14.0, black, false, Align::Center, true);
            crate::text::styled_at(c, "Italic", 4.0, 72.0, 14.0, black, italic, 0.0);
            crate::text::styled_halo_at(c, "Halo", 60.0, 72.0, 14.0, italic, 0.0, (rustgis_map::Rgba::rgb(255, 255, 0), 1.0), 1.0);
        };
        let mut plain = Canvas::new(100, 80).unwrap();
        draw(&mut plain);
        let pad = Pad { left: 9, top: 7, right: 5, bottom: 11 };
        let mut padded = Canvas::padded(Pixmap::new(114, 98).unwrap(), pad);
        draw(&mut padded);
        let cut = padded.into_map().unwrap();
        assert_eq!((cut.width(), cut.height()), (100, 80));
        let plain = plain.into_pixmap();
        let differ = cut.pixmap().pixels().iter().zip(plain.pixels()).filter(|(a, b)| a != b).count();
        assert_eq!(differ, 0, "pixels that differ");
        assert!(plain.pixels().iter().filter(|p| p.alpha() > 0).count() > 1000, "something was drawn");
    }

    #[test]
    fn a_recording_keeps_paths_as_vectors_and_pixels_as_pictures_in_order() {
        let mut c = Canvas::recording(100, 50).unwrap();
        c.fill_path(&square(0.0), &solid(200), FillRule::Winding, Transform::identity(), None);
        // Drawn on the pixels (a raster, say): placed as a picture before what comes next.
        c.pixels().fill_rect(Rect::from_xywh(40.0, 10.0, 5.0, 5.0).unwrap(), &solid(10), Transform::identity(), None);
        let dashed = Stroke { width: 2.0, dash: tiny_skia::StrokeDash::new(vec![4.0, 4.0], 0.0), ..Stroke::default() };
        c.stroke_path(&square(50.0), &solid(30), &dashed, Transform::identity(), None);
        // A hatch or gradient: a picture of the fill alone, cut to the path.
        let shader = tiny_skia::LinearGradient::new(
            tiny_skia::Point::from_xy(0.0, 0.0),
            tiny_skia::Point::from_xy(100.0, 0.0),
            vec![tiny_skia::GradientStop::new(0.0, Color::BLACK), tiny_skia::GradientStop::new(1.0, Color::WHITE)],
            tiny_skia::SpreadMode::Repeat,
            Transform::identity(),
        )
        .unwrap();
        c.fill_path(&square(75.0), &Paint { shader, ..Paint::default() }, FillRule::Winding, Transform::identity(), None);
        assert!(!c.overflowed());
        let (_, _, items) = c.into_drawing().unwrap().finish();
        let kinds: Vec<&str> = items
            .iter()
            .map(|i| match i {
                Item::Fill { .. } => "fill",
                Item::Stroke { .. } => "stroke",
                Item::Image(_) => "picture",
                Item::Group(g) if g.clip.is_some() => "clipped",
                _ => "other",
            })
            .collect();
        assert_eq!(kinds, ["fill", "picture", "stroke", "clipped"]);
        let Item::Image(pic) = &items[1] else { panic!("the item expected") };
        assert_eq!(
            (pic.pixels.width, pic.pixels.height, pic.transform.tx, pic.transform.ty),
            (5, 5, 40.0, 10.0),
            "cropped to what was drawn"
        );
        let Item::Stroke { path, stroke, .. } = &items[2] else { panic!("the item expected") };
        // The dashes cut from the square's 80 px outline, kept solid.
        assert!(stroke.width == 2.0 && path.segments().filter(|s| matches!(s, tiny_skia::PathSegment::MoveTo(_))).count() == 10);
    }

    #[test]
    fn placing_pixels_keeps_inside_the_clip() {
        let mut c = Canvas::new(40, 20).unwrap();
        let mut child = c.sub(40, 20).unwrap();
        child.pixels().fill(Color::from_rgba8(200, 0, 0, 255));
        let clip = Clip {
            path: PathBuilder::from_rect(Rect::from_xywh(0.0, 0.0, 20.0, 20.0).unwrap()),
            rule: FillRule::Winding,
            transform: Transform::identity(),
        };
        c.place(child, Transform::identity(), 1.0, Blend::Normal, Some(clip));
        let pm = c.into_pixmap();
        assert_eq!(pm.pixel(5, 10).map(|p| p.alpha()), Some(255), "inside the clip");
        assert_eq!(pm.pixel(30, 10).map(|p| p.alpha()), Some(0), "outside the clip");
    }

    #[test]
    fn placing_pixels_cuts_to_the_clip_where_its_own_transform_puts_it() {
        let mut c = Canvas::new(40, 20).unwrap();
        let mut child = c.sub(10, 20).unwrap();
        child.pixels().fill(Color::from_rgba8(200, 0, 0, 255));
        // The clip covers x 20 to 30, the child x 15 to 25: only 20 to 25 is drawn.
        let clip = Clip {
            path: PathBuilder::from_rect(Rect::from_xywh(0.0, 0.0, 10.0, 20.0).unwrap()),
            rule: FillRule::Winding,
            transform: Transform::from_translate(20.0, 0.0),
        };
        c.place(child, Transform::from_translate(15.0, 0.0), 1.0, Blend::Normal, Some(clip));
        let pm = c.into_pixmap();
        let alpha = |x| pm.pixel(x, 10).map(|p| p.alpha());
        assert_eq!(alpha(22), Some(255), "the child inside the clip");
        assert_eq!(alpha(17), Some(0), "the child outside the clip");
        assert_eq!(alpha(27), Some(0), "the clip past the child");
    }

    /// Features kept for bands are each composited whole, whatever they are drawn with: the same as
    /// each drawn on a canvas of its own and placed, but for the edges a band cuts.
    #[test]
    fn features_kept_for_bands_are_composited_whole() {
        let sprite = Arc::new({
            let mut p = Pixmap::new(9, 9).unwrap();
            p.fill(Color::from_rgba8(0, 90, 40, 150));
            p
        });
        let see_through = |r, g, b| {
            let mut p = solid(r);
            p.set_color_rgba8(r, g, b, 140);
            p
        };
        // Feature `n`, drawn in one of the ways the renderer has, across the edges and band 1 and 2.
        let feature = |c: &mut Canvas, n: usize| {
            let at = Transform::from_translate((n * 37 % 110) as f32 - 12.0, (n * 53 % 280) as f32 - 12.0);
            let path = PathBuilder::from_rect(Rect::from_xywh(0.0, 0.0, 34.0, 30.0).unwrap());
            let (x, y) = (at.tx as i64, at.ty as i64);
            match n % 6 {
                0 => c.fill_path(&path, &see_through(90, 40, 20), FillRule::Winding, at, None),
                1 => {
                    c.fill_path(&path, &see_through(20, 70, 90), FillRule::Winding, at, None);
                    c.stroke_path(&path, &see_through(90, 90, 0), &Stroke { width: 6.0, ..Stroke::default() }, at, None);
                }
                2 => c.pixel_op(PixelOp::Sprite { pixmap: sprite.clone(), x, y }),
                3 => {
                    let color = rustgis_map::Rgba::new(200, 100, 50, 200);
                    c.pixel_op(PixelOp::Splat { cx: at.tx + 9.3, cy: at.ty + 9.6, color, coverage: 0.7 });
                }
                // A pattern can't be kept: a picture of it is.
                4 => {
                    let quality = tiny_skia::FilterQuality::Nearest;
                    let tile = Pixmap::as_ref(&sprite);
                    let shader = tiny_skia::Pattern::new(tile, tiny_skia::SpreadMode::Repeat, quality, 1.0, Transform::identity());
                    c.fill_path(&path, &Paint { shader, ..see_through(0, 0, 0) }, FillRule::Winding, at, None);
                    c.pixel_op(PixelOp::Sprite { pixmap: sprite.clone(), x: x + 5, y: y + 5 });
                }
                _ => c.on_pixels(path.bounds().transform(at), |pm, (dx, dy)| {
                    pm.fill_path(&path, &see_through(60, 0, 80), FillRule::Winding, at.post_translate(dx, dy), None);
                }),
            }
        };
        for pad in [Pad::default(), Pad { left: 7, top: 5, right: 3, bottom: 2 }] {
            for blend in Blend::ALL.into_iter().filter(|b| *b != Blend::Normal) {
                let pm = || Pixmap::new(120 + pad.left + pad.right, 300 + pad.top + pad.bottom).unwrap();
                let mut kept = Canvas::padded(pm(), pad);
                let mut want = Canvas::padded(pm(), pad);
                for n in 0..60 {
                    kept.next_feature(blend);
                    feature(&mut kept, n);
                    let mut own = Canvas::padded(pm(), pad);
                    feature(&mut own, n);
                    want.place(own, Transform::identity(), 1.0, blend, None);
                }
                kept.end_features();
                kept.fill_path(
                    &PathBuilder::from_circle(50.0, 50.0, 9.0).unwrap(),
                    &solid(9),
                    FillRule::Winding,
                    Transform::identity(),
                    None,
                );
                want.fill_path(
                    &PathBuilder::from_circle(50.0, 50.0, 9.0).unwrap(),
                    &solid(9),
                    FillRule::Winding,
                    Transform::identity(),
                    None,
                );
                kept.end_bands();
                let (kept, want) = (kept.into_pixmap(), want.into_pixmap());
                let worst = kept.data().iter().zip(want.data()).map(|(a, b)| a.abs_diff(*b)).max();
                assert!(worst <= Some(3), "{blend:?}, pad {pad:?}: {worst:?} apart");
            }
        }
    }

    /// A feature that is one thin line blends with the others, not with itself where it crosses
    /// itself; one whose picture there is no memory for leaves no layer to composite.
    #[test]
    fn a_thin_line_is_one_feature_and_a_missing_picture_refuses_the_layer() {
        let mut pb = PathBuilder::new();
        for (from, to) in [((2.0, 10.5), (38.0, 10.5)), ((20.5, 2.0), (20.5, 28.0)), ((2.0, 10.5), (38.0, 10.5))] {
            pb.move_to(from.0, from.1);
            pb.line_to(to.0, to.1);
        }
        let (line, paint) = (pb.finish().unwrap(), solid(60));
        let drawn = |blend| {
            let mut c = Canvas::new(40, 30).unwrap();
            c.next_feature(blend);
            c.stroke_path(&line, &paint, &Stroke::default(), Transform::identity(), None);
            c.end_bands();
            c.into_map().unwrap().into_pixmap()
        };
        assert!(drawn(Blend::Add) == drawn(Blend::Normal));

        let mut c = Canvas::new(40, 30).unwrap();
        c.next_feature(Blend::Add);
        FAIL_SIDE.set(Some((12, 12)));
        c.on_pixels(Rect::from_xywh(5.0, 5.0, 10.0, 10.0), |_, _| panic!("no pixels to lend"));
        FAIL_SIDE.set(None);
        assert!(c.into_map().is_none());

        // Nor for the picture its two shapes are composited as, when what waits is drawn: by the
        // layer's end, or before it for want of room.
        for pad in [Pad::default(), Pad { left: 7, top: 5, right: 3, bottom: 2 }] {
            for full in [false, true] {
                let mut c = Canvas::padded(Pixmap::new(40 + pad.left + pad.right, 30 + pad.top + pad.bottom).unwrap(), pad);
                c.next_feature(Blend::Add);
                c.stroke_path(&line, &paint, &Stroke::default(), Transform::identity(), None);
                c.stroke_path(&line, &paint, &Stroke::default(), Transform::identity(), None);
                crate::bands::NO_PICTURES.set(true);
                if full {
                    c.draw_kept();
                }
                let map = c.into_map();
                crate::bands::NO_PICTURES.set(false);
                assert!(map.is_none(), "pad {pad:?}, full {full}");
            }
        }
    }

    /// Every blend a layer can have is kept by a recording: one it couldn't would draw a picture as
    /// if nothing were beneath it.
    #[test]
    fn a_recording_keeps_every_blend() {
        for b in Blend::ALL {
            assert_eq!(blend_of(crate::blend_mode(b)), Some(b), "{b:?}");
        }
    }

    /// A halo of no width, or of one that isn't a number, draws nothing (#1815): not a copy of
    /// the text in the halo's colour set as plain text.
    #[test]
    fn a_halo_of_no_width_draws_nothing() {
        let font = crate::text::label_font().unwrap();
        let run = || GlyphRun {
            font,
            size: 12.0,
            color: Color::WHITE,
            transform: Transform::identity(),
            glyphs: vec![crate::vector::Glyph { id: ab_glyph::Font::glyph_id(font, 'A'), x: 0.0, ch: 'A' }],
            halo: None,
            decorative: false,
            outline: None,
            hatch: None,
        };
        for width in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            let mut c = Canvas::recording(40, 20).unwrap();
            c.halo(width, |c| c.glyphs(run()));
            assert!(c.into_drawing().unwrap().is_empty(), "{width}");
        }
        let mut c = Canvas::recording(40, 20).unwrap();
        c.halo(2.0, |c| c.glyphs(run()));
        let (_, _, items) = c.into_drawing().unwrap().finish();
        assert!(matches!(items.as_slice(), [Item::Glyphs(r)] if r.halo == Some(2.0)));
    }

    #[test]
    fn a_label_keeps_its_halo_as_text_and_its_text_once() {
        let label = crate::PlacedLabel {
            text: "Memphis".into(),
            x: 50.0,
            y: 25.0,
            size: 12.0,
            color: rustgis_map::Rgba::rgb(20, 20, 20),
            halo: Some(rustgis_map::Rgba::rgb(255, 255, 255)),
            halo_width: None,
            bold: false,
            icon: None,
            align: 0.0,
            framed: false,
            italic: false,
            spacing: 0.0,
            font: None,
            line_align: rustgis_map::layout::TextAlign::Left,
            angle: Some(0.5),
            collide: Default::default(),
            glyphs: Vec::new(),
            background: None,
        };
        let mut c = Canvas::recording(100, 50).unwrap();
        crate::text::draw(&mut c, &label, 1.0);
        let (_, _, items) = c.into_drawing().unwrap().finish();
        let [Item::Group(halo), Item::Glyphs(run)] = items.as_slice() else { panic!("a halo and the text") };
        // The halo (#1815): a copy of the text under it, its glyphs filled and stroked twice the
        // halo's reach (1.2 points) wide, opaque, in one coat.
        let [Item::Glyphs(copy)] = halo.items.as_slice() else { panic!("the halo as a run of glyphs") };
        assert_eq!(copy.halo, Some(2.4));
        assert_eq!(copy.color, tiny_skia::Color::WHITE);
        assert_eq!((copy.glyphs.as_slice(), copy.transform), (run.glyphs.as_slice(), run.transform), "the text's own glyphs, where it is");
        assert_eq!((run.halo, run.glyphs.iter().map(|g| g.ch).collect::<String>().as_str()), (None, "Memphis"));
        // Turned with the label, not drawn as a turned picture.
        assert!(run.transform.ky.abs() > 0.1);
        // A halo of no width draws nothing, as on the pixels.
        let mut c = Canvas::recording(100, 50).unwrap();
        crate::text::draw(&mut c, &crate::PlacedLabel { halo_width: Some(0.0), ..label }, 1.0);
        let (_, _, items) = c.into_drawing().unwrap().finish();
        assert!(matches!(items.as_slice(), [Item::Glyphs(_)]));
    }

    #[test]
    fn impossible_canvas_allocation_returns_none_without_aborting() {
        // 500M × 500M × 4 bytes = 1e18 < isize::MAX on 64-bit, within tiny-skia's width limit
        // (i32::MAX / 4 = 536,870,911), so this reaches Vec::try_reserve_exact and fails cleanly.
        assert!(Canvas::try_new(500_000_000, 500_000_000).is_none());
        assert!(Canvas::try_recording(500_000_000, 500_000_000).is_none());
    }

    #[test]
    fn clone_rect_refuses_a_right_or_bottom_edge_past_the_source() {
        let pm = Pixmap::new(10, 8).unwrap();
        let past_right = IntRect::from_xywh(8, 2, 3, 2).unwrap();
        let past_bottom = IntRect::from_xywh(2, 7, 3, 2).unwrap();
        assert!(try_clone_rect(&pm, past_right).is_none());
        assert!(try_clone_rect(&pm, past_bottom).is_none());
    }

    #[test]
    fn placing_a_marked_child_draws_it_and_marks_the_parent() {
        let mut parent = Canvas::new(8, 8).unwrap();
        let mut child = Canvas::new(8, 8).unwrap();
        child.pixels().fill(Color::from_rgba8(20, 40, 80, 255));
        child.mark_allocation_failed();
        parent.place(child, Transform::identity(), 1.0, Blend::Normal, None);
        assert_eq!(parent.pixmap().pixel(3, 4), Some(tiny_skia::PremultipliedColorU8::from_rgba(20, 40, 80, 255).unwrap()));
        assert!(parent.allocation_failed());
    }

    #[test]
    fn flush_allocation_failure_marks_recording_incomplete() {
        let mut c = Canvas::try_recording(40, 30).unwrap();
        let mut paint = Paint::default();
        paint.set_color_rgba8(20, 40, 80, 255);
        c.pixels().fill_rect(Rect::from_xywh(5.0, 5.0, 12.0, 8.0).unwrap(), &paint, Transform::identity(), None);
        FAIL_SIDE.set(Some((12, 8)));
        let drawing = c.into_drawing();
        FAIL_SIDE.set(None);
        assert!(drawing.is_none());
    }

    #[test]
    fn keep_picture_allocation_failure_marks_recording_incomplete() {
        let mut pb = PathBuilder::new();
        pb.push_rect(Rect::from_xywh(0.0, 0.0, 20.0, 15.0).unwrap());
        let path = pb.finish().unwrap();
        let shader = tiny_skia::LinearGradient::new(
            tiny_skia::Point::from_xy(0.0, 0.0),
            tiny_skia::Point::from_xy(20.0, 0.0),
            vec![
                tiny_skia::GradientStop::new(0.0, Color::from_rgba8(20, 40, 80, 255)),
                tiny_skia::GradientStop::new(1.0, Color::from_rgba8(200, 180, 60, 255)),
            ],
            tiny_skia::SpreadMode::Pad,
            Transform::identity(),
        )
        .unwrap();
        let paint = Paint { shader, ..Paint::default() };

        let mut direct = Canvas::recording(40, 30).unwrap();
        FAIL_SIDE.set(Some((20, 15)));
        direct.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
        FAIL_SIDE.set(None);
        assert!(direct.into_drawing().is_none());

        // Failure on a child recording propagates when placed onto a parent recording.
        let mut parent = Canvas::recording(40, 30).unwrap();
        let mut child = Canvas::recording(40, 30).unwrap();
        FAIL_SIDE.set(Some((20, 15)));
        child.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
        FAIL_SIDE.set(None);
        parent.place(child, Transform::identity(), 1.0, Blend::Normal, None);
        assert!(parent.into_drawing().is_none());
    }

    /// A pixel child marked as not allocated, placed on a recording, leaves the recording
    /// incomplete: its drawing is refused, not returned without the child's missing part.
    #[test]
    fn a_recording_given_a_marked_pixel_child_is_incomplete() {
        let mut parent = Canvas::recording(40, 30).unwrap();
        let mut child = Canvas::new(40, 30).unwrap();
        child.mark_allocation_failed();
        parent.place(child, Transform::identity(), 1.0, Blend::Normal, None);
        assert!(parent.allocation_failed());
        assert!(parent.into_drawing().is_none());
        assert!(Canvas::recording(40, 30).unwrap().into_drawing().is_some());
    }
}
