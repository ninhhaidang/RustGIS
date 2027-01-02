//! The Color and Luminosity blend modes (#3998), composited here: tiny-skia 0.12 holds a colour moved
//! below black to its range by its largest channel instead of its smallest, which leaves a dark,
//! strong colour too bright. As the W3C's Compositing and Blending defines them, and as PDF and SVG
//! viewers draw them.

use tiny_skia::{BlendMode, Mask, PixmapMut, PixmapPaint, PixmapRef, PremultipliedColorU8, Rect, Transform};

type Rgb = [f32; 3];

/// Which of the two colours gives its brightness.
#[derive(Clone, Copy)]
enum Bright {
    Under,
    Over,
}

fn bright_of(mode: BlendMode) -> Option<Bright> {
    match mode {
        BlendMode::Color => Some(Bright::Under),
        BlendMode::Luminosity => Some(Bright::Over),
        _ => None,
    }
}

/// Whether `mode` is one drawn here: what is drawn with it goes through
/// [`place_pixmap`], [`draw_pixmap`] or [`drawn_apart`], not straight to tiny-skia.
pub(crate) fn is_own(mode: BlendMode) -> bool {
    bright_of(mode).is_some()
}

/// `Pixmap::draw_pixmap` of a picture that lies pixel on pixel, right in every blend mode.
pub(crate) fn place_pixmap(pm: &mut PixmapMut, x: i32, y: i32, pixmap: PixmapRef, paint: &PixmapPaint) {
    match bright_of(paint.blend_mode) {
        Some(bright) => composite(pm, (x, y), pixmap, paint.opacity.clamp(0.0, 1.0), None, bright),
        None => pm.draw_pixmap(x, y, pixmap, paint, Transform::identity(), None),
    }
}

/// `Pixmap::draw_pixmap`, right in every blend mode. `false` when there is no memory for the picture
/// a turned or resized one is first drawn on, of the part of `pm` it reaches: nothing is drawn.
#[must_use]
pub(crate) fn draw_pixmap(
    pm: &mut PixmapMut,
    x: i32,
    y: i32,
    pixmap: PixmapRef,
    paint: &PixmapPaint,
    transform: Transform,
    mask: Option<&Mask>,
) -> bool {
    let Some(bright) = bright_of(paint.blend_mode) else {
        pm.draw_pixmap(x, y, pixmap, paint, transform, mask);
        return true;
    };
    // A picture that lies pixel on pixel needs no copy of its own.
    let whole = |v: f32| (v.fract() == 0.0 && v.abs() < 1e6).then_some(v as i32);
    let moved = Transform::from_translate(transform.tx, transform.ty) == transform;
    if let (true, Some(dx), Some(dy)) = (moved, whole(transform.tx), whole(transform.ty)) {
        composite(pm, (x.saturating_add(dx), y.saturating_add(dy)), pixmap, paint.opacity.clamp(0.0, 1.0), mask, bright);
        return true;
    }
    // The part of `pm` it reaches, with the pixel its smoothing spreads to.
    let reach = Rect::from_xywh(x as f32, y as f32, pixmap.width() as f32, pixmap.height() as f32).and_then(|r| r.transform(transform));
    let Some(reach) = reach else { return true };
    let edge = |v: f32, side: u32| v.clamp(0.0, side as f32) as u32;
    let (left, top) = (edge(reach.left().floor() - 1.0, pm.width()), edge(reach.top().floor() - 1.0, pm.height()));
    let (right, bottom) = (edge(reach.right().ceil() + 1.0, pm.width()), edge(reach.bottom().ceil() + 1.0, pm.height()));
    if right <= left || bottom <= top {
        return true;
    }
    let Some(mut own) = crate::shadow::try_pixmap(right - left, bottom - top) else { return false };
    let paint = PixmapPaint { blend_mode: BlendMode::SourceOver, ..*paint };
    own.draw_pixmap(x, y, pixmap, &paint, transform.post_translate(-(left as f32), -(top as f32)), None);
    composite(pm, (left as i32, top as i32), own.as_ref(), 1.0, mask, bright);
    true
}

/// What `draw` draws on `pm` in `mode`, given the mode to draw it in: for the two of this module, on
/// a clear picture as large, which is then composited. `false`, with nothing drawn, when there is no
/// memory for it.
#[must_use]
pub(crate) fn drawn_apart(pm: &mut PixmapMut, mode: BlendMode, draw: impl FnOnce(&mut PixmapMut, BlendMode)) -> bool {
    let Some(bright) = bright_of(mode) else {
        draw(pm, mode);
        return true;
    };
    let Some(mut own) = crate::shadow::try_pixmap(pm.width(), pm.height()) else { return false };
    draw(&mut own.as_mut(), BlendMode::SourceOver);
    composite(pm, (0, 0), own.as_ref(), 1.0, None, bright);
    true
}

/// Composites `over`, its top left at `at`, on `pm`, on as many threads as it is worth.
fn composite(pm: &mut PixmapMut, at: (i32, i32), over: PixmapRef, opacity: f32, mask: Option<&Mask>, bright: Bright) {
    let covered = (pm.width().min(over.width()) as usize).saturating_mul(pm.height().min(over.height()) as usize);
    let threads = if cfg!(target_arch = "wasm32") { 1 } else { rustgis_data::threads::for_items(covered / PIXELS_A_THREAD) };
    composite_on(pm, at, over, opacity, mask, bright, threads);
}

/// [`composite`] on `threads` threads, at most one a row.
fn composite_on(pm: &mut PixmapMut, at: (i32, i32), over: PixmapRef, opacity: f32, mask: Option<&Mask>, bright: Bright, threads: usize) {
    // A mask of another size hides everything, as tiny-skia has it.
    if mask.is_some_and(|m| (m.width(), m.height()) != (pm.width(), pm.height())) {
        return;
    }
    let (width, across) = (pm.width() as usize, over.width() as usize);
    if width == 0 || across == 0 {
        return;
    }
    let height = pm.height() as usize;
    let row_of = |y: usize| usize::try_from(y as i64 - i64::from(at.1)).ok().filter(|y| *y < over.height() as usize);
    let (left, skipped) = (usize::try_from(at.0).unwrap_or(0), usize::try_from(-i64::from(at.0)).unwrap_or(0));
    // The rows from `first` on, each worked out from its own alone, so the threads don't matter.
    let blend = |first: usize, rows: &mut [PremultipliedColorU8]| {
        for (y, row) in (first..).zip(rows.chunks_exact_mut(width)) {
            let Some(from) = row_of(y).and_then(|y| over.pixels().get(y * across..(y + 1) * across)) else { continue };
            let shown = mask.and_then(|m| m.data().get(y * width..(y + 1) * width));
            for (i, (under, over)) in row.iter_mut().skip(left).zip(from.iter().skip(skipped)).enumerate() {
                let share = shown.and_then(|m| m.get(left + i)).map_or(opacity, |m| opacity * f32::from(*m) / 255.0);
                if over.alpha() > 0 && share > 0.0 {
                    *under = mixed(*under, *over, share, bright);
                }
            }
        }
    };
    let threads = threads.min(height);
    if threads <= 1 {
        return blend(0, pm.pixels_mut());
    }
    // Each thread takes the next band; the calling one works too, so a thread that can't be made
    // only slows the frame.
    let per = height.div_ceil(threads);
    let bands: Vec<_> = pm.pixels_mut().chunks_mut(per * width).map(std::sync::Mutex::new).collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let work = || loop {
        let b = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let Some(band) = bands.get(b) else { break };
        blend(b * per, &mut band.lock().unwrap_or_else(|e| e.into_inner()));
    };
    std::thread::scope(|scope| {
        for _ in 1..bands.len() {
            let _ = std::thread::Builder::new().name("rustgis-blend".into()).spawn_scoped(scope, work);
        }
        work();
    });
}

/// The pixels a thread of [`composite`] is worth making for.
const PIXELS_A_THREAD: usize = 1 << 16;

/// `over`, at `share` of its opacity, blended on `under`.
fn mixed(under: PremultipliedColorU8, over: PremultipliedColorU8, share: f32, bright: Bright) -> PremultipliedColorU8 {
    let parts = |c: PremultipliedColorU8| {
        let alpha = f32::from(c.alpha()) / 255.0;
        let own = |v: u8| if c.alpha() == 0 { 0.0 } else { f32::from(v) / f32::from(c.alpha()) };
        ([own(c.red()), own(c.green()), own(c.blue())], alpha)
    };
    let ((below, below_alpha), (above, above_alpha)) = (parts(under), parts(over));
    let above_alpha = above_alpha * share;
    let blend = match bright {
        Bright::Under => with_brightness(above, brightness(below)),
        Bright::Over => with_brightness(below, brightness(above)),
    };
    let alpha = byte(above_alpha + below_alpha * (1.0 - above_alpha));
    let channel = |b: f32, a: f32, mix: f32| {
        let v = a * above_alpha * (1.0 - below_alpha) + b * below_alpha * (1.0 - above_alpha) + mix * above_alpha * below_alpha;
        byte(v).min(alpha)
    };
    let ([br, bg, bb], [ar, ag, ab], [mr, mg, mb]) = (below, above, blend);
    PremultipliedColorU8::from_rgba(channel(br, ar, mr), channel(bg, ag, mg), channel(bb, ab, mb), alpha).unwrap_or(under)
}

fn byte(v: f32) -> u8 {
    (v * 255.0).round().clamp(0.0, 255.0) as u8
}

fn brightness([r, g, b]: Rgb) -> f32 {
    0.3 * r + 0.59 * g + 0.11 * b
}

/// `c` moved to the brightness `to`, drawn in towards that grey where a channel leaves 0 to 1.
fn with_brightness(c: Rgb, to: f32) -> Rgb {
    let by = to - brightness(c);
    let moved = c.map(|v| v + by);
    let low = moved.iter().copied().fold(f32::INFINITY, f32::min);
    let high = moved.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    // The brightness lies between the two, so neither share divides by nothing.
    let mut share = 1.0f32;
    if low < 0.0 {
        share = share.min(to / (to - low));
    }
    if high > 1.0 {
        share = share.min((1.0 - to) / (high - to));
    }
    moved.map(|v| (to + (v - to) * share).clamp(0.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tiny_skia::Pixmap;

    fn filled(w: u32, h: u32, [r, g, b, a]: [u8; 4]) -> Pixmap {
        let mut pm = Pixmap::new(w, h).unwrap();
        pm.fill(tiny_skia::Color::from_rgba8(r, g, b, a));
        pm
    }

    fn pixel(pm: &Pixmap, x: u32, y: u32) -> [u8; 4] {
        pm.pixel(x, y).map(|c| c.demultiply()).map(|c| [c.red(), c.green(), c.blue(), c.alpha()]).unwrap()
    }

    fn near(a: [u8; 4], b: [u8; 4]) -> bool {
        a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 1)
    }

    fn laid(under: [u8; 4], over: [u8; 4], mode: BlendMode) -> [u8; 4] {
        let mut pm = filled(1, 1, under);
        let paint = PixmapPaint { blend_mode: mode, ..PixmapPaint::default() };
        assert!(draw_pixmap(&mut pm.as_mut(), 0, 0, filled(1, 1, over).as_ref(), &paint, Transform::identity(), None));
        pixel(&pm, 0, 0)
    }

    /// Colours worked out by hand from the W3C's formulas, those that leave the range at either end
    /// among them.
    #[test]
    fn colours_past_the_range_keep_the_brightness_asked_for() {
        for (under, over, mode, want) in [
            ([30, 70, 220, 255], [30, 30, 30, 255], BlendMode::Luminosity, [0, 27, 128, 255]),
            ([200, 60, 40, 255], [40, 40, 40, 255], BlendMode::Luminosity, [107, 13, 0, 255]),
            ([30, 30, 30, 255], [230, 60, 40, 255], BlendMode::Color, [83, 9, 0, 255]),
            ([255, 0, 0, 255], [255, 255, 255, 255], BlendMode::Luminosity, [255, 255, 255, 255]),
            ([60, 60, 60, 255], [255, 0, 0, 255], BlendMode::Color, [200, 0, 0, 255]),
        ] {
            let seen = laid(under, over, mode);
            assert!(near(seen, want), "{over:?} over {under:?}: {seen:?}, not {want:?}");
        }
    }

    /// A picture drawn on several threads, whatever this machine has, comes out as on one.
    #[test]
    fn threads_change_no_pixel() {
        let (w, h) = (64, 50);
        let mut over = Pixmap::new(w - 11, h - 7).unwrap();
        for (i, p) in over.pixels_mut().iter_mut().enumerate() {
            let v = |k: usize| (i * k % 251) as u8;
            *p = tiny_skia::ColorU8::from_rgba(v(3), v(7), v(11), v(13)).premultiply();
        }
        let on = |threads| {
            let mut pm = filled(w, h, [200, 60, 40, 255]);
            composite_on(&mut pm.as_mut(), (9, -5), over.as_ref(), 0.7, None, Bright::Under, threads);
            pm
        };
        let one = on(1);
        for threads in [4, 7, 1000] {
            assert!(on(threads).data() == one.data(), "{threads}");
        }
    }

    /// What is see-through takes and gives its share: over nothing it is itself, nothing over a
    /// colour leaves it, and half of it goes half the way.
    #[test]
    fn see_through_colours_blend_by_their_share() {
        for mode in [BlendMode::Color, BlendMode::Luminosity] {
            assert!(near(laid([0; 4], [200, 60, 40, 255], mode), [200, 60, 40, 255]));
            assert_eq!(laid([200, 60, 40, 255], [0; 4], mode), [200, 60, 40, 255]);
        }
        let seen = laid([200, 60, 40, 255], [40, 40, 40, 128], BlendMode::Luminosity);
        assert!(near(seen, [153, 36, 20, 255]), "{seen:?}");
    }

    /// Placed off the edges, masked and at an opacity, a picture reaches the same pixels however it
    /// is drawn: as it lies, moved, or halved on a picture of its own no larger than it needs.
    #[test]
    fn a_moved_picture_is_blended_as_one_in_place() {
        let (over, twice) = (filled(4, 4, [40, 40, 40, 255]), filled(8, 8, [40, 40, 40, 255]));
        let mut mask = Mask::new(9, 9).unwrap();
        mask.data_mut().iter_mut().enumerate().for_each(|(i, m)| *m = if i % 9 == 1 { 0 } else { 255 });
        let paint = PixmapPaint { opacity: 0.5, blend_mode: BlendMode::Luminosity, ..PixmapPaint::default() };
        let drawn = |over: &Pixmap, (x, y): (i32, i32), ts| {
            let mut pm = filled(9, 9, [200, 60, 40, 255]);
            let limit = crate::shadow::PIXMAP_LIMIT.replace(Some(36));
            assert!(draw_pixmap(&mut pm.as_mut(), x, y, over.as_ref(), &paint, ts, Some(&mask)));
            crate::shadow::PIXMAP_LIMIT.set(limit);
            pm
        };
        for (x, y) in [(-1, -2), (6, 7), (1, 1)] {
            let (across, down) = (x as f32, y as f32);
            let ways = [
                drawn(&over, (x, y), Transform::identity()),
                drawn(&over, (0, 0), Transform::from_translate(across, down)),
                drawn(&twice, (0, 0), Transform::from_row(0.5, 0.0, 0.0, 0.5, across, down)),
            ];
            for (i, j) in (0..9).flat_map(|j| (0..9).map(move |i| (i, j))) {
                let inside = (x..x + 4).contains(&(i as i32)) && (y..y + 4).contains(&(j as i32)) && i != 1;
                let want = if inside { [153, 36, 20, 255] } else { [200, 60, 40, 255] };
                assert!(ways.iter().all(|pm| near(pixel(pm, i, j), want)), "{x} {y}: {i} {j}");
            }
        }
    }

    /// With no memory for the picture it needs, nothing is drawn and that is told.
    #[test]
    fn no_memory_to_blend_apart_is_told() {
        let over = filled(4, 4, [40, 40, 40, 255]);
        let paint = PixmapPaint { blend_mode: BlendMode::Color, ..PixmapPaint::default() };
        let limit = crate::shadow::PIXMAP_LIMIT.replace(Some(1));
        let mut pm = filled(6, 6, [200, 60, 40, 255]);
        let half = Transform::from_scale(0.5, 0.5);
        assert!(!draw_pixmap(&mut pm.as_mut(), 0, 0, over.as_ref(), &paint, half, None));
        assert!(!drawn_apart(&mut pm.as_mut(), BlendMode::Color, |_, _| panic!("drawn")));
        assert!(drawn_apart(&mut pm.as_mut(), BlendMode::Multiply, |_, _| ()));
        crate::shadow::PIXMAP_LIMIT.set(limit);
        assert_eq!(pm, filled(6, 6, [200, 60, 40, 255]));
        // And a canvas isn't shown as if it were whole.
        let limit = crate::shadow::PIXMAP_LIMIT.replace(Some(1));
        let mut canvas = crate::Canvas::new(6, 6).unwrap();
        canvas.draw_pixmap(0, 0, over.as_ref(), &paint, half, None);
        crate::shadow::PIXMAP_LIMIT.set(limit);
        assert!(canvas.allocation_failed());
    }
}
