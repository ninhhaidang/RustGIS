//! A vector layer's drop shadow and outer glow (#3734): cast from what the layer drew, the
//! shadow offset, the glow widened by its spread, each blurred and tinted, and drawn just beneath
//! it (the glow over the shadow), so the layer's opacity, blend and mask apply to them together.
//! Labels are drawn apart from the layer, and cast none; a diagram's value text is drawn with its
//! chart, on the layer, and casts one with it.
//!
//! Features just past the map's edges cast their shadows and glows onto it: on pixels the layer
//! is drawn with a [`Pad`] round the map, as far as an offset brings a feature toward it, a glow
//! widens it and the blur reaches, and the pad is cut off once they are cast; a recording keeps
//! those features as they are drawn (a picture of one, a conical gradient's, kept as far past the
//! canvas).
//!
//! On pixels they go under the layer's pixels. On a recording (a vector PDF or SVG) the layer's
//! drawing is drawn back onto pixels (the canvas's own, empty once placed, or a picture with the
//! pad round it) to cast them, and each is kept as one picture beneath the layer's vectors, which
//! stay vectors. What a recording draws as pixels (a shapeburst, a heat map) is cut to its canvas,
//! so past the edge it casts none.
//!
//! Memory: the layer's picture with its pad, reserved without aborting, the pixels the pad adds
//! within what memory allows (a recording's pad too, before anything is drawn past its canvas);
//! past it the layer is drawn without them, and that is said. Each is worked out in turn over
//! what the layer drew, moved, widened and grown by the blur, as far as the blur reaches past the
//! map: an `f32` alpha grid (4 bytes a pixel) and the picture, cut to the map (4 more); a glow's
//! spread takes a second `f32` grid (4 bytes a pixel) before the picture is made. For a layer
//! covering the whole frame that is about two frame-sized pictures more, and three with both (the
//! glow's picture held while the shadow is worked out, counted against the shadow's grid), held
//! while the layer is drawn; each is reserved without aborting.

use rustgis_map::Rgba;
use rustgis_map::effects::{DropShadow, OuterGlow};
use tiny_skia::{BlendMode, IntSize, Pixmap, PixmapPaint, PremultipliedColorU8, Transform};

use crate::canvas::Canvas;

/// What a layer draws beneath itself: its outer glow and its drop shadow, those that show.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Beneath {
    pub shadow: Option<DropShadow>,
    pub glow: Option<OuterGlow>,
}

impl Beneath {
    /// A layer's shadow and glow, each only if it shows; `None` when neither does.
    pub(crate) fn of(shadow: Option<DropShadow>, glow: Option<OuterGlow>) -> Option<Beneath> {
        let b = Beneath { shadow: shadow.filter(|s| s.drawn().shows()), glow: glow.filter(|g| g.drawn().shows()) };
        (b.shadow.is_some() || b.glow.is_some()).then_some(b)
    }

    /// Each as it is cast, held to its range: the glow first, nearest the layer.
    fn casts(self) -> impl Iterator<Item = Spec> {
        self.glow.as_ref().map(Spec::from).into_iter().chain(self.shadow.as_ref().map(Spec::from))
    }

    /// What a notice calls it.
    pub(crate) fn what(self) -> &'static str {
        match (self.shadow, self.glow) {
            (Some(_), Some(_)) => "drop shadow and outer glow",
            (None, Some(_)) => "outer glow",
            _ => "drop shadow",
        }
    }
}

impl From<&DropShadow> for Beneath {
    fn from(s: &DropShadow) -> Beneath {
        Beneath { shadow: Some(*s), glow: None }
    }
}

impl From<&OuterGlow> for Beneath {
    fn from(g: &OuterGlow) -> Beneath {
        Beneath { shadow: None, glow: Some(*g) }
    }
}

/// One effect beneath a layer as it is cast, in points: moved by (`dx`, `dy`), widened by
/// `spread`, blurred by `blur`, painted in `color` at `opacity`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Spec {
    dx: f64,
    dy: f64,
    spread: f64,
    blur: f64,
    color: Rgba,
    opacity: f64,
}

impl From<&DropShadow> for Spec {
    /// Held to its range ([`DropShadow::drawn`]).
    fn from(s: &DropShadow) -> Spec {
        let s = s.drawn();
        Spec { dx: s.dx, dy: s.dy, spread: 0.0, blur: s.blur, color: s.color, opacity: s.opacity }
    }
}

impl From<&OuterGlow> for Spec {
    /// Held to its range ([`OuterGlow::drawn`]).
    fn from(g: &OuterGlow) -> Spec {
        let g = g.drawn();
        Spec { dx: 0.0, dy: 0.0, spread: g.spread, blur: g.blur, color: g.color, opacity: g.opacity }
    }
}

/// Draws `b` (a shadow, a glow or both) under what `target` holds, `ppp` pixels to a point, each
/// cast from the layer's own drawing, the glow over the shadow. False when the pictures one needs
/// can't be allocated (the layer is then left without both); true otherwise, one that wouldn't
/// show (nothing drawn, no opacity, all of it off the canvas) included.
///
/// A canvas drawing pixels holds the map with a pad around it ([`Canvas::padded`]), where the
/// layer's features just past the map's edge are drawn, so what they cast falls onto it; a
/// recording keeps them as they are drawn, and is drawn back onto pixels with that pad.
pub(crate) fn under(target: &mut Canvas, b: impl Into<Beneath>, ppp: f32) -> bool {
    let b = b.into();
    let pad = if target.is_recording() { Pad::of(b, ppp) } else { target.pad() };
    // Both or neither: once one can't be cast, the other isn't worked out.
    let cast_all = |drawn: &Pixmap| {
        let mut all = Vec::new();
        // A picture cast is held while the next is worked out: its pixels (4 bytes, half a cell
        // of the grid's 8) come out of the next grid's share.
        let (limit, mut held) = (grid_limit(), 0usize);
        for s in b.casts() {
            let c = cast_within(drawn, s, ppp, pad, limit.saturating_sub(held / 2));
            if let Cast::Shadow { pixmap, .. } = &c {
                held = held.saturating_add((pixmap.width() as usize).saturating_mul(pixmap.height() as usize));
            }
            let stop = matches!(c, Cast::NoMemory);
            all.push(c);
            if stop {
                break;
            }
        }
        all
    };
    let casts = if target.is_recording() {
        // `None`: a picture the replay needs couldn't be allocated.
        target.with_replayed(pad, cast_all).unwrap_or_else(|| vec![Cast::NoMemory])
    } else {
        cast_all(target.pixels())
    };
    if casts.iter().any(|c| matches!(c, Cast::NoMemory)) {
        return false;
    }
    // The glow first, just beneath the layer, then the shadow beneath both.
    for c in casts {
        let Cast::Shadow { pixmap, x, y } = c else { continue };
        if target.is_recording() {
            target.keep_beneath(pixmap.as_ref(), x - pad.left as i32, y - pad.top as i32);
        } else {
            let beneath = PixmapPaint { blend_mode: BlendMode::DestinationOver, ..PixmapPaint::default() };
            target.pixels().draw_pixmap(x, y, pixmap.as_ref(), &beneath, Transform::identity(), None);
        }
    }
    true
}

/// How far past the map's edges, in pixels, a layer's features cast a shadow onto it: as far as
/// the offset brings them toward it, and the blur's reach (a pixel more for the step between
/// pixels). None on a side the shadow moves away from without a blur.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Pad {
    pub left: u32,
    pub top: u32,
    pub right: u32,
    pub bottom: u32,
}

impl Pad {
    /// `b`'s, `ppp` pixels to a point (held to its range, as it is drawn): on each side, the
    /// furthest its shadow or its glow reaches.
    pub(crate) fn of(b: impl Into<Beneath>, ppp: f32) -> Pad {
        b.into().casts().fold(Pad::default(), |p, s| {
            let q = Pad::of_one(s, ppp);
            Pad { left: p.left.max(q.left), top: p.top.max(q.top), right: p.right.max(q.right), bottom: p.bottom.max(q.bottom) }
        })
    }

    fn of_one(s: Spec, ppp: f32) -> Pad {
        let spread = reach(s, ppp);
        // A feature past the left edge is brought onto the map by an offset to the right.
        let side = |d: f32| {
            let reach = d.max(0.0) + spread as f32;
            if reach > 0.0 { reach.ceil() as u32 + 1 } else { 0 }
        };
        let (dx, dy) = (s.dx as f32 * ppp, s.dy as f32 * ppp);
        Pad { left: side(dx), top: side(dy), right: side(-dx), bottom: side(-dy) }
    }

    /// Whether it pads nothing.
    pub(crate) fn is_none(self) -> bool {
        self == Pad::default()
    }

    /// The size of a `w` × `h` map with the pad around it; `None` past `u32`.
    pub(crate) fn around(self, w: u32, h: u32) -> Option<(u32, u32)> {
        Some((w.checked_add(self.left)?.checked_add(self.right)?, h.checked_add(self.top)?.checked_add(self.bottom)?))
    }
}

/// A blur of `blur` points' radius in pixels, `ppp` to a point, and how far its three box passes
/// spread each way: 3 × (radius / 3, at least 1) cells (see `gradient_fill::blur`).
fn blur_reach(blur: f64, ppp: f32) -> (usize, i64) {
    let radius = (blur as f32 * ppp).round().max(0.0) as usize;
    let spread = if radius > 0 { 3 * (radius / 3).max(1) + 1 } else { 0 } as i64;
    (radius, spread)
}

/// A spread of `spread` points in pixels, `ppp` to a point.
fn spread_px(spread: f64, ppp: f32) -> f32 {
    (spread as f32 * ppp).max(0.0)
}

/// How far, in pixels, `s` reaches past what was drawn, beside its offset: its spread (a pixel
/// more for the edge a disc's cover fades over) and its blur's.
fn reach(s: Spec, ppp: f32) -> i64 {
    let widened = spread_px(s.spread, ppp);
    let widened = if widened > 0.0 { widened.ceil() as i64 + 1 } else { 0 };
    widened + blur_reach(s.blur, ppp).1
}

/// What [`cast_within`] makes.
pub(crate) enum Cast {
    /// The shadow's picture, to be drawn with its top left at (`x`, `y`) on the canvas.
    Shadow {
        pixmap: Pixmap,
        x: i32,
        y: i32,
    },
    /// Nothing drawn, a shadow with no opacity, or one wholly off the canvas.
    Nothing,
    NoMemory,
}

/// [`cast_within`] on a grid of at most [`grid_limit`] cells.
pub(crate) fn cast(drawn: &Pixmap, s: impl Into<Spec>, ppp: f32, pad: Pad) -> Cast {
    cast_within(drawn, s, ppp, pad, grid_limit())
}

/// What `drawn` (a layer's picture) casts: its alpha moved by the offset, widened by the spread
/// ([`widen`]), blurred over the blur and painted in the colour at its opacity, `ppp` pixels to a
/// point, on a picture cut to where it falls on the canvas, worked out on a grid of at most `limit`
/// cells (else [`Cast::NoMemory`]). It is blurred before being cut, so a
/// shadow moved off the canvas still spreads back onto it. Settings out of range (a file edited
/// by hand) are drawn held to it ([`DropShadow::drawn`], [`OuterGlow::drawn`]). The map is `drawn`
/// but for `pad` around it ([`Pad`]): what is drawn there casts onto the map, cut to the map.
fn cast_within(drawn: &Pixmap, s: impl Into<Spec>, ppp: f32, pad: Pad, limit: usize) -> Cast {
    let s = s.into();
    let [r, g, b, a] = s.color.0;
    let strength = s.opacity as f32 * f32::from(a) / 255.0;
    if strength <= 0.0 {
        return Cast::Nothing;
    }
    let Some((x0, y0, x1, y1)) = drawn_bounds(drawn) else { return Cast::Nothing };
    let (dx, dy) = (s.dx as f32 * ppp, s.dy as f32 * ppp);
    let (radius, _) = blur_reach(s.blur, ppp);
    // How far it reaches past what was drawn, beside the offset: the spread and the blur.
    let spread = reach(s, ppp);
    let (w, h) = (i64::from(drawn.width()), i64::from(drawn.height()));
    // The map's first and last column and row on the picture.
    let (mx0, my0) = (i64::from(pad.left), i64::from(pad.top));
    let (mx1, my1) = (w - 1 - i64::from(pad.right), h - 1 - i64::from(pad.bottom));
    // The grid it is worked out on: what was drawn, moved (a pixel more each way for the step
    // between pixels) and grown by the spread and the blur, and no further past the map than
    // that, beyond which nothing reaches back onto it.
    let lo = |v: usize, d: f32| (v as f32 + d).floor() as i64 - 1 - spread;
    let hi = |v: usize, d: f32| (v as f32 + d).ceil() as i64 + 1 + spread;
    let (gx0, gy0) = (lo(x0, dx).max(mx0 - spread), lo(y0, dy).max(my0 - spread));
    let (gx1, gy1) = (hi(x1, dx).min(mx1 + spread), hi(y1, dy).min(my1 + spread));
    // Where it falls on the map.
    let (ox0, oy0, ox1, oy1) = (gx0.max(mx0), gy0.max(my0), gx1.min(mx1), gy1.min(my1));
    if ox0 > ox1 || oy0 > oy1 {
        return Cast::Nothing;
    }
    let (bw, bh) = ((gx1 - gx0 + 1) as usize, (gy1 - gy0 + 1) as usize);
    let mut alpha: Vec<f32> = Vec::new();
    // Past what memory allows (a large picture with a wide blur), it isn't worked out: the layer
    // is drawn without it, and that is said.
    if bw.checked_mul(bh).is_none_or(|n| n > limit || alpha.try_reserve_exact(n).is_err()) {
        return Cast::NoMemory;
    }
    // Each cell takes the drawn alpha the offset brings there, between the four pixels nearest.
    let px = drawn.pixels();
    let at = |x: i64, y: i64| {
        if (0..w).contains(&x) && (0..h).contains(&y) {
            px.get((y * w + x) as usize).map_or(0.0, |p| f32::from(p.alpha()) / 255.0)
        } else {
            0.0
        }
    };
    for gy in gy0..=gy1 {
        // A frame stopped meanwhile is no frame (see `cancel`), looked for a row at a time.
        if stopped() {
            return Cast::Nothing;
        }
        #[cfg(test)]
        GRID_ROWS.with(|n| n.set(n.get() + 1));
        let sy = gy as f32 - dy;
        let (iy, fy) = (sy.floor() as i64, sy - sy.floor());
        for gx in gx0..=gx1 {
            let sx = gx as f32 - dx;
            let (ix, fx) = (sx.floor() as i64, sx - sx.floor());
            let top = at(ix, iy) * (1.0 - fx) + at(ix + 1, iy) * fx;
            let bottom = at(ix, iy + 1) * (1.0 - fx) + at(ix + 1, iy + 1) * fx;
            alpha.push(top * (1.0 - fy) + bottom * fy);
        }
    }
    // Looked for again after the last row: the blur isn't worth working out.
    if stopped() {
        return Cast::Nothing;
    }
    let widened = spread_px(s.spread, ppp);
    if widened > 0.0 {
        match widen(&mut alpha, bw, bh, widened) {
            Widened::Done => {}
            Widened::NoMemory => return Cast::NoMemory,
            Widened::Stopped => return Cast::Nothing,
        }
    }
    if radius > 0 {
        crate::gradient_fill::blur(&mut alpha, bw, bh, radius);
    }
    // Cut further to the cells that show (an alpha that rounds above 0).
    let shows = |gx: i64, gy: i64| alpha.get(((gy - gy0) as usize) * bw + (gx - gx0) as usize).is_some_and(|v| v * strength * 255.0 >= 0.5);
    let rows: Vec<i64> = (oy0..=oy1).filter(|&y| (ox0..=ox1).any(|x| shows(x, y))).collect();
    let (Some(&oy0), Some(&oy1)) = (rows.first(), rows.last()) else { return Cast::Nothing };
    let cols = |x: i64| (oy0..=oy1).any(|y| shows(x, y));
    let (Some(ox0), Some(ox1)) = ((ox0..=ox1).find(|&x| cols(x)), (ox0..=ox1).rev().find(|&x| cols(x))) else { return Cast::Nothing };
    let (ow, oh) = ((ox1 - ox0 + 1) as u32, (oy1 - oy0 + 1) as u32);
    let Some(mut out) = try_pixmap(ow, oh) else { return Cast::NoMemory };
    let (skip_x, skip_y) = ((ox0 - gx0) as usize, (oy0 - gy0) as usize);
    for (row, line) in out.pixels_mut().chunks_exact_mut(ow as usize).zip(alpha.chunks_exact(bw).skip(skip_y)) {
        for (p, v) in row.iter_mut().zip(line.iter().skip(skip_x)) {
            let k = (v * strength).clamp(0.0, 1.0);
            let c = |ch: u8| (f32::from(ch) * k).round() as u8;
            *p = PremultipliedColorU8::from_rgba(c(r), c(g), c(b), (k * 255.0).round() as u8).unwrap_or(PremultipliedColorU8::TRANSPARENT);
        }
    }
    Cast::Shadow { pixmap: out, x: ox0 as i32, y: oy0 as i32 }
}

/// The alpha a cell needs to be widened from by [`widen`]: a quarter, the same in every frame
/// and at every resolution.
const SEED: f32 = 0.25;

/// Widens the shapes on `alpha` (a `w` × `h` grid) by `r` pixels: each cell round them takes at
/// least the cover of a disc of that radius round the nearest cell of [`SEED`] alpha or more, from
/// its exact distance to it (Felzenszwalb and Huttenlocher's distance transform: down the
/// columns, then along the rows). A part drawn at a quarter of full alpha or more is widened as
/// an opaque one is, and keeps its own alpha: before the blur, the glow under it is no stronger
/// than it (the blur can then spread a stronger part's glow under it). A fainter part (a fill
/// under a quarter, a line thinner than a quarter of a pixel) is blurred but not widened, and
/// within the spread of a stronger part (a faint fill inside an opaque outline) it is raised as
/// any cell round that part is. Not done when its distance grid (4 bytes a cell, within what
/// [`grid_limit`] counted for the picture made after it) or its scratch (four lines as long as
/// the grid's longer side) can't be reserved ([`Widened::NoMemory`]). A stopped frame is looked
/// for a column or a row at a time, and after the last ([`Widened::Stopped`]).
fn widen(alpha: &mut [f32], w: usize, h: usize, r: f32) -> Widened {
    let mut d: Vec<f32> = Vec::new();
    if d.try_reserve_exact(alpha.len()).is_err() {
        return Widened::NoMemory;
    }
    d.extend(alpha.iter().map(|&a| if a >= SEED { 0.0 } else { f32::INFINITY }));
    match distances(&mut d, w, h) {
        Widened::Done => {}
        other => return other,
    }
    for (a, d2) in alpha.iter_mut().zip(&d) {
        // What the layer drew at a quarter or more keeps its own alpha: the glow under it is no
        // stronger than it.
        if *d2 > 0.0 {
            *a = a.max((r + 1.0 - d2.sqrt()).clamp(0.0, 1.0));
        }
    }
    if stopped() { Widened::Stopped } else { Widened::Done }
}

/// The squared distance of each cell of `d` (a `w` × `h` grid) to the nearest one of 0, in place;
/// the others start infinite. As [`widen`] says, it can stop part-way, or run out of memory.
pub(crate) fn distances(d: &mut [f32], w: usize, h: usize) -> Widened {
    let n = w.max(h);
    let line = || Some(Line { f: zeros(n, 0.0)?, out: zeros(n, 0.0)?, v: zeros(n, 0)?, z: zeros(n.checked_add(1)?, 0.0)? });
    let Some(mut line) = line() else { return Widened::NoMemory };
    for x in 0..w {
        if stopped() {
            return Widened::Stopped;
        }
        for (y, f) in line.f.iter_mut().take(h).enumerate() {
            *f = d.get(y * w + x).copied().map_or(f64::INFINITY, f64::from);
        }
        line.squared_distances(h);
        for (y, v) in line.out.iter().take(h).enumerate() {
            if let Some(c) = d.get_mut(y * w + x) {
                *c = *v as f32;
            }
        }
    }
    for row in d.chunks_exact_mut(w) {
        if stopped() {
            return Widened::Stopped;
        }
        for (f, c) in line.f.iter_mut().zip(row.iter()) {
            *f = f64::from(*c);
        }
        line.squared_distances(w);
        for (c, v) in row.iter_mut().zip(&line.out) {
            *c = *v as f32;
        }
    }
    Widened::Done
}

/// Whether the frame a shadow is cast for was stopped (see `cancel`). A test counts each look,
/// and can stop the frame from a given look on ([`STOP_AT_LOOK`]).
fn stopped() -> bool {
    #[cfg(test)]
    {
        let n = LOOKS.with(|c| {
            c.set(c.get() + 1);
            c.get()
        });
        if STOP_AT_LOOK.with(std::cell::Cell::get).is_some_and(|at| n >= at) {
            return true;
        }
    }
    crate::cancel::requested()
}

/// How [`widen`] ended.
#[derive(Debug, PartialEq)]
pub(crate) enum Widened {
    Done,
    /// Its distance grid or scratch couldn't be reserved.
    NoMemory,
    /// The frame was stopped part-way ([`crate::cancel`]).
    Stopped,
}

/// `n` copies of `v`, reserved without aborting.
fn zeros<T: Clone>(n: usize, v: T) -> Option<Vec<T>> {
    let mut all = Vec::new();
    all.try_reserve_exact(n).ok()?;
    all.resize(n, v);
    Some(all)
}

/// The scratch of one line of [`widen`]'s distance transform.
struct Line {
    /// The squared distances along the line so far (infinite: no cell to measure from).
    f: Vec<f64>,
    /// The squared distances it gives.
    out: Vec<f64>,
    /// The cells whose parabolas make the lower envelope, and where each takes over.
    v: Vec<usize>,
    z: Vec<f64>,
}

impl Line {
    /// The lower envelope of the parabolas rooted at the first `n` cells' `f`, read at each cell
    /// into `out` (infinite on a line with no finite cell).
    fn squared_distances(&mut self, n: usize) {
        let Line { f, out, v, z } = self;
        let at = |q: usize| f.get(q).copied().unwrap_or(f64::INFINITY);
        let mut k = 0usize;
        let mut any = false;
        for q in (0..n).filter(|&q| at(q).is_finite()) {
            if !any {
                (v[0], z[0], z[1], any) = (q, f64::NEG_INFINITY, f64::INFINITY, true);
                continue;
            }
            let meet = |p: usize| ((at(q) + (q as f64).powi(2)) - (at(p) + (p as f64).powi(2))) / (2.0 * (q as f64 - p as f64));
            let mut s = meet(v[k]);
            while k > 0 && s <= z[k] {
                k -= 1;
                s = meet(v[k]);
            }
            k += 1;
            (v[k], z[k], z[k + 1]) = (q, s, f64::INFINITY);
        }
        if !any {
            out.iter_mut().take(n).for_each(|o| *o = f64::INFINITY);
            return;
        }
        k = 0;
        for (q, o) in out.iter_mut().take(n).enumerate() {
            while z[k + 1] < q as f64 {
                k += 1;
            }
            let p = v[k];
            *o = (q as f64 - p as f64).powi(2) + at(p);
        }
    }
}

/// The cells of the grid a shadow is worked out on when the memory isn't known.
const GRID_FLOOR: usize = 1 << 24;

/// The cells a shadow's grid may hold, each an `f32` and a pixel of its picture (8 bytes), as the
/// memory left allows ([`rustgis_data::memory::planned`]).
pub(crate) fn grid_limit() -> usize {
    #[cfg(test)]
    if let Some(n) = GRID_LIMIT.with(std::cell::Cell::get) {
        return n;
    }
    rustgis_data::memory::planned(GRID_FLOOR, usize::MAX, 8)
}

/// The pixels a picture drawn to cast a shadow from may hold (a layout element's, #3458), as the
/// memory left allows ([`rustgis_data::memory::planned`]): 4 bytes each, and 8 more for a cell of
/// the grid about as large that [`cast`] works out from it, so that the picture and its grid fit.
pub(crate) fn picture_limit() -> usize {
    #[cfg(test)]
    if let Some(n) = PICTURE_LIMIT.with(std::cell::Cell::get) {
        return n;
    }
    rustgis_data::memory::planned(GRID_FLOOR, usize::MAX, 12)
}

/// The pixels a pad may add round a picture when the memory isn't known (64 MB).
const PAD_FLOOR: usize = 1 << 24;

/// The pixels a pad may add round a picture ([`try_padded`]), 4 bytes each, as the memory left
/// allows ([`rustgis_data::memory::planned`]).
pub(crate) fn pad_limit() -> usize {
    #[cfg(test)]
    if let Some(n) = PAD_LIMIT.with(std::cell::Cell::get) {
        return n;
    }
    rustgis_data::memory::planned(PAD_FLOOR, usize::MAX, 4)
}

#[cfg(test)]
thread_local! {
    /// The cells a shadow's grid may hold, set for a test.
    pub(crate) static GRID_LIMIT: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    /// The pixels a pad may add round a picture ([`pad_limit`]), set for a test.
    pub(crate) static PAD_LIMIT: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    /// The pixels a picture reserved without aborting may hold ([`try_pixmap`]), set for a test.
    pub(crate) static PIXMAP_LIMIT: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    /// The looks for a stopped frame on this test thread ([`stopped`]).
    pub(crate) static LOOKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The look from which the frame counts as stopped, set for a test.
    pub(crate) static STOP_AT_LOOK: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    /// The rows of a shadow's grid worked out on this test thread ([`cast_within`]).
    pub(crate) static GRID_ROWS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The pixels a picture a shadow is cast from may hold ([`picture_limit`]), set for a test.
    pub(crate) static PICTURE_LIMIT: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// A transparent `w` × `h` picture, reserved without aborting; `None` when it can't be.
pub(crate) fn try_pixmap(w: u32, h: u32) -> Option<Pixmap> {
    #[cfg(test)]
    if PIXMAP_LIMIT.with(std::cell::Cell::get).is_some_and(|n| (w as usize).saturating_mul(h as usize) > n) {
        return None;
    }
    let size = IntSize::from_wh(w, h)?;
    let n = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
    let mut data = Vec::new();
    data.try_reserve_exact(n).ok()?;
    data.resize(n, 0);
    Pixmap::from_vec(data, size)
}

/// A transparent picture of a `w` × `h` canvas with `pad` round it, reserved without aborting;
/// `None` when it can't be, or when the pixels the pad adds are past what memory allows
/// ([`pad_limit`]), checked before anything is reserved.
pub(crate) fn try_padded(w: u32, h: u32, pad: Pad) -> Option<Pixmap> {
    let (pw, ph) = pad.around(w, h).filter(|_| pad_fits(w, h, pad))?;
    try_pixmap(pw, ph)
}

/// Whether the pixels `pad` adds round a `w` × `h` canvas are within what memory allows
/// ([`pad_limit`]); no pad always fits.
pub(crate) fn pad_fits(w: u32, h: u32, pad: Pad) -> bool {
    let Some((pw, ph)) = pad.around(w, h) else { return false };
    let added = (pw as usize).saturating_mul(ph as usize).saturating_sub((w as usize).saturating_mul(h as usize));
    added == 0 || added <= pad_limit()
}

/// An empty `w` × `h` mask, reserved without aborting; `None` when it can't be.
pub(crate) fn try_mask(w: u32, h: u32) -> Option<tiny_skia::Mask> {
    let size = IntSize::from_wh(w, h)?;
    let n = (w as usize).checked_mul(h as usize)?;
    let mut data = Vec::new();
    data.try_reserve_exact(n).ok()?;
    data.resize(n, 0);
    tiny_skia::Mask::from_vec(data, size)
}

/// The first and last column and row where `pm` isn't transparent; `None` if it is all clear.
fn drawn_bounds(pm: &Pixmap) -> Option<(usize, usize, usize, usize)> {
    let w = pm.width() as usize;
    let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
    for (y, row) in pm.pixels().chunks_exact(w).enumerate() {
        let Some(first) = row.iter().position(|p| p.alpha() > 0) else { continue };
        let last = row.iter().rposition(|p| p.alpha() > 0).unwrap_or(first);
        (x0, x1) = (x0.min(first), x1.max(last));
        (y0, y1) = (y0.min(y), y);
    }
    (x0 <= x1).then_some((x0, y0, x1, y1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tiny_skia::{Color, Paint, PathBuilder, Rect};

    /// A drop shadow that shows nothing (no opacity, or a colour with no alpha) draws the layer as
    /// one without a shadow: the same pixels, the same items in a recording, and nothing said.
    #[test]
    fn an_invisible_shadow_draws_as_none() {
        use rustgis_data::{Coord, Dataset, Geometry, GeometryType};
        use rustgis_map::{Basemap, Camera, Map, Rgba};
        let mut map = Map::new("Map");
        map.basemap = Basemap::Blank;
        map.graticule = false;
        let mut squares = Dataset::new("squares", GeometryType::Polygon, Vec::new());
        let ring = [(0.0, 0.0), (0.01, 0.0), (0.01, 0.01), (0.0, 0.01), (0.0, 0.0)];
        let ring: Vec<Coord> = ring.iter().map(|&(x, y)| rustgis_geom::lonlat_to_merc(Coord::new(x, y))).collect();
        squares.push(Some(Geometry::Polygon(vec![vec![ring]])), Vec::new());
        let id = map.add_dataset(squares);
        let camera = Camera { center: rustgis_geom::lonlat_to_merc(Coord::new(0.005, 0.005)), res: 20.0, bearing: 0.0, pitch: 0.0 };
        let view = crate::View { width: 120.0, height: 100.0, pixels_per_point: 1.0, camera, sky: false };
        // The kinds of what a recording holds, groups with what is in them.
        fn shape(items: &[crate::vector::Item]) -> String {
            use crate::vector::Item;
            items
                .iter()
                .map(|i| match i {
                    Item::Fill { .. } => "fill".to_string(),
                    Item::Stroke { .. } => "stroke".to_string(),
                    Item::Glyphs(_) => "glyphs".to_string(),
                    Item::Image(_) => "image".to_string(),
                    Item::Group(g) => format!("group({})", shape(&g.items)),
                })
                .collect::<Vec<_>>()
                .join(" ")
        }
        let mut draw = |shadow: Option<DropShadow>| {
            map.layer_mut(id).unwrap().shadow = shadow;
            let pixels = crate::render_pixmap(&mut map, &view).unwrap();
            let recorded = shape(&crate::render_drawing(&mut map, &view).unwrap().finish().2);
            (pixels.data().to_vec(), recorded)
        };
        let plain = draw(None);
        crate::approximations::take();
        for invisible in
            [DropShadow { opacity: 0.0, ..DropShadow::default() }, DropShadow { color: Rgba([0, 0, 0, 0]), ..DropShadow::default() }]
        {
            let (pixels, recorded) = draw(Some(invisible));
            assert_eq!(recorded, plain.1, "{invisible:?}");
            assert!(pixels == plain.0, "{invisible:?}");
            assert!(crate::approximations::take().is_empty());
        }
        // A shadow that shows does change both.
        let shown = draw(Some(DropShadow::default()));
        assert!(shown.0 != plain.0 && shown.1 != plain.1, "{} / {}", shown.1, plain.1);
    }

    /// A map 120 × 100 points around (0, 0) at 20 Mercator metres a point, holding one square 1 km
    /// (50 points) across whose left side is `past` points beyond the map's right edge, in a layer
    /// with `shadow`.
    fn square_past_the_edge(past: f64, shadow: Option<DropShadow>) -> (rustgis_map::Map, crate::View) {
        square_at(120.0 + past, shadow)
    }

    /// [`square_past_the_edge`]'s map, the square's left side `left` points from the map's.
    fn square_at(left: f64, shadow: Option<DropShadow>) -> (rustgis_map::Map, crate::View) {
        use rustgis_data::{Coord, Dataset, Geometry, GeometryType};
        use rustgis_map::{Basemap, Camera, Map};
        let mut map = Map::new("Map");
        map.basemap = Basemap::Blank;
        map.graticule = false;
        let mut squares = Dataset::new("squares", GeometryType::Polygon, Vec::new());
        let x0 = (left - 60.0) * 20.0;
        let ring = [(x0, -500.0), (x0 + 1000.0, -500.0), (x0 + 1000.0, 500.0), (x0, 500.0), (x0, -500.0)];
        // Its points are longitude and latitude.
        let ring: Vec<Coord> = ring.iter().map(|&(x, y)| rustgis_geom::merc_to_lonlat(Coord::new(x, y))).collect();
        squares.push(Some(Geometry::Polygon(vec![vec![ring]])), Vec::new());
        let id = map.add_dataset(squares);
        map.layer_mut(id).unwrap().shadow = shadow;
        let camera = Camera { center: Coord::new(0.0, 0.0), res: 20.0, bearing: 0.0, pitch: 0.0 };
        (map, crate::View { width: 120.0, height: 100.0, pixels_per_point: 1.0, camera, sky: false })
    }

    /// Whether any item of a recording is a picture.
    fn holds_a_picture(items: &[crate::vector::Item]) -> bool {
        use crate::vector::Item;
        items.iter().any(|i| match i {
            Item::Image(_) => true,
            Item::Group(g) => holds_a_picture(&g.items),
            _ => false,
        })
    }

    /// A point marker past the map's edge, by more than its own size but within its shadow's
    /// reach, casts its shadow onto the map: plain (stamped) and turned by a field (drawn as
    /// marks), on pixels and in a recording.
    #[test]
    fn a_marker_past_the_edge_casts_its_shadow_into_the_map() {
        use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value};
        use rustgis_map::{Basemap, Camera, Map, symbology::MarkerRotation};
        let inward = DropShadow { dx: -40.0, dy: 0.0, blur: 0.0, opacity: 1.0, ..DropShadow::default() };
        for turned in [false, true] {
            let mut map = Map::new("Map");
            map.basemap = Basemap::Blank;
            map.graticule = false;
            let mut points = Dataset::new("points", GeometryType::Point, vec![Field::new("a", FieldType::Double)]);
            // 30 points past the right edge of a map 120 points wide, 20 metres a point: its
            // shadow falls 10 points inside it.
            let at = rustgis_geom::merc_to_lonlat(Coord::new((60.0 + 30.0) * 20.0, 0.0));
            points.push(Some(Geometry::Point(at)), vec![Value::Float(45.0)]);
            let id = map.add_dataset(points);
            let layer = map.layer_mut(id).unwrap();
            layer.shadow = Some(inward);
            if turned {
                layer.marker_rotation = Some(MarkerRotation { field: "a".into(), counterclockwise: false });
            }
            let camera = Camera { center: Coord::new(0.0, 0.0), res: 20.0, bearing: 0.0, pitch: 0.0 };
            let view = crate::View { width: 120.0, height: 100.0, pixels_per_point: 1.0, camera, sky: false };
            let pixels = crate::render_pixmap(&mut map, &view).unwrap();
            let shade = pixels.pixel(110, 50).unwrap();
            assert!(shade.red() < 200, "turned {turned}: the shadow reaches the map: {shade:?}");
            let recorded = crate::render_drawing(&mut map, &view).unwrap().finish().2;
            assert!(holds_a_picture(&recorded), "turned {turned}: the recording keeps the shadow");
        }
    }

    /// `d` on a map 120 × 100 points around (0, 0) at 20 Mercator metres a point, its layer
    /// styled by `make`: drawn without a shadow and with one 40 points to the left (no blur), and
    /// whether a recording with the shadow keeps a picture of it.
    fn with_and_without_a_shadow(d: rustgis_data::Dataset, make: impl Fn(&mut rustgis_map::Layer)) -> (Pixmap, Pixmap, bool) {
        use rustgis_data::Coord;
        use rustgis_map::{Basemap, Camera, Map};
        let mut map = Map::new("Map");
        map.basemap = Basemap::Blank;
        map.graticule = false;
        let id = map.add_dataset(d);
        make(map.layer_mut(id).unwrap());
        let camera = Camera { center: Coord::new(0.0, 0.0), res: 20.0, bearing: 0.0, pitch: 0.0 };
        let view = crate::View { width: 120.0, height: 100.0, pixels_per_point: 1.0, camera, sky: false };
        let plain = crate::render_pixmap(&mut map, &view).unwrap();
        map.layer_mut(id).unwrap().shadow = Some(DropShadow { dx: -40.0, dy: 0.0, blur: 0.0, opacity: 1.0, ..DropShadow::default() });
        let shaded = crate::render_pixmap(&mut map, &view).unwrap();
        let kept = holds_a_picture(&crate::render_drawing(&mut map, &view).unwrap().finish().2);
        (shaded, plain, kept)
    }

    /// The point `x`, `y` points from the map's centre, as longitude and latitude.
    fn from_centre(x: f64, y: f64) -> rustgis_data::Coord {
        rustgis_geom::merc_to_lonlat(rustgis_data::Coord::new(x * 20.0, y * 20.0))
    }

    /// Points `(x, y)` points right of and above the map's centre (60 and 50 are its edges).
    fn points_at_rows(at: &[(f64, f64)]) -> rustgis_data::Dataset {
        use rustgis_data::{Dataset, Geometry, GeometryType};
        let mut d = Dataset::new("points", GeometryType::Point, Vec::new());
        for &(x, y) in at {
            d.push(Some(Geometry::Point(from_centre(x, y))), Vec::new());
        }
        d
    }

    /// Points `xs` points right of the map's centre (60 is its right edge), on its middle row.
    fn points_at(xs: &[f64]) -> rustgis_data::Dataset {
        points_at_rows(&xs.iter().map(|&x| (x, 0.0)).collect::<Vec<_>>())
    }

    /// A column in the right half of the map, left of `x`, on the middle row is darker with the
    /// shadow (no shadow of what is on the map falls there), and the map's column `same`, if
    /// any, isn't, but for the rounding of the layer drawn on a picture of its own (2 levels).
    fn shades_left_of(shaded: &Pixmap, plain: &Pixmap, x: u32, same: Option<u32>) -> bool {
        let at = |pm: &Pixmap, x: u32| pm.pixel(x, 50).map_or(0, |p| i32::from(p.red()));
        let darker = (x / 2..x).any(|x| at(shaded, x) + 8 < at(plain, x));
        darker && same.is_none_or(|same| (at(shaded, same) - at(plain, same)).abs() <= 2)
    }

    /// Bins of points 30 points past the map's right edge cast their shadow onto it; a bin on the
    /// map keeps its shade, though the bin past the edge holds more.
    #[test]
    fn bins_past_the_edge_cast_their_shadows_onto_the_map() {
        use rustgis_map::effects::Aggregation;
        let (shaded, plain, _) =
            with_and_without_a_shadow(points_at(&[-40.0, 90.0, 90.5, 91.0]), |l| l.aggregation = Some(Aggregation::bins(false, 20.0)));
        assert!(shades_left_of(&shaded, &plain, 120, Some(20)), "the bin past the edge shades the map; the one on it keeps its shade");
    }

    /// A hexagon that reaches onto the map from past its bottom edge, its only point more than a
    /// bin past the edge, is drawn, and with a drop shadow casts it (#4080).
    #[test]
    fn a_hexagon_reaching_the_map_from_past_its_edge_is_drawn_and_casts_its_shadow() {
        use rustgis_map::effects::Aggregation;
        // 28-point hexagons: the one centred 72.75 points from the left and 126 down spans 98 to
        // 154 down, 2 points onto the map 100 tall, and its point is 152 down: 52 points past
        // the edge, past a bin (28) and the hexagon's width (48.5), within its height (56).
        let (shaded, plain, _) =
            with_and_without_a_shadow(points_at_rows(&[(12.75, -102.0)]), |l| l.aggregation = Some(Aggregation::bins(true, 28.0)));
        let (blank, inside) = (plain.pixel(5, 5), (72, 99));
        assert_ne!(plain.pixel(inside.0, inside.1), blank, "drawn without a shadow");
        assert_ne!(shaded.pixel(inside.0, inside.1), blank, "and with one");
        // Its shadow, 40 points to the left, where the map is blank without it.
        let red = |pm: &Pixmap| pm.pixel(32, 99).map_or(0, |p| i32::from(p.red()));
        assert_eq!(plain.pixel(32, 99), blank, "nothing there without a shadow");
        assert!(red(&shaded) + 8 < red(&plain), "its shadow falls there: {:?}", shaded.pixel(32, 99));
    }

    /// That hexagon counts its point more than a bin past the edge with the one within a bin: it
    /// is shaded as the hexagon on the map holding two points is (#4080).
    #[test]
    fn a_hexagon_reaching_the_map_from_past_its_edge_counts_all_its_points() {
        use rustgis_map::effects::Aggregation;
        // The edge hexagon's points 128 and 120 down (28 and 20 points past the edge); the
        // hexagon centred 62.35 from the left and 36 down holds two, 36 and 40 down.
        let at = [(2.35, -78.0), (2.35, -70.0), (2.35, 14.0), (2.35, 10.0)];
        let (_, plain, _) = with_and_without_a_shadow(points_at_rows(&at), |l| l.aggregation = Some(Aggregation::bins(true, 24.0)));
        assert_ne!(plain.pixel(62, 30), plain.pixel(5, 5), "the hexagon on the map is drawn");
        assert_eq!(plain.pixel(62, 95), plain.pixel(62, 30), "both hold two points");
    }

    /// Points in a hexagon wholly past the map's edge, though within the reach kept for the
    /// hexagons that reach onto it, don't change the shades of the map's hexagons, with a shadow
    /// or without.
    #[test]
    fn a_hexagon_wholly_past_the_edge_leaves_the_maps_shades() {
        use rustgis_map::effects::Aggregation;
        let bins = |l: &mut rustgis_map::Layer| l.aggregation = Some(Aggregation::bins(true, 24.0));
        // One point in the hexagon centred 62.35 from the left and 36 down; ten 140 down, in the
        // hexagon centred 144 down, which spans 120 to 168: wholly past the edge, 40 points.
        let (alone_shaded, alone, _) = with_and_without_a_shadow(points_at_rows(&[(2.35, 14.0)]), bins);
        let mut at = vec![(2.35, 14.0)];
        at.extend([(2.35, -90.0); 10]);
        let (shaded, plain, _) = with_and_without_a_shadow(points_at_rows(&at), bins);
        assert_eq!(plain.pixel(62, 30), alone.pixel(62, 30), "without a shadow");
        assert_eq!(shaded.pixel(62, 30), alone_shaded.pixel(62, 30), "with one");
    }

    /// So do points in a square wholly past the map's edge, though within a bin of it.
    #[test]
    fn a_square_wholly_past_the_edge_leaves_the_maps_shades() {
        use rustgis_map::effects::Aggregation;
        let bins = |l: &mut rustgis_map::Layer| l.aggregation = Some(Aggregation::bins(false, 25.0));
        // One point in the square 0 to 25 from the left, 50 to 75 down; ten 130 from the left,
        // in the square 125 to 150: wholly past the right edge (120), 10 points.
        let (alone_shaded, alone, _) = with_and_without_a_shadow(points_at_rows(&[(-50.0, -10.0)]), bins);
        let mut at = vec![(-50.0, -10.0)];
        at.extend([(70.0, -10.0); 10]);
        let (shaded, plain, _) = with_and_without_a_shadow(points_at_rows(&at), bins);
        assert_ne!(alone.pixel(10, 60), alone.pixel(5, 5), "the square on the map is drawn");
        assert_eq!(plain.pixel(10, 60), alone.pixel(10, 60), "without a shadow");
        assert_eq!(shaded.pixel(10, 60), alone_shaded.pixel(10, 60), "with one");
    }

    /// A heat map's heat 30 points past the map's right edge casts its shadow onto it, on pixels;
    /// the heat on the map keeps its shades, though more is past the edge.
    #[test]
    fn heat_past_the_edge_casts_its_shadow_onto_the_map() {
        use rustgis_map::effects::{Aggregation, HeatMap};
        let heat = Aggregation { heat: Some(HeatMap { radius: 10.0, ..HeatMap::default() }), ..Aggregation::bins(true, 24.0) };
        let (shaded, plain, _) = with_and_without_a_shadow(points_at(&[-40.0, 90.0, 90.0, 90.0]), |l| l.aggregation = Some(heat.clone()));
        assert!(shades_left_of(&shaded, &plain, 120, Some(20)), "the heat past the edge shades the map; the heat on it keeps its shades");
    }

    /// Heat only past the map's right edge casts its shadow onto it, shaded by the densest heat
    /// there, as there is none on the map; with room for its grid, no shortfall is said.
    #[test]
    fn heat_only_past_the_edge_casts_its_shadow_onto_the_map() {
        use rustgis_map::effects::{Aggregation, HeatMap};
        let heat = Aggregation { heat: Some(HeatMap { radius: 10.0, ..HeatMap::default() }), ..Aggregation::bins(true, 24.0) };
        crate::approximations::take();
        let (shaded, plain, _) = with_and_without_a_shadow(points_at(&[90.0, 90.0, 90.0]), |l| l.aggregation = Some(heat.clone()));
        let said = crate::approximations::take();
        assert!(shades_left_of(&shaded, &plain, 120, None));
        assert!(!format!("{said:?}").contains("casts no drop shadow"), "with room for its grid, nothing is said: {said:?}");
    }

    /// A heat map whose grid over the pad doesn't fit the pad's budget is worked out over the map
    /// alone: its heat past the edge casts no shadow, and that is said as a dropped effect (#4109).
    #[test]
    fn heat_past_the_edge_without_room_for_its_grid_casts_no_shadow_and_says_so() {
        use rustgis_map::effects::{Aggregation, HeatMap};
        let heat = Aggregation { heat: Some(HeatMap { radius: 10.0, ..HeatMap::default() }), ..Aggregation::bins(true, 24.0) };
        crate::approximations::take();
        // Room for the pad's 41 × 100 pixels, not with the 3 × 41 × 121 its grid's cells take.
        PAD_LIMIT.with(|l| l.set(Some(5_000)));
        let (shaded, plain, _) = with_and_without_a_shadow(points_at(&[90.0, 90.0, 90.0]), |l| l.aggregation = Some(heat.clone()));
        let said = crate::approximations::take();
        PAD_LIMIT.with(|l| l.set(None));
        let at = |pm: &Pixmap, x: u32| pm.pixel(x, 50).map_or(0, |p| i32::from(p.red()));
        assert!((60..120).all(|x| (at(&shaded, x) - at(&plain, x)).abs() <= 2), "no shadow from past the edge");
        let short = "points: its heat just past the map's edge casts no drop shadow, as there isn't memory for it; a smaller export or view may draw it";
        let said: Vec<_> = said.into_iter().map(|n| (n.loss, n.text)).collect();
        assert_eq!(said, [(Some(rustgis_data::loss::LossCode::DroppedEffect), short.to_string())]);
        // Heat that doesn't reach the pad (20 points in from the left edge, the pad on the right)
        // loses nothing: nothing is said.
        PAD_LIMIT.with(|l| l.set(Some(5_000)));
        with_and_without_a_shadow(points_at(&[-40.0]), |l| l.aggregation = Some(heat.clone()));
        let said = crate::approximations::take();
        PAD_LIMIT.with(|l| l.set(None));
        assert!(said.is_empty(), "{said:?}");
    }

    /// A layer with a glow and no shadow, whose heat past the edge has no room for its grid, says
    /// its outer glow is left out there, not a drop shadow it doesn't have.
    #[test]
    fn heat_past_the_edge_of_a_glowing_layer_names_its_glow() {
        use rustgis_data::Coord;
        use rustgis_map::effects::{Aggregation, HeatMap};
        use rustgis_map::{Basemap, Camera, Map};
        let mut map = Map::new("Map");
        map.basemap = Basemap::Blank;
        map.graticule = false;
        let id = map.add_dataset(points_at(&[90.0, 90.0, 90.0]));
        let l = map.layer_mut(id).unwrap();
        l.aggregation = Some(Aggregation { heat: Some(HeatMap { radius: 10.0, ..HeatMap::default() }), ..Aggregation::bins(true, 24.0) });
        l.glow = Some(OuterGlow { spread: 40.0, blur: 0.0, opacity: 1.0, ..OuterGlow::default() });
        let camera = Camera { center: Coord::new(0.0, 0.0), res: 20.0, bearing: 0.0, pitch: 0.0 };
        let view = crate::View { width: 120.0, height: 100.0, pixels_per_point: 1.0, camera, sky: false };
        crate::approximations::take();
        // Room for the pad's pixels (42 round a 120 × 100 map), not with its grid's cells too.
        PAD_LIMIT.with(|l| l.set(Some(30_000)));
        crate::render_pixmap(&mut map, &view).unwrap();
        let said = format!("{:?}", crate::approximations::take());
        PAD_LIMIT.with(|l| l.set(None));
        assert!(said.contains("its heat just past the map's edge casts no outer glow"), "{said}");
        assert!(!said.contains("drop shadow"), "{said}");
    }

    /// A point whose heat reaches the pad only once it is rounded to its cell (95.1 pixels from
    /// the pad, a 95-pixel radius), on a grid without room for the pad, is said to cast no
    /// shadow from past the edge.
    #[test]
    fn heat_rounded_into_the_pad_without_room_for_its_grid_is_said_short() {
        use rustgis_data::Coord;
        use rustgis_map::effects::{Aggregation, HeatMap};
        use rustgis_map::{Basemap, Camera, Map};
        let mut map = Map::new("Map");
        map.basemap = Basemap::Blank;
        map.graticule = false;
        // 197.6 points right of and 2.5 above the centre of a 123 × 100 map: pixel (259.1, 47.5).
        let id = map.add_dataset(points_at_rows(&[(197.6, 2.5)]));
        let layer = map.layer_mut(id).unwrap();
        layer.aggregation =
            Some(Aggregation { heat: Some(HeatMap { radius: 95.0, ..HeatMap::default() }), ..Aggregation::bins(true, 24.0) });
        layer.shadow = Some(DropShadow { dx: -40.0, dy: 0.0, blur: 0.0, opacity: 1.0, ..DropShadow::default() });
        let camera = Camera { center: Coord::new(0.0, 0.0), res: 20.0, bearing: 0.0, pitch: 0.0 };
        let view = crate::View { width: 123.0, height: 100.0, pixels_per_point: 1.0, camera, sky: false };
        crate::approximations::take();
        PAD_LIMIT.with(|l| l.set(Some(4_500)));
        crate::render_pixmap(&mut map, &view).unwrap();
        let said = crate::approximations::take();
        PAD_LIMIT.with(|l| l.set(None));
        assert!(format!("{said:?}").contains("its heat just past the map's edge casts no drop shadow"), "{said:?}");
    }

    /// A cluster 30 points past the map's right edge casts its shadow onto it, on pixels and in a
    /// recording.
    #[test]
    fn a_cluster_past_the_edge_casts_its_shadow_onto_the_map() {
        use rustgis_map::effects::{Aggregation, Cluster};
        let clusters = Aggregation { cluster: Some(Cluster::default()), ..Aggregation::bins(true, 24.0) };
        let (shaded, plain, kept) = with_and_without_a_shadow(points_at(&[90.0, 91.0]), |l| l.aggregation = Some(clusters.clone()));
        assert!(shades_left_of(&shaded, &plain, 120, None));
        assert!(kept, "a recording keeps a picture of the shadow");
    }

    /// Markers along a line 30 points past the map's right edge cast their shadows onto it, on
    /// pixels and in a recording.
    #[test]
    fn markers_along_a_line_past_the_edge_cast_their_shadows_onto_the_map() {
        use rustgis_data::{Dataset, Geometry, GeometryType};
        use rustgis_map::{LineMark, LineMarkers, LineStroke, Marker, Rgba};
        let mut line = Dataset::new("line", GeometryType::Polyline, Vec::new());
        line.push(Some(Geometry::Line(vec![(-60..=60).step_by(5).map(|y| from_centre(90.0, f64::from(y))).collect()])), Vec::new());
        let marks = LineMarkers { mark: LineMark::Marker(Marker::Circle), size: 10.0, interval: 5.0, ..LineMarkers::default() };
        let markers = LineStroke { color: Some(Rgba([200, 0, 0, 255])), width: Some(0.0), markers: Some(marks), ..LineStroke::default() };
        let (shaded, plain, kept) = with_and_without_a_shadow(line, |l| l.line_strokes = vec![markers]);
        assert!(shades_left_of(&shaded, &plain, 120, None));
        assert!(kept, "a recording keeps a picture of the shadow");
    }

    /// A line with more marks past the map's right edge than a stroke draws, which then crosses
    /// the map, keeps its marks on the map with a shadow: they come first.
    #[test]
    fn markers_past_the_edge_leave_room_for_those_on_the_map() {
        use rustgis_data::{Dataset, Geometry, GeometryType};
        use rustgis_map::{LineMark, LineMarkers, LineStroke, Marker, Rgba};
        // 129 sweeps of 90 points past the edge, a mark every half point (over 23,000 marks, past
        // the 20,000 a stroke draws), then across the map's middle row to 55 points left of its
        // centre.
        let mut pts: Vec<_> = (0..130).map(|i| from_centre(70.0 + f64::from(i) * 0.2, if i % 2 == 0 { -45.0 } else { 45.0 })).collect();
        pts.extend([from_centre(70.0, 0.0), from_centre(-55.0, 0.0)]);
        let mut line = Dataset::new("line", GeometryType::Polyline, Vec::new());
        line.push(Some(Geometry::Line(vec![pts])), Vec::new());
        let marks = LineMarkers { mark: LineMark::Marker(Marker::Circle), size: 2.0, interval: 0.5, ..LineMarkers::default() };
        let markers = LineStroke { color: Some(Rgba([200, 0, 0, 255])), width: Some(0.0), markers: Some(marks), ..LineStroke::default() };
        let (shaded, plain, _) = with_and_without_a_shadow(line, |l| l.line_strokes = vec![markers]);
        // A mark is red (200, 0, 0); the blank map is white, its green 255.
        let rgb = |pm: &Pixmap| pm.pixel(10, 50).map_or((0, 255), |p| (i32::from(p.red()), i32::from(p.green())));
        let ((red, green), (shaded_red, shaded_green)) = (rgb(&plain), rgb(&shaded));
        assert!(red > 150 && green < 60, "a mark on the map without a shadow: {:?}", (red, green));
        assert!(shaded_green < 60 && (shaded_red - red).abs() <= 2, "and with one: {:?}", (shaded_red, shaded_green));
    }

    /// A line whose marks on the map all draw, but with those past its edge that cast its drop
    /// shadow, or its outer glow, are more than a stroke draws, says so with either, and nothing
    /// without (#4079).
    #[test]
    fn marks_past_the_edge_left_out_for_the_shadow_are_said() {
        use rustgis_data::{Coord, Dataset, Geometry, GeometryType};
        use rustgis_map::{Basemap, Camera, LineMark, LineMarkers, LineStroke, Map, Marker, Rgba};
        // 70 sweeps of 100 points across the map, a mark every half point (14,000 marks), then 56
        // of 90 points between 70 and 81 points right of its centre (over 10,000), past its right
        // edge (60) and within the shadow's 40 points.
        let mut pts: Vec<_> = (0..=70).map(|i| from_centre(if i % 2 == 0 { -50.0 } else { 50.0 }, f64::from(i) - 35.0)).collect();
        pts.extend((0..57).map(|i| from_centre(70.0 + f64::from(i) * 0.2, if i % 2 == 0 { -45.0 } else { 45.0 })));
        let mut line = Dataset::new("line", GeometryType::Polyline, Vec::new());
        line.push(Some(Geometry::Line(vec![pts])), Vec::new());
        let mut map = Map::new("Map");
        map.basemap = Basemap::Blank;
        map.graticule = false;
        let id = map.add_dataset(line);
        let marks = LineMarkers { mark: LineMark::Marker(Marker::Circle), size: 1.0, interval: 0.5, ..LineMarkers::default() };
        let markers = LineStroke { color: Some(Rgba([200, 0, 0, 255])), width: Some(0.0), markers: Some(marks), ..LineStroke::default() };
        map.layer_mut(id).unwrap().line_strokes = vec![markers];
        let camera = Camera { center: Coord::new(0.0, 0.0), res: 20.0, bearing: 0.0, pitch: 0.0 };
        let view = crate::View { width: 120.0, height: 100.0, pixels_per_point: 1.0, camera, sky: false };
        let said = |map: &mut Map| crate::shadows_said(|| crate::render_pixmap(map, &view).unwrap()).1.notices;
        assert!(said(&mut map).is_empty(), "without a shadow, the marks on the map all draw");
        map.layer_mut(id).unwrap().shadow = Some(DropShadow { dx: -40.0, dy: 0.0, blur: 0.0, opacity: 1.0, ..DropShadow::default() });
        let capped = "line: 1 line(s) have more marks or arrows than are drawn, as a stroke draws at most 20,000 of them on a line (fewer arrows along huge curves), those past the map's edge for a drop shadow or outer glow included; zooming in, or a longer interval between marks placed at an interval, may draw them all";
        assert_eq!(said(&mut map).into_iter().map(|n| n.text).collect::<Vec<_>>(), vec![capped.to_string()]);
        // An outer glow alone, reaching 40 points past every edge, places them the same way.
        let layer = map.layer_mut(id).unwrap();
        layer.shadow = None;
        layer.glow = Some(OuterGlow { spread: 40.0, blur: 0.0, opacity: 1.0, ..OuterGlow::default() });
        assert_eq!(said(&mut map).into_iter().map(|n| n.text).collect::<Vec<_>>(), vec![capped.to_string()]);
    }

    /// A graphic's picture 20 to 40 points past the map's right edge casts its shadow onto it, on
    /// pixels and in a recording.
    #[test]
    fn a_picture_past_the_edge_casts_its_shadow_onto_the_map() {
        use base64::Engine;
        use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value};
        let mut bytes = Vec::new();
        image::RgbaImage::from_pixel(4, 4, image::Rgba([200, 0, 0, 255]))
            .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        let png = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let fields = vec![Field::new("kind", FieldType::Text), Field::new("image", FieldType::Text)];
        let mut graphics = Dataset::new("graphics", GeometryType::Polygon, fields);
        let ring = [(80.0, -10.0), (100.0, -10.0), (100.0, 10.0), (80.0, 10.0), (80.0, -10.0)].map(|(x, y)| from_centre(x, y)).to_vec();
        graphics.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Value::Text("picture".into()), Value::Text(png)]);
        let (shaded, plain, kept) = with_and_without_a_shadow(graphics, |l| l.graphics = true);
        assert!(shades_left_of(&shaded, &plain, 120, None));
        assert!(kept, "a recording keeps a picture of the shadow");
    }

    /// A polygon past the box paths are clipped to (the image with a margin of half its size and
    /// 64 pixels), but within its shadow's reach, still casts its shadow onto the map.
    #[test]
    fn a_polygon_past_the_clip_box_casts_its_shadow_into_the_map() {
        let inward = DropShadow { dx: -100.0, dy: 0.0, blur: 0.0, opacity: 1.0, ..DropShadow::default() };
        // 85 points past the right edge, at 3 pixels a point: 255 pixels, past the clip box's
        // 244 (180 and 64), within the shadow's 301. Its shadow falls 15 to 65 points left of it.
        let (mut map, mut view) = square_past_the_edge(85.0, Some(inward));
        view.pixels_per_point = 3.0;
        let pixels = crate::render_pixmap(&mut map, &view).unwrap();
        // The default fill is see-through, and so is its shadow: grey on the white map.
        let shade = pixels.pixel(115 * 3, 50 * 3).unwrap();
        assert!(shade.red() < 128, "the shadow reaches the map: {shade:?}");
    }

    /// A feature just past the map's edge, its shadow offset inward, darkens the strip along the
    /// edge: on pixels, opaque or see-through, and in a recording (PDF, SVG).
    #[test]
    fn a_feature_past_the_edge_casts_its_shadow_into_the_map() {
        let inward = DropShadow { dx: -20.0, dy: 0.0, blur: 0.0, opacity: 1.0, ..DropShadow::default() };
        // Within the frame's own margin for features (5 %), and past it.
        for past in [3.0, 10.0] {
            for opacity in [1.0, 0.5] {
                let (mut map, view) = square_past_the_edge(past, Some(inward));
                let id = map.layers[0].id;
                map.layer_mut(id).unwrap().transparency = (1.0 - opacity) * 100.0;
                let pixels = crate::render_pixmap(&mut map, &view).unwrap();
                map.layer_mut(id).unwrap().shadow = None;
                let plain = crate::render_pixmap(&mut map, &view).unwrap();
                map.layer_mut(id).unwrap().shadow = Some(inward);
                // The square moved 20 points left covers the last 20 - `past` columns.
                let (strip, bare) = (pixels.pixel(118, 50).unwrap(), plain.pixel(118, 50).unwrap());
                assert!(strip.red() < bare.red(), "past {past}, opacity {opacity}: the edge strip is shaded");
                assert_eq!(pixels.pixel(60, 50), plain.pixel(60, 50), "nothing far from the edge");
                let recorded = crate::render_drawing(&mut map, &view).unwrap().finish().2;
                assert!(holds_a_picture(&recorded), "past {past}, opacity {opacity}: the recording keeps the shadow");
            }
        }
        assert!(crate::approximations::take().is_empty(), "nothing said");
    }

    /// A feature past the map's edge filled as pictures cast its shadow onto the map too: a
    /// shapeburst past the left edge on pixels (drawn moved onto the map), a conical gradient past
    /// the right edge in a recording (its picture kept past the canvas).
    #[test]
    fn a_feature_filled_as_pictures_past_the_edge_casts_its_shadow() {
        use rustgis_map::fills::{FillLayer, FillPattern};
        let burst = FillPattern::Shapeburst {
            color2: rustgis_map::Rgba::rgb(0, 0, 255),
            stops: Default::default(),
            discrete: false,
            distance: None,
            blur: 0,
            ignore_rings: false,
        };
        let rightward = DropShadow { dx: 20.0, dy: 0.0, blur: 0.0, opacity: 1.0, ..DropShadow::default() };
        let (mut map, view) = square_at(-55.0, Some(rightward));
        map.layers[0].fill_layers = vec![FillLayer { level: None, color: None, pattern: burst }];
        let pixels = crate::render_pixmap(&mut map, &view).unwrap();
        map.layers[0].shadow = None;
        let plain = crate::render_pixmap(&mut map, &view).unwrap();
        let (strip, bare) = (pixels.pixel(1, 50).unwrap(), plain.pixel(1, 50).unwrap());
        assert!(strip.red() < bare.red(), "a shapeburst past the left edge shades it");
        // A conical gradient, which a PDF can't shade: kept as a picture of it.
        let conical: FillPattern = serde_json::from_str(r#"{"kind": "gradient", "shape": "conical"}"#).unwrap();
        let inward = DropShadow { dx: -20.0, ..rightward };
        let (mut map, view) = square_past_the_edge(5.0, Some(inward));
        map.layers[0].fill_layers = vec![FillLayer { level: None, color: None, pattern: conical }];
        // No outline, which a recording keeps as a path past the edge.
        let unlined = rustgis_map::Symbol { stroke_width: 0.0, ..map.layers[0].symbol(0) };
        map.layers[0].renderer = rustgis_map::Renderer::Single(unlined);
        let recorded = crate::render_drawing(&mut map, &view).unwrap().finish().2;
        assert!(holds_a_picture(&recorded), "a conical gradient past the right edge casts its shadow in a recording");
    }

    /// When the picture a see-through layer with a shadow is drawn on (padded, on pixels) can't
    /// be reserved, the layer is drawn as without its shadow, on pixels and in a recording, and
    /// that is said, instead of aborting.
    #[test]
    fn a_see_through_layer_without_memory_for_its_pad_is_drawn_without_its_shadow() {
        let inward = DropShadow { dx: -20.0, dy: 0.0, blur: 2.0, opacity: 1.0, ..DropShadow::default() };
        let (mut map, view) = square_past_the_edge(-30.0, None);
        let id = map.layers[0].id;
        map.layer_mut(id).unwrap().transparency = 50.0;
        let plain = crate::render_pixmap(&mut map, &view).unwrap();
        let plain_items = crate::render_drawing(&mut map, &view).unwrap().finish().2;
        crate::approximations::take();
        map.layer_mut(id).unwrap().shadow = Some(inward);
        // Room for a picture of the map, not for one with the pad round it.
        PIXMAP_LIMIT.with(|l| l.set(Some(120 * 100)));
        let pixels = crate::render_pixmap(&mut map, &view).unwrap();
        let said_on_pixels = crate::approximations::take();
        // A recording has no pad round its canvas: no room for the canvas itself.
        PIXMAP_LIMIT.with(|l| l.set(Some(120 * 100 - 1)));
        let items = crate::render_drawing(&mut map, &view).unwrap().finish().2;
        let said_in_recording = crate::approximations::take();
        PIXMAP_LIMIT.with(|l| l.set(None));
        assert!(pixels == plain, "drawn as without the shadow");
        assert!(!holds_a_picture(&plain_items) && !holds_a_picture(&items), "no shadow's picture in the recording");
        assert_eq!(items.len(), plain_items.len());
        for said in [said_on_pixels, said_in_recording] {
            assert!(format!("{said:?}").contains("its drop shadow isn't drawn"), "{said:?}");
        }
        // With the memory, it casts one.
        assert!(crate::render_pixmap(&mut map, &view).unwrap() != plain);
    }

    /// A pad past the memory planned for it isn't reserved: the layer is drawn as without its
    /// shadow, on pixels and in a recording, and that is said.
    #[test]
    fn a_pad_past_the_memory_planned_is_drawn_without_its_shadow() {
        let inward = DropShadow { dx: -20.0, dy: 0.0, blur: 2.0, opacity: 1.0, ..DropShadow::default() };
        let (mut map, view) = square_past_the_edge(-30.0, None);
        let id = map.layers[0].id;
        map.layer_mut(id).unwrap().transparency = 50.0;
        let plain = crate::render_pixmap(&mut map, &view).unwrap();
        let plain_items = crate::render_drawing(&mut map, &view).unwrap().finish().2;
        crate::approximations::take();
        map.layer_mut(id).unwrap().shadow = Some(inward);
        // Room for any picture, but for no more than 100 pixels round one.
        PAD_LIMIT.with(|l| l.set(Some(100)));
        let pixels = crate::render_pixmap(&mut map, &view).unwrap();
        let said_on_pixels = crate::approximations::take();
        let items = crate::render_drawing(&mut map, &view).unwrap().finish().2;
        let said_in_recording = crate::approximations::take();
        PAD_LIMIT.with(|l| l.set(None));
        assert!(pixels == plain, "drawn as without the shadow");
        assert!(!holds_a_picture(&plain_items) && !holds_a_picture(&items), "no shadow's picture in the recording");
        for said in [said_on_pixels, said_in_recording] {
            assert!(format!("{said:?}").contains("its drop shadow isn't drawn"), "{said:?}");
        }
        // Within it, it casts one, on pixels and in a recording.
        assert!(crate::render_pixmap(&mut map, &view).unwrap() != plain);
        assert!(holds_a_picture(&crate::render_drawing(&mut map, &view).unwrap().finish().2));
        // A recording refuses the pad before it draws past its canvas: a conical gradient across
        // the right edge is kept as the same picture as without the shadow, not one as far past.
        use rustgis_map::fills::{FillLayer, FillPattern};
        let conical: FillPattern = serde_json::from_str(r#"{"kind": "gradient", "shape": "conical"}"#).unwrap();
        let (mut map, view) = square_past_the_edge(-20.0, None);
        map.layers[0].fill_layers = vec![FillLayer { level: None, color: None, pattern: conical }];
        let plain = picture_sizes(&crate::render_drawing(&mut map, &view).unwrap().finish().2);
        map.layers[0].shadow = Some(inward);
        PAD_LIMIT.with(|l| l.set(Some(100)));
        let refused = picture_sizes(&crate::render_drawing(&mut map, &view).unwrap().finish().2);
        PAD_LIMIT.with(|l| l.set(None));
        assert!(!plain.is_empty());
        assert_eq!(refused, plain);
    }

    /// The width and height of every picture a recording holds, in turn.
    fn picture_sizes(items: &[crate::vector::Item]) -> Vec<(u32, u32)> {
        use crate::vector::Item;
        items
            .iter()
            .flat_map(|i| match i {
                Item::Image(p) => vec![(p.pixels.width, p.pixels.height)],
                Item::Group(g) => picture_sizes(&g.items),
                _ => Vec::new(),
            })
            .collect()
    }

    /// A shadow moved wholly off the canvas still blurs back onto it; a hard one moved off draws
    /// nothing.
    #[test]
    fn a_shadow_moved_off_the_canvas_blurs_back_onto_it() {
        let mut c = Canvas::new(60, 60).unwrap();
        let mut paint = Paint::default();
        paint.set_color(Color::BLACK);
        let edge = PathBuilder::from_rect(Rect::from_xywh(58.0, 20.0, 2.0, 20.0).unwrap());
        c.fill_path(&edge, &paint, tiny_skia::FillRule::Winding, Transform::identity(), None);
        let soft = DropShadow { dx: 4.0, dy: 0.0, blur: 6.0, opacity: 1.0, ..DropShadow::default() };
        let pm = cast(c.pixels(), &soft, 1.0, Pad::default());
        let Cast::Shadow { pixmap, x, y } = pm else { panic!("a shadow spread back onto the canvas") };
        assert!(x > 40 && y >= 0 && x + pixmap.width() as i32 == 60, "cut to the canvas: {x}, {y}");
        let on_canvas_left_of_the_bar = pixmap.pixel(57 - x as u32, 30 - y as u32).map_or(0, |p| p.alpha());
        assert!(on_canvas_left_of_the_bar > 0, "the blur spreads it back");
        let hard = DropShadow { blur: 0.0, ..soft };
        assert!(matches!(cast(c.pixels(), &hard, 1.0, Pad::default()), Cast::Nothing));
    }

    /// A 60 × 60 canvas with a black 20 × 20 square at (20, 20).
    fn square_on(mut c: Canvas) -> Canvas {
        let mut paint = Paint::default();
        paint.set_color(Color::BLACK);
        c.fill_path(
            &PathBuilder::from_rect(Rect::from_xywh(20.0, 20.0, 20.0, 20.0).unwrap()),
            &paint,
            tiny_skia::FillRule::Winding,
            Transform::identity(),
            None,
        );
        c
    }

    fn alpha(pm: &Pixmap, x: u32, y: u32) -> u8 {
        pm.pixel(x, y).map_or(0, |p| p.alpha())
    }

    /// A shadow of 4 × 4 px down and right, 50% black.
    fn hard() -> DropShadow {
        DropShadow { dx: 4.0, dy: 4.0, blur: 0.0, opacity: 0.5, ..DropShadow::default() }
    }

    #[test]
    fn the_shadow_falls_only_on_the_side_of_its_offset() {
        let mut c = square_on(Canvas::new(60, 60).unwrap());
        assert!(under(&mut c, &hard(), 1.0));
        let pm = c.into_pixmap();
        // The square itself is unchanged, black and opaque.
        assert_eq!(pm.pixel(30, 30).map(|p| (p.red(), p.alpha())), Some((0, 255)));
        // Below and to the right of it: the shadow, half opaque.
        assert_eq!(alpha(&pm, 42, 30), 128);
        assert_eq!(alpha(&pm, 30, 42), 128);
        assert_eq!(alpha(&pm, 42, 42), 128);
        // Above and to its left: nothing.
        for (x, y) in [(18, 30), (30, 18), (18, 18), (42, 22), (22, 42)] {
            assert_eq!(alpha(&pm, x, y), 0, "at ({x}, {y})");
        }
    }

    #[test]
    fn a_blurred_shadow_has_a_soft_edge() {
        let s = DropShadow { blur: 6.0, ..hard() };
        let mut c = square_on(Canvas::new(60, 60).unwrap());
        assert!(under(&mut c, &s, 1.0));
        let pm = c.into_pixmap();
        // Across the shadow's right edge (x = 44 unblurred), on a row through its middle: falling
        // step by step from inside to outside, over several pixels, not at once.
        let across: Vec<u8> = (38..52).map(|x| alpha(&pm, x, 34)).collect();
        assert!(across.windows(2).all(|w| w[0] >= w[1]), "{across:?}");
        let between = across.iter().filter(|a| (1..127).contains(*a)).count();
        assert!(between >= 4, "a soft edge, {across:?}");
        assert!(across[0] > 100 && across[13] == 0, "{across:?}");
    }

    /// A grid past the memory planned for it isn't worked out: the layer is left as drawn, and
    /// `under` says the shadow is left out.
    #[test]
    fn a_grid_past_the_memory_planned_casts_no_shadow() {
        let mut c = square_on(Canvas::new(60, 60).unwrap());
        let before = c.pixmap().clone();
        GRID_LIMIT.with(|l| l.set(Some(100)));
        let left_out = !under(&mut c, &hard(), 1.0);
        GRID_LIMIT.with(|l| l.set(None));
        assert!(left_out);
        assert_eq!(c.pixmap().data(), before.data());
        assert!(under(&mut c, &hard(), 1.0), "within it, it is cast");
    }

    #[test]
    fn the_offset_is_in_points() {
        // At 2 pixels a point (a 144 dpi export), 4 points are 8 pixels.
        let mut c = square_on(Canvas::new(60, 60).unwrap());
        assert!(under(&mut c, &hard(), 2.0));
        let pm = c.into_pixmap();
        assert_eq!(alpha(&pm, 46, 30), 128);
        assert_eq!(alpha(&pm, 30, 46), 128);
        assert_eq!(alpha(&pm, 49, 30), 0);
    }

    #[test]
    fn no_shadow_without_opacity_and_none_from_nothing() {
        let mut c = square_on(Canvas::new(60, 60).unwrap());
        let before = c.pixmap().clone();
        assert!(under(&mut c, &DropShadow { opacity: 0.0, ..hard() }, 1.0));
        assert_eq!(c.pixmap().data(), before.data());
        let mut empty = Canvas::new(60, 60).unwrap();
        assert!(under(&mut empty, &hard(), 1.0));
        assert!(empty.pixmap().pixels().iter().all(|p| p.alpha() == 0));
    }

    #[test]
    fn a_recording_keeps_the_layer_as_vectors_over_one_picture() {
        let mut c = square_on(Canvas::recording(60, 60).unwrap());
        assert!(under(&mut c, &hard(), 1.0));
        let (_, _, items) = c.into_drawing().unwrap().finish();
        use crate::vector::Item;
        let [Item::Image(pic), Item::Fill { .. }] = items.as_slice() else { panic!("a picture, then the square as a path") };
        // Cropped to the shadow: the square moved by 4 px, 20 px across.
        assert_eq!((pic.pixels.width, pic.pixels.height), (20, 20));
    }

    /// A glow of `spread` px, no blur, opaque white.
    fn white_glow(spread: f64) -> OuterGlow {
        OuterGlow { spread, blur: 0.0, opacity: 1.0, ..OuterGlow::default() }
    }

    /// The colour at (`x`, `y`) of `pm` placed over black.
    fn over_black(pm: &Pixmap, x: u32, y: u32) -> Option<(u8, u8, u8)> {
        pm.pixel(x, y).map(|p| (p.red(), p.green(), p.blue()))
    }

    /// The issue's case: a red point with a white glow over a black map lights the pixels round
    /// the marker, as far as the spread, on every side alike, and leaves the marker red.
    #[test]
    fn a_glow_lights_round_a_red_point_and_leaves_it_red() {
        let mut c = Canvas::new(60, 60).unwrap();
        let mut paint = Paint::default();
        paint.set_color(Color::from_rgba8(255, 0, 0, 255));
        let disc = PathBuilder::from_circle(30.0, 30.0, 6.0).unwrap();
        c.fill_path(&disc, &paint, tiny_skia::FillRule::Winding, Transform::identity(), None);
        assert!(under(&mut c, &white_glow(3.0), 1.0));
        let pm = c.into_pixmap();
        assert_eq!(over_black(&pm, 30, 30), Some((255, 0, 0)), "the marker stays red");
        // 2 px past the disc's edge on each side, lit white; 5 px past it, still black.
        for (x, y) in [(38, 30), (21, 30), (30, 38), (30, 21)] {
            assert_eq!(over_black(&pm, x, y), Some((255, 255, 255)), "lit at ({x}, {y})");
        }
        for (x, y) in [(41, 30), (18, 30), (30, 41), (30, 18)] {
            assert_eq!(alpha(&pm, x, y), 0, "dark at ({x}, {y})");
        }
    }

    /// A translucent layer is widened as an opaque one is: a 40% fill's glow spreads round it at
    /// the glow's full opacity, and under the fill the glow is only as strong as the fill.
    #[test]
    fn a_translucent_layer_is_widened_and_stays_see_through() {
        let mut c = Canvas::new(60, 60).unwrap();
        let mut paint = Paint::default();
        paint.set_color(Color::from_rgba8(0, 0, 0, 102));
        c.fill_path(
            &PathBuilder::from_rect(Rect::from_xywh(20.0, 20.0, 20.0, 20.0).unwrap()),
            &paint,
            tiny_skia::FillRule::Winding,
            Transform::identity(),
            None,
        );
        assert!(under(&mut c, &white_glow(4.0), 1.0));
        let pm = c.into_pixmap();
        assert_eq!(alpha(&pm, 16, 30), 255, "4 px beside a side");
        assert_eq!(alpha(&pm, 14, 30), 0);
        // Inside, the glow beneath keeps the fill's 40%, as a shadow does: 0.4 + 0.6 × 0.4.
        assert_eq!(alpha(&pm, 30, 30), 163, "inside, not raised to the glow's opacity");
    }

    /// A hairline alone on its layer, its pixels drawn half covered, glows at the glow's full
    /// opacity, as the same line drawn wider in a sharper export does (not at the line's alpha).
    #[test]
    fn a_hairline_glows_as_a_wide_line_does() {
        let mut c = Canvas::new(60, 60).unwrap();
        let mut paint = Paint::default();
        paint.set_color(Color::BLACK);
        c.fill_path(
            &PathBuilder::from_rect(Rect::from_xywh(30.25, 10.0, 0.5, 40.0).unwrap()),
            &paint,
            tiny_skia::FillRule::Winding,
            Transform::identity(),
            None,
        );
        assert!(under(&mut c, &white_glow(2.0), 1.0));
        let pm = c.into_pixmap();
        assert_eq!((alpha(&pm, 28, 30), alpha(&pm, 32, 30)), (255, 255), "2 px either side");
    }

    /// The spread widens a shape by a disc, not a square: beside a square's side it reaches its
    /// full width, past its corner it rounds off. In points, as a shadow's offset is.
    #[test]
    fn a_glow_spreads_round_and_in_points() {
        let mut c = square_on(Canvas::new(60, 60).unwrap());
        assert!(under(&mut c, &white_glow(4.0), 1.0));
        let pm = c.into_pixmap();
        assert_eq!(alpha(&pm, 16, 30), 255, "4 px beside a side");
        assert_eq!(alpha(&pm, 16, 16), 0, "4 px across and up from the corner, past the disc");
        assert_eq!(alpha(&pm, 18, 17), 255, "within it");
        assert!((1..255).contains(&alpha(&pm, 17, 17)), "its edge, smooth");
        // At 2 pixels a point, 2 points are 4 pixels.
        let mut c = square_on(Canvas::new(60, 60).unwrap());
        assert!(under(&mut c, &white_glow(2.0), 2.0));
        let pm = c.into_pixmap();
        assert_eq!((alpha(&pm, 16, 30), alpha(&pm, 15, 30)), (255, 0));
    }

    /// With both, the glow lies over the shadow, each cast from the layer alone: beside the
    /// square, the glow's white; further along the offset, the shadow's black, which the glow
    /// isn't cast from.
    #[test]
    fn the_glow_lies_over_the_shadow() {
        let mut c = square_on(Canvas::new(60, 60).unwrap());
        let shadow = DropShadow { dx: 8.0, dy: 0.0, blur: 0.0, opacity: 1.0, ..DropShadow::default() };
        assert!(under(&mut c, Beneath { shadow: Some(shadow), glow: Some(white_glow(2.0)) }, 1.0));
        let pm = c.into_pixmap();
        assert_eq!(over_black(&pm, 41, 30), Some((255, 255, 255)), "the glow, over the shadow");
        assert_eq!((over_black(&pm, 46, 30), alpha(&pm, 46, 30)), (Some((0, 0, 0)), 255), "the shadow");
        assert_eq!(alpha(&pm, 51, 30), 0, "no glow round the shadow");
    }

    /// A glow pads the map on every side, as far as its spread and blur reach.
    #[test]
    fn a_glow_pads_every_side() {
        let p = Pad::of(&white_glow(3.0), 1.0);
        assert_eq!((p.left, p.top, p.right, p.bottom), (5, 5, 5, 5));
        let shadow = DropShadow { dx: 10.0, dy: 0.0, blur: 0.0, ..DropShadow::default() };
        let both = Pad::of(Beneath { shadow: Some(shadow), glow: Some(white_glow(3.0)) }, 1.0);
        assert_eq!((both.left, both.top, both.right, both.bottom), (11, 5, 5, 5), "the furthest of the two on each side");
    }

    /// In a recording, the layer stays vectors over two pictures: the shadow's beneath the glow's,
    /// each cropped to what it casts.
    #[test]
    fn a_recording_keeps_the_layer_over_its_shadow_and_glow() {
        let mut c = square_on(Canvas::recording(60, 60).unwrap());
        assert!(under(&mut c, Beneath { shadow: Some(hard()), glow: Some(white_glow(2.0)) }, 1.0));
        let (_, _, items) = c.into_drawing().unwrap().finish();
        use crate::vector::Item;
        let [Item::Image(shadow), Item::Image(glow), Item::Fill { .. }] = items.as_slice() else {
            panic!("the shadow, the glow, then the square as a path")
        };
        assert_eq!((shadow.pixels.width, shadow.pixels.height), (20, 20));
        assert_eq!((glow.pixels.width, glow.pixels.height), (24, 24), "2 px round the square");
    }

    /// Without the memory for one of them, neither is drawn and it is said left out.
    #[test]
    fn a_glow_past_the_memory_planned_leaves_both_out() {
        let mut c = square_on(Canvas::new(60, 60).unwrap());
        let before = c.pixmap().clone();
        GRID_LIMIT.with(|l| l.set(Some(30 * 30)));
        // The shadow's grid fits (22 × 22 cells); the glow's (32 × 32) doesn't.
        let left_out = !under(&mut c, Beneath { shadow: Some(hard()), glow: Some(white_glow(4.0)) }, 1.0);
        GRID_LIMIT.with(|l| l.set(None));
        assert!(left_out);
        assert_eq!(c.pixmap().data(), before.data());
    }

    /// The glow's picture, held while the shadow is cast, counts against the shadow's grid: each
    /// fits alone (a 32 × 32 and a 36 × 36 grid, under 1,400 cells), not the shadow's grid with the
    /// glow's 28 × 28 picture (half a cell a pixel), so both are left out.
    #[test]
    fn the_glows_picture_counts_against_the_shadows_grid() {
        let shadow = DropShadow { blur: 6.0, ..hard() };
        let fits = |b: Beneath| {
            let mut c = square_on(Canvas::new(60, 60).unwrap());
            GRID_LIMIT.with(|l| l.set(Some(1_400)));
            let cast = under(&mut c, b, 1.0);
            GRID_LIMIT.with(|l| l.set(None));
            cast
        };
        assert!(fits(Beneath { shadow: Some(shadow), glow: None }), "the shadow alone");
        assert!(fits(Beneath { shadow: None, glow: Some(white_glow(4.0)) }), "the glow alone");
        assert!(!fits(Beneath { shadow: Some(shadow), glow: Some(white_glow(4.0)) }), "both");
    }

    /// End to end: a point's glow lights the map round its marker, and a point just past the
    /// map's right edge lights the edge, as the pad round the map holds it.
    #[test]
    fn a_glow_is_drawn_round_the_marker_and_from_past_the_edge() {
        use rustgis_data::Coord;
        use rustgis_map::{Basemap, Camera, Map};
        let mut map = Map::new("Map");
        map.basemap = Basemap::Blank;
        map.graticule = false;
        let id = map.add_dataset(points_at(&[0.0, 66.0]));
        let camera = Camera { center: Coord::new(0.0, 0.0), res: 20.0, bearing: 0.0, pitch: 0.0 };
        let view = crate::View { width: 120.0, height: 100.0, pixels_per_point: 1.0, camera, sky: false };
        let plain = crate::render_pixmap(&mut map, &view).unwrap();
        assert!(!holds_a_picture(&crate::render_drawing(&mut map, &view).unwrap().finish().2), "no picture without a glow");
        let blue = rustgis_map::Rgba::rgb(0, 0, 255);
        map.layer_mut(id).unwrap().glow = Some(OuterGlow { spread: 10.0, blur: 0.0, color: blue, opacity: 1.0 });
        let glowed = crate::render_pixmap(&mut map, &view).unwrap();
        let rgb = |pm: &Pixmap, x: u32| over_black(pm, x, 50);
        assert_eq!(rgb(&glowed, 60), rgb(&plain, 60), "the marker keeps its colour");
        let lit = |x: u32| rgb(&plain, x) != Some((0, 0, 255)) && rgb(&glowed, x) == Some((0, 0, 255));
        assert!((61..80).any(lit), "lit round the marker");
        assert!(lit(119), "lit at the edge by the point past it");
        assert!(holds_a_picture(&crate::render_drawing(&mut map, &view).unwrap().finish().2), "kept as a picture in a recording");
    }

    /// What frames drawn on this thread said since the last take, each with its loss code.
    fn said_with_codes() -> Vec<(Option<rustgis_data::loss::LossCode>, String)> {
        crate::approximations::take().into_iter().map(|n| (n.loss, n.text)).collect()
    }

    /// A see-through layer whose shadow has no memory for its pictures is said as a dropped
    /// effect (#4109), so a strict run, Python and the MCP tools see it; drawn whole, it says
    /// nothing.
    #[test]
    fn a_shadow_without_memory_for_its_pictures_is_a_dropped_effect() {
        let inward = DropShadow { dx: -20.0, dy: 0.0, blur: 2.0, opacity: 1.0, ..DropShadow::default() };
        let (mut map, view) = square_past_the_edge(-30.0, Some(inward));
        map.layers[0].transparency = 50.0;
        crate::approximations::take();
        crate::render_pixmap(&mut map, &view).unwrap();
        let whole = said_with_codes();
        assert!(whole.is_empty(), "drawn whole: {whole:?}");
        // Room for a picture of the map, not for one with the pad round it.
        PIXMAP_LIMIT.with(|l| l.set(Some(120 * 100)));
        crate::render_pixmap(&mut map, &view).unwrap();
        PIXMAP_LIMIT.with(|l| l.set(None));
        let left_out = "squares: its drop shadow isn't drawn, as there isn't memory for the pictures it is cast with; a smaller export or view may draw it";
        assert_eq!(said_with_codes(), [(Some(rustgis_data::loss::LossCode::DroppedEffect), left_out.to_string())]);
    }

    /// A tilted view's extrusions of a shadowed or glowing layer cast none of the effect, said as
    /// a dropped effect (#4109); flat, or without either effect, nothing is said.
    #[test]
    fn tilted_extrusions_casting_no_shadow_are_a_dropped_effect() {
        let inward = DropShadow { dx: -20.0, dy: 0.0, blur: 2.0, opacity: 1.0, ..DropShadow::default() };
        let (mut map, mut view) = square_at(35.0, Some(inward));
        map.layers[0].extrusion = Some(rustgis_map::effects::Extrusion { height: 500.0, ..Default::default() });
        crate::approximations::take();
        crate::render_pixmap(&mut map, &view).unwrap();
        let flat = said_with_codes();
        assert!(flat.is_empty(), "flat: {flat:?}");
        view.camera.pitch = 30.0;
        crate::render_pixmap(&mut map, &view).unwrap();
        let tilted = "squares: its extrusions cast no drop shadow in a tilted view; the flat map draws it";
        assert_eq!(said_with_codes(), [(Some(rustgis_data::loss::LossCode::DroppedEffect), tilted.to_string())]);
        // A glow alone is named as such.
        map.layers[0].shadow = None;
        map.layers[0].glow = Some(OuterGlow::default());
        crate::render_pixmap(&mut map, &view).unwrap();
        let glowing = "squares: its extrusions cast no outer glow in a tilted view; the flat map draws it";
        assert_eq!(said_with_codes(), [(Some(rustgis_data::loss::LossCode::DroppedEffect), glowing.to_string())]);
        map.layers[0].glow = None;
        crate::render_pixmap(&mut map, &view).unwrap();
        let unshadowed = said_with_codes();
        assert!(unshadowed.is_empty(), "tilted without a shadow or glow: {unshadowed:?}");
    }

    /// A frame stopped while a shadow's grid is worked out stops it before the next row, not
    /// after the last, and the widening of a glow before its next column or row, changing
    /// nothing (#3458). Each row, column and pass looks once, so a look left out changes the
    /// count.
    #[test]
    fn a_stopped_frame_stops_a_shadows_grid_and_its_widening_part_way() {
        // Runs `f` with the frame stopped from look `at` on: what it gives, and its looks.
        fn looking<T>(at: Option<usize>, f: impl FnOnce() -> T) -> (T, usize) {
            LOOKS.with(|n| n.set(0));
            STOP_AT_LOOK.with(|s| s.set(at));
            let out = f();
            STOP_AT_LOOK.with(|s| s.set(None));
            (out, LOOKS.with(std::cell::Cell::get))
        }
        let mut drawn = Pixmap::new(64, 64).unwrap();
        drawn.fill(Color::BLACK);
        let shadow = DropShadow { dx: 2.0, dy: 2.0, blur: 1.0, opacity: 1.0, ..DropShadow::default() };
        let grid = |at| {
            GRID_ROWS.with(|n| n.set(0));
            looking(at, || matches!(cast_within(&drawn, &shadow, 1.0, Pad::default(), usize::MAX), Cast::Shadow { .. }))
        };
        let (shadowed, all) = grid(None);
        let rows = GRID_ROWS.with(std::cell::Cell::get);
        assert!(shadowed && rows > 60 && all == rows + 1, "worked out whole, a look a row and one after: {all} looks, {rows} rows");
        assert_eq!(grid(Some(5)), (false, 5), "stopped at its fifth row");
        // The flag a stopped frame sets is looked at too.
        let frame = crate::cancel::install(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)));
        assert_eq!(grid(None), (false, 1), "stopped before its first row");
        drop(frame);
        // A cell that seeds the widening in the middle of a grid of nothing.
        let seeded = || {
            let mut alpha = vec![0.0f32; 32 * 32];
            alpha[16 * 32 + 16] = 1.0;
            alpha
        };
        let mut widened = seeded();
        // A look a column, a look a row, and one after the last.
        assert_eq!(looking(None, || widen(&mut widened, 32, 32, 3.0)), (Widened::Done, 32 + 32 + 1));
        assert!(widened[16 * 32 + 18] > 0.0, "it widens");
        for (at, pass) in [(10, "down a column"), (40, "along a row")] {
            let mut alpha = seeded();
            assert_eq!(looking(Some(at), || widen(&mut alpha, 32, 32, 3.0)), (Widened::Stopped, at), "{pass}");
            assert_eq!(alpha, seeded(), "a widening stopped {pass} changes nothing");
        }
    }
}
