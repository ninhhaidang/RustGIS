//! Picture graphics: PNG or JPEG images (base64 in the graphic's `image` attribute) stretched over
//! the graphic's rectangle. And picture markers ([`Picture`]), drawn at a point: a PNG, a JPEG or
//! an SVG ([`svg`]).

mod svg;

use rustgis_map::qgis::SvgColours;
use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{BuildHasher, Hash, Hasher, RandomState};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::Canvas;
use crate::vector::Pixels;
use base64::Engine;
use image::metadata::Orientation;
use rustgis_data::Dataset;
use rustgis_data::raster::{oriented_size, picture_decoder};
use rustgis_map::Picture;
use tiny_skia::{FilterQuality, Pixmap, PixmapPaint, Transform};

/// Pictures are drawn from at most this many pixels per side (bigger ones are scaled down).
const MAX_SIDE: u32 = 4096;
/// Pictures declaring more pixels per side than this aren't decoded at all.
pub(crate) const MAX_DECLARED: u32 = 20_000;
/// Most memory a picture's decoder may allocate.
pub(crate) const MAX_ALLOC: u64 = 512 << 20;
/// Decoded pictures kept between frames by each thread, and the most memory they may hold together
/// on every thread of the process (their pixels and the base64 each keeps): the interface's, the
/// layout page's and an export's caches share it ([`DECODED_HELD`]), so a thread lets its own
/// pictures go when the others hold much.
const CACHE: usize = 32;
const CACHE_BYTES: usize = 256 << 20;
/// Picture markers are drawn from at most this many pixels per side: an 80 pt marker printed at
/// 600 dpi.
pub(crate) const MARKER_SIDE: u32 = 700;
/// The most pixels a picture marker's image may declare (2048 × 2048, by area, so a long strip
/// passes): past it, it isn't decoded and is drawn as a circle. What a marker costs to check and
/// draw is its pixels (decoding and scaling one takes some 19 ns a pixel), not its bytes: a PNG of
/// a few kilobytes can declare hundreds of megapixels. So the cap is set by that cost, one at it
/// taking some 80 ms; a marker is drawn from at most `MARKER_SIDE` (700) pixels a side whatever
/// its image's size. An SVG may have as much to draw, in the units of the renderer's SVG count
/// (some 13 ns each at most, so about as long).
pub const MARKER_PIXELS: u64 = MARKER_PIXELS_SIDE as u64 * MARKER_PIXELS_SIDE as u64;
/// The most XML nodes and the deepest nesting of an SVG marker image, for messages (theirs, written
/// out, a test pins).
pub const SVG_XML_NODES: u32 = svg::XML_NODES;
/// See [`SVG_XML_NODES`].
pub const SVG_DEPTH: u32 = svg::DEPTH;
/// The side of the square [`MARKER_PIXELS`] is, for messages (theirs, written out, a test pins).
pub const MARKER_PIXELS_SIDE: u32 = 2048;
/// The most pixels of different picture markers' images a run decodes, about 5 s of decoding;
/// with [`RUN_MARKER_BYTES`], past either, a new one is drawn as a circle. A run is the process,
/// until RustGIS restarts, as the images it keeps ([`Picture`]) are. A cap per image
/// alone isn't enough: a run keeps [`rustgis_map::symbology::MAX_PICTURES`] images, and that many
/// at [`MARKER_PIXELS`] take some 80 s. Each image is decoded once for the whole run, on whichever
/// thread meets it first, and kept ([`Store`]): none is decoded again, however many threads, frames
/// or checks meet it, so these bound all the decoding markers do. As many images as a run keeps
/// fit when each is at most 177 × 177 pixels once decoded (a larger one is scaled down to
/// [`MARKER_SIDE`]).
pub const RUN_MARKER_PIXELS: u64 = 256_000_000;
/// The most memory picture markers' images hold decoded before a new one is drawn as a circle.
/// Their copies compressed for vector exports are charged to it too, leaving less for new images,
/// but never refused ([`Decoded::packed`]): at most about as much again, some 256 MiB in all.
pub const RUN_MARKER_BYTES: u64 = 128 << 20;
/// What each image is charged at least (an icon's decoding costs about the same whatever its
/// size), so the images charged are at most [`RUN_MARKER_PIXELS`] / this many.
const MARKER_CHARGE: u64 = 64 * 64;
/// An SVG is drawn with at least this many pixels on its longer side (more where it says so, up
/// to [`MARKER_SIDE`]): it scales without loss, and an icon saying 16 px would blur at a 40 pt
/// marker.
pub(crate) const SVG_SIDE: f32 = 256.0;
/// What reading an SVG is charged a byte, in [`svg::work`]'s units, before it is read (measured:
/// some 34 ns a byte), so SVGs read and refused still spend the run's budget.
const SVG_READ: u64 = 3;

/// Why a picture marker's image is drawn as a circle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkerRefusal {
    /// It isn't a PNG, JPEG or SVG image that decodes.
    NotAnImage,
    /// Its base64 is longer than a kept picture may be
    /// ([`rustgis_map::symbology::MAX_PICTURE_BYTES`]).
    TooManyBytes,
    /// It declares more than [`MARKER_PIXELS`].
    TooManyPixels,
    /// It is an SVG with more to draw than [`MARKER_PIXELS`] (in the units of the renderer's SVG
    /// count, `svg::work`), or more elements than `svg::ELEMENTS` (10,000).
    TooMuchToDraw,
    /// It is an SVG whose style sheets and `style` attributes, or whose elements' attributes, take
    /// more to read than `svg::STYLE_UNITS` and `svg::ATTRIBUTE_PAIRS` allow, whose namespaces
    /// take more to resolve, or whose entities expand to more, than
    /// `rustgis_data::xml::check_limits` allows, or whose entities hold tags, which no count sees.
    SvgTooMuchToRead,
    /// It is an SVG with more XML nodes than `svg::XML_NODES` (40,000) or nested deeper than
    /// `svg::DEPTH` (64).
    SvgTooNested,
    /// It is an SVG with a radius that may be any size: in em or ex, a font's size, or in % of a
    /// size in em or ex, or of a size in % over 100% (other than the whole SVG's in %). An `<svg>`
    /// with a view box takes the % from it, whatever its own size.
    SvgUnknownRadius,
    /// It is an SVG too small to scale up to a pixmap (its size near 0).
    SvgTooSmall,
    /// It is an SVG that isn't UTF-8 text.
    SvgNotUtf8,
    /// It is an SVG with filters, text, images, animation or links to other files, which marker
    /// images don't draw (the renderer's `svg` module says why).
    SvgUndrawn,
    /// It would take the run past [`RUN_MARKER_PIXELS`] or [`RUN_MARKER_BYTES`].
    PastRunPixels,
}

impl MarkerRefusal {
    /// Whether it lasts whatever the run: the image itself is the reason, not what the run spent
    /// before meeting it ([`MarkerRefusal::PastRunPixels`], which a restart clears). An image kept
    /// already and refused only for the run is kept as it is, drawn as a circle meanwhile.
    pub const fn lasts(self) -> bool {
        !matches!(self, MarkerRefusal::PastRunPixels)
    }
}

/// Each refusal's phrase, written once for both its forms.
macro_rules! refusal_phrases {
    ($($refusal:ident => $what:literal),* $(,)?) => {
        impl MarkerRefusal {
            /// What is wrong with the image, after "the image" or "this one":
            /// `"has more pixels than 2048 × 2048"`.
            pub const fn what(self) -> &'static str {
                match self {
                    $(MarkerRefusal::$refusal => $what),*
                }
            }

            /// [`MarkerRefusal::what`] after "whose image", for a list of what an import couldn't
            /// carry over.
            pub const fn whose(self) -> &'static str {
                match self {
                    $(MarkerRefusal::$refusal => concat!("whose image ", $what)),*
                }
            }
        }
    };
}

refusal_phrases! {
    NotAnImage => "isn't a PNG, JPEG or SVG RustGIS reads",
    TooManyBytes => "is longer than 2 MiB as base64",
    TooManyPixels => "has more pixels than 2048 × 2048",
    TooMuchToDraw => "is an SVG with more to draw than a 2048 × 2048 image",
    SvgTooMuchToRead => "is an SVG whose style sheets, element attributes, namespaces or entities take more to read than RustGIS allows",
    SvgTooNested => "is an SVG with more than 40,000 XML nodes or nested deeper than 64 levels",
    SvgUnknownRadius => "is an SVG with a radius whose size RustGIS can't know (in em or ex, or in % of a size in em or ex, or of a nested size in % over 100%)",
    SvgTooSmall => "is an SVG too small to draw",
    SvgNotUtf8 => "is an SVG that isn't UTF-8 text",
    SvgUndrawn => "is an SVG with filters, text, images, animation or links to other files, which RustGIS doesn't draw in marker images",
    PastRunPixels => "is past what RustGIS decodes of marker images until it restarts (256 megapixels, 128 MiB)",
}

/// The bytes every thread's cache of decoded pictures holds together ([`held`]), each cache adding
/// what it holds ([`Cache::count`]) and giving it back when its thread ends. Only accounting, with
/// nothing else read or written through it, so every access is `Relaxed`: a thread that reads a
/// figure a moment old lets go a picture too late or too early, no worse.
static DECODED_HELD: AtomicUsize = AtomicUsize::new(0);

/// Decoded pictures (with the base64 they came from, compared on every hit so pictures whose
/// cheap keys collide never swap), and their keys drawn longest ago first (for eviction).
struct Cache {
    /// Shared, so a frame drawn in bands keeps the picture, not a copy ([`Canvas::draw_shared`]).
    images: HashMap<u64, (String, Option<Arc<Pixmap>>)>,
    order: std::collections::VecDeque<u64>,
    /// What this cache has added to `pool`: the bytes it held when it last counted ([`Cache::count`]).
    counted: usize,
    /// What every thread's cache holds together: [`DECODED_HELD`] (a test's own, to be alone).
    pool: &'static AtomicUsize,
}

impl Default for Cache {
    fn default() -> Self {
        Self { images: HashMap::new(), order: std::collections::VecDeque::new(), counted: 0, pool: counting_pool() }
    }
}

impl Cache {
    /// The bytes the caches of the other threads hold.
    fn others(&self) -> usize {
        self.pool.load(Ordering::Relaxed).saturating_sub(self.counted)
    }

    /// Brings what the pool counts of this cache to what it holds now.
    fn count(&mut self) {
        let now = held(self);
        if now >= self.counted {
            self.pool.fetch_add(now - self.counted, Ordering::Relaxed);
        } else {
            self.pool.fetch_sub(self.counted - now, Ordering::Relaxed);
        }
        self.counted = now;
    }
}

impl Drop for Cache {
    /// A thread that ends, or forgets its pictures, gives back what its cache held.
    fn drop(&mut self) {
        self.pool.fetch_sub(self.counted, Ordering::Relaxed);
    }
}

/// What the caches of every thread count together in: [`DECODED_HELD`].
fn counting_pool() -> &'static AtomicUsize {
    #[cfg(test)]
    if let Some(own) = TEST_POOL.with(std::cell::Cell::get) {
        return own;
    }
    &DECODED_HELD
}

thread_local! {
    static DECODED: RefCell<Cache> = RefCell::new(Cache::default());
    /// The pictures [`decoded`] has decoded on this thread ([`decodes`]).
    #[cfg(test)]
    static DECODES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// A test's own pool for this thread's cache, so what other tests' threads hold isn't counted
    /// with it ([`isolate`]).
    #[cfg(test)]
    static TEST_POOL: std::cell::Cell<Option<&'static AtomicUsize>> = const { std::cell::Cell::new(None) };
    /// The picture markers this thread has met, each with its image in the [`Store`] or why it is
    /// drawn as a circle, so a frame finds it with no lock. Never emptied: only pictures a run keeps
    /// ([`rustgis_map::symbology::MAX_PICTURES`]) are met, and each entry shares the store's image.
    static MARKERS_MET: RefCell<HashMap<Picture, Marker>> = RefCell::new(HashMap::new());
}

/// A picture marker's image, decoded once for the run and shared by every thread.
struct Decoded {
    /// At most [`MARKER_SIDE`] pixels a side. Shared, so a frame drawn in bands keeps it, not a
    /// copy ([`Canvas::draw_shared`]).
    image: Arc<Pixmap>,
    /// Its height for its width, from before it was scaled down (a one-pixel side can't keep a very
    /// narrow image's).
    aspect: f32,
    /// The image compressed for recording canvases (vector exports), the first time one records
    /// it: every point then shares it, and a writer keeps it once. Charged to the run's bytes
    /// ([`pack`]), leaving less for new images, but never refused: without it each place would
    /// compress a copy of its own. At most about as much again as the decoded copies.
    packed: OnceLock<Option<Arc<Pixels>>>,
    /// Its colour as a whole ([`marker_mean`]), worked out the first time it is asked for.
    mean: OnceLock<rustgis_map::Rgba>,
}

/// A picture marker's decoded image, or why it is drawn as a circle.
type Marker = Result<Arc<Decoded>, MarkerRefusal>;

/// What the run has decoded of picture markers' images: the pixels they declared (for an SVG, the
/// units its reading, its style sheets' matching and its drawing came to) and the bytes
/// they hold, decoded or compressed ([`RUN_MARKER_PIXELS`], [`RUN_MARKER_BYTES`]: compressed
/// copies can take the bytes past it).
#[derive(Default)]
struct Budget {
    pixels: u64,
    bytes: u64,
}

impl Budget {
    /// Charges an image declaring `pixels` (at least [`MARKER_CHARGE`]) and holding `bytes`
    /// decoded, within `limits`; refused, charging nothing, past either.
    fn take(&mut self, pixels: u64, bytes: u64, (max_pixels, max_bytes): (u64, u64)) -> Result<(), MarkerRefusal> {
        let pixels = pixels.max(MARKER_CHARGE);
        if self.pixels.saturating_add(pixels) > max_pixels || self.bytes.saturating_add(bytes) > max_bytes {
            return Err(MarkerRefusal::PastRunPixels);
        }
        self.pixels += pixels;
        self.bytes += bytes;
        Ok(())
    }

    /// Charges `bytes` more held for an image already charged (its compressed copy), whatever is
    /// left: they then leave less for new images.
    fn hold(&mut self, bytes: u64) {
        self.bytes = self.bytes.saturating_add(bytes);
    }

    /// Settles an image charged `held` bytes to the `holds` it does hold (none for one that
    /// doesn't decode).
    fn settle(&mut self, held: u64, holds: u64) {
        self.bytes = self.bytes.saturating_sub(held).saturating_add(holds);
    }
}

/// The picture markers' images decoded this run, by their whole base64 ([`content_id`]): each one
/// charged to the [`Budget`], decoded or not, so it is never decoded again. One kept
/// ([`Picture`]) and one only checked (before a command keeps it) are the same image here.
#[derive(Default)]
struct Store {
    images: HashMap<u128, Marker>,
    /// What each kept picture met so far came to, by where it is kept: found with no hashing of
    /// its image. A frame drawn in bands runs on threads made for that frame
    /// ([`crate::bands`]), whose [`MARKERS_MET`] start empty, so each thread's first look at a
    /// picture comes here, every frame. At most the pictures a run keeps. A refusal is kept too: a
    /// picture past the run's budget stays a circle for the run, even if a later image that
    /// doesn't decode gives back bytes, so a map doesn't change with what else was met.
    pictures: HashMap<Picture, Marker>,
    budget: Budget,
}

/// The [`Store`]. Its lock is held while an image is decoded, so two threads meeting the same new
/// image decode it once; another waits at most one image's decoding: 80 ms for a PNG or JPEG at
/// [`MARKER_PIXELS`]; for an SVG, its reading (some 50 ms at the length a kept picture may be, and
/// some 45 ms more matching its style sheets at most, [`svg::CSS_STEPS`]) and its drawing (as long
/// as a PNG's at most).
fn store() -> std::sync::MutexGuard<'static, Store> {
    static STORE: OnceLock<Mutex<Store>> = OnceLock::new();
    STORE.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner())
}

/// Base64 `b64`'s identity in the [`Store`]: two hashes of all of it with different keys, 128 bits
/// together. Not the cheap [`key`] of the graphics' cache, which a crafted image could share with
/// one decoded already to pass free; and not a single 64-bit hash, in reach of a birthday search
/// where the keys are known (the web build may not randomize them; two keys still take 2^64).
fn content_id(b64: &str) -> u128 {
    static HASHERS: OnceLock<(RandomState, RandomState)> = OnceLock::new();
    let (a, b) = HASHERS.get_or_init(|| (RandomState::new(), RandomState::new()));
    (u128::from(a.hash_one(b64)) << 64) | u128::from(b.hash_one(b64))
}

/// Picture marker image `b64` from the [`Store`], decoded there the first time; or why it is drawn
/// as a circle: not a PNG, JPEG or SVG, past [`MARKER_PIXELS`] or what the run has left of
/// [`RUN_MARKER_PIXELS`] or [`RUN_MARKER_BYTES`], or one that doesn't decode. Every path to a
/// marker's image (checking one, drawing it, a preview's) comes here, so the caps hold for all of
/// them; graphics' pictures ([`decode`]) keep their own. What is refused before decoding (from its
/// first bytes or its header) isn't kept: finding that again costs as little.
///
/// Commands and a project's read check images on the UI thread. One image takes at most ~80 ms
/// ([`MARKER_PIXELS`] at ~19 ns a pixel), and an SVG its reading and matching besides ([`store`]);
/// everything a run decodes, ~5 s ([`RUN_MARKER_PIXELS`]), once: one call or file can spend it
/// all, and after that a new image is refused from its header.
/// Kept on the UI thread for that bound: the check answers whether the command is taken.
fn marker(b64: &str) -> Marker {
    marker_in(&mut store(), b64)
}

/// [`marker`] in `store`, locked.
fn marker_in(store: &mut Store, b64: &str) -> Marker {
    use MarkerRefusal::*;
    let b64 = b64.trim();
    let Some(format) = format(b64) else { return Err(NotAnImage) };
    // What a kept picture may be, whoever checks it: reading an SVG is then bounded too (~50 ms);
    // matching its style sheets is bounded apart (`svg::CSS_STEPS`).
    if b64.len() > rustgis_map::symbology::MAX_PICTURE_BYTES {
        return Err(TooManyBytes);
    }
    let id = content_id(b64);
    if let Some(found) = store.images.get(&id) {
        return found.clone();
    }
    let bytes = base64::engine::general_purpose::STANDARD.decode(b64).map_err(|_| NotAnImage)?;
    if format == Format::Svg {
        return svg_in(store, id, &bytes);
    }
    let (w, h) = declared(&bytes).ok_or(NotAnImage)?;
    let pixels = u64::from(w) * u64::from(h);
    if pixels > MARKER_PIXELS {
        return Err(TooManyPixels);
    }
    // What it holds once decoded, scaled down to fit `MARKER_SIDE` as `decode_bytes` does (settled
    // below to what it does hold, should the data not be what the header says).
    let (fw, fh) = fitted(w, h, MARKER_SIDE);
    let held = u64::from(fw) * u64::from(fh) * 4;
    store.budget.take(pixels, held, (RUN_MARKER_PIXELS, RUN_MARKER_BYTES))?;
    let found = decode_bytes(&bytes, MARKER_SIDE)
        .map(|(image, aspect)| Arc::new(Decoded { image: Arc::new(image), aspect, packed: OnceLock::new(), mean: OnceLock::new() }))
        .ok_or(NotAnImage);
    // Settled to what it holds: nothing for one that doesn't decode. Its pixels stay charged: one
    // can fail at its last row, having taken the time they stand for, and charging less would let
    // such images take that time again and again. One that fails sooner charges as much, as a
    // valid image declaring as many pixels would; the cap bounds the time either way.
    store.budget.settle(held, found.as_ref().map_or(0, |d| d.image.data().len() as u64));
    store.images.insert(id, found.clone());
    found
}

/// The pixmap size an SVG `tree` is drawn at (at least [`SVG_SIDE`] pixels on its longer side, at
/// most [`MARKER_SIDE`]) and the transform that scales it there; [`MarkerRefusal::SvgTooSmall`]
/// for one too small to scale up to a pixmap (its size near 0).
fn svg_raster(tree: &resvg::usvg::Tree) -> Result<((u32, u32), Transform), MarkerRefusal> {
    let size = tree.size();
    let (w, h) = (size.width(), size.height());
    let long = w.max(h);
    let k = long.clamp(SVG_SIDE, MARKER_SIDE as f32) / long;
    let side = |v: f32| ((v * k).round() as u32).clamp(1, MARKER_SIDE);
    let (pw, ph) = (side(w), side(h));
    let (sx, sy) = (pw as f32 / w, ph as f32 / h);
    if !(k.is_finite() && sx.is_finite() && sy.is_finite()) {
        return Err(MarkerRefusal::SvgTooSmall);
    }
    Ok(((pw, ph), Transform::from_scale(sx, sy)))
}

/// A north arrow's SVG `text`, its `param(…)` values set, read and drawn within the marker caps
/// (`svg::read`'s, [`svg::work`]'s [`MARKER_PIXELS`]) but charged to no run: each colour of one is
/// another image, and a colour picker dragged over it would spend what every picture marker in
/// the app shares ([`RUN_MARKER_BYTES`]). What a call costs is bounded by those caps, and
/// [`north_svg`] keeps a few of the results on the thread.
fn north_drawn(text: &str, colours: &SvgColours) -> Result<Pixmap, MarkerRefusal> {
    let text = text.trim_start_matches('\u{feff}').trim_start();
    let set = svg::with_params(text, colours)?;
    let text = set.as_deref().unwrap_or(text);
    let tree = svg::read(text, svg::CSS_STEPS, &mut 0)?;
    let ((pw, ph), at) = svg_raster(&tree)?;
    svg::work(&tree, (pw, ph), at, MARKER_PIXELS)?;
    svg::draw(&tree, (pw, ph), at).ok_or(MarkerRefusal::NotAnImage)
}

/// [`marker_in`] for SVG `bytes` (`id` in the store). Its reading is charged first, by its length.
/// Matching its style sheets is charged once read, by the steps it took ([`svg::CSS_STEPS`]), a
/// pixel each (a step takes some 11 ns, a pixel some 19 ns) and at least [`MARKER_CHARGE`] as every
/// charge, refused or not, as a few hundred bytes of selectors can take them all. Then what drawing
/// it costs ([`svg::work`]) and the bytes it holds are charged, before it is drawn. Kept whatever
/// comes of it, refused or not (reading it again would cost as much), but for the run's refusal,
/// which a later image giving back bytes may lift, as for a PNG. A refusal for the run that its
/// matching meets is kept too: that charges pixels alone, which nothing gives back.
fn svg_in(store: &mut Store, id: u128, bytes: &[u8]) -> Marker {
    use MarkerRefusal::*;
    let limits = (RUN_MARKER_PIXELS, RUN_MARKER_BYTES);
    store.budget.take((bytes.len() as u64).saturating_mul(SVG_READ), 0, limits)?;
    // Read from its first `<`, as `format` told it: XML takes nothing before its declaration.
    let text = std::str::from_utf8(bytes).map(|t| t.trim_start_matches('\u{feff}').trim_start());
    // Matching takes at most what the run has left, so the run's bound holds for it too.
    let room = RUN_MARKER_PIXELS.saturating_sub(store.budget.pixels);
    let mut matched = 0;
    let tree = text.map_err(|_| SvgNotUtf8).and_then(|text| svg::read(text, room, &mut matched).map_err(MarkerRefusal::from));
    let matching_charge = if matched > 0 { store.budget.take(matched, 0, limits) } else { Ok(()) };
    // Refused for the run by its matching, past the run's pixels, which are never given back, it
    // stays refused until RustGIS restarts, and is kept: reading it again would only match it again.
    let keep_refusal = matching_charge.is_err() || matches!(tree, Err(PastRunPixels));
    // An SVG refused for itself keeps its cause, even when its matching's charge finds the run
    // at its end: only one that would be drawn is then refused for the run (the charge is met
    // after its own checks). Matching that reaches what the run has left inside `svg::read`
    // refuses it for the run first, before its later checks (nested markers) run: finding its
    // own cause would take that matching.
    let found = tree.and_then(|tree| {
        let ((pw, ph), at) = svg_raster(&tree)?;
        let work = svg::work(&tree, (pw, ph), at, MARKER_PIXELS)?;
        // Charged once its own checks pass: one too small or with too much to draw says so.
        matching_charge?;
        let held = u64::from(pw) * u64::from(ph) * 4;
        store.budget.take(work, held, limits)?;
        let Some(image) = svg::draw(&tree, (pw, ph), at) else {
            store.budget.settle(held, 0);
            return Err(NotAnImage);
        };
        // Its proportions as drawn, as a PNG's: one thinner than a pixel is drawn a pixel thick.
        Ok(Arc::new(Decoded { image: Arc::new(image), aspect: ph as f32 / pw as f32, packed: OnceLock::new(), mean: OnceLock::new() }))
    });
    if keep_refusal || !matches!(found, Err(PastRunPixels)) {
        store.images.insert(id, found.clone());
    }
    found
}

impl From<svg::Refusal> for MarkerRefusal {
    fn from(why: svg::Refusal) -> MarkerRefusal {
        match why {
            svg::Refusal::NotSvg => MarkerRefusal::NotAnImage,
            svg::Refusal::TooMuch => MarkerRefusal::TooMuchToDraw,
            svg::Refusal::PastRun => MarkerRefusal::PastRunPixels,
            svg::Refusal::TooMuchToRead => MarkerRefusal::SvgTooMuchToRead,
            svg::Refusal::TooNested => MarkerRefusal::SvgTooNested,
            svg::Refusal::UnknownRadius => MarkerRefusal::SvgUnknownRadius,
            svg::Refusal::Undrawn => MarkerRefusal::SvgUndrawn,
        }
    }
}

/// Picture marker `p` as this thread met it ([`MARKERS_MET`]), from the [`Store`] the first time.
fn marker_met(p: Picture) -> Marker {
    if p.is_default() {
        return Err(MarkerRefusal::NotAnImage);
    }
    if let Some(found) = MARKERS_MET.with(|met| met.borrow().get(&p).cloned()) {
        return found;
    }
    let found = {
        let mut store = store();
        match store.pictures.get(&p) {
            Some(found) => found.clone(),
            None => {
                let found = marker_in(&mut store, p.base64());
                store.pictures.insert(p, found.clone());
                found
            }
        }
    };
    MARKERS_MET.with(|met| met.borrow_mut().insert(p, found.clone()));
    found
}

/// A cheap key for a picture: its length and its first and last bytes (hashing megabytes of
/// base64 every frame would be slow).
fn key(b64: &str) -> u64 {
    let bytes = b64.as_bytes();
    let mut h = std::collections::hash_map::DefaultHasher::new();
    bytes.len().hash(&mut h);
    bytes.get(..bytes.len().min(512)).hash(&mut h);
    bytes.get(bytes.len().saturating_sub(512)..).hash(&mut h);
    h.finish()
}

/// The upright pixel size of base64 PNG or JPEG bytes (a JPEG turned as its EXIF says), read from
/// the headers without decoding the image; `None` if they don't say, or say 0.
pub fn size(b64: &str) -> Option<(u32, u32)> {
    declared(&base64::engine::general_purpose::STANDARD.decode(b64.trim()).ok()?)
}

/// Decodes base64 PNG or JPEG bytes into a premultiplied pixmap, scaled down to at most
/// [`MAX_SIDE`] pixels per side. Pictures come from project files, so their declared size is
/// checked before decoding and the decoder's memory is capped.
pub fn decode(b64: &str) -> Option<Pixmap> {
    let bytes = base64::engine::general_purpose::STANDARD.decode(b64.trim()).ok()?;
    let (w, h) = declared(&bytes)?;
    if w > MAX_DECLARED || h > MAX_DECLARED {
        return None;
    }
    decode_bytes(&bytes, MAX_SIDE).map(|(pm, _)| pm)
}

/// A reader of image `bytes`, their format guessed from them.
fn reader(bytes: &[u8]) -> Option<image::ImageReader<std::io::Cursor<&[u8]>>> {
    image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()
}

/// The upright pixel size image `bytes` declare, from their headers; `None` if they don't say or
/// say 0.
fn declared(bytes: &[u8]) -> Option<(u32, u32)> {
    use image::ImageDecoder as _;
    // Limited though no pixels are read: a PNG's colour profile is unpacked with its header.
    let (w, h) = match picture_decoder(reader(bytes)?, image::Limits::default()) {
        Ok(p) => {
            let (w, h) = p.decoder.dimensions();
            oriented_size(p.jpeg_orientation.unwrap_or(Orientation::NoTransforms), w, h)
        }
        // A picture past the limit gives its size as stored.
        Err(_) => reader(bytes)?.into_dimensions().ok()?,
    };
    (w > 0 && h > 0).then_some((w, h))
}

/// The size `w` × `h` pixels scale down to so neither side passes `side`, keeping their
/// proportions (each side at least one pixel); the same where they fit.
fn fitted(w: u32, h: u32, side: u32) -> (u32, u32) {
    if w <= side && h <= side {
        return (w, h);
    }
    let (long, short) = (u64::from(w.max(h)), u64::from(w.min(h)));
    let short = ((short * u64::from(side) + long / 2) / long).clamp(1, u64::from(side.max(1))) as u32;
    if w >= h { (side, short) } else { (short, side) }
}

/// Decodes image `bytes`, whose declared size the caller has checked, scaled down to at most
/// `side` pixels per side ([`fitted`], which a marker's charge is reckoned with) and turned upright
/// as a JPEG's EXIF says, with their upright height for their width from before the scaling.
fn decode_bytes(bytes: &[u8], side: u32) -> Option<(Pixmap, f32)> {
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(MAX_ALLOC);
    let p = picture_decoder(reader(bytes)?, limits).ok()?;
    // No EXIF, or EXIF that can't be read: drawn as stored.
    let orientation = p.jpeg_orientation.unwrap_or(Orientation::NoTransforms);
    let img = image::DynamicImage::from_decoder(p.decoder).ok()?;
    let (uw, uh) = oriented_size(orientation, img.width(), img.height());
    let aspect = uh as f32 / uw.max(1) as f32;
    let (w, h) = fitted(img.width(), img.height(), side);
    let mut img = if (w, h) != (img.width(), img.height()) { img.thumbnail_exact(w, h) } else { img };
    // Once small, so a large photo isn't turned at full size.
    img.apply_orientation(orientation);
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut pm = Pixmap::new(w, h)?;
    for (dst, src) in pm.pixels_mut().iter_mut().zip(rgba.pixels()) {
        let [r, g, b, a] = src.0;
        let c = tiny_skia::ColorU8::from_rgba(r, g, b, a);
        *dst = c.premultiply();
    }
    Some((pm, aspect))
}

/// Draws row `row`'s picture into the pixel rectangle (x0, y0)–(x1, y1).
pub fn draw(pm: &mut Canvas, ds: &Dataset, row: usize, (x0, y0, x1, y1): (f32, f32, f32, f32), opacity: f32) {
    let Some(rustgis_data::ValueRef::Text(b64)) = ds.field_index("image").map(|fi| ds.value(row, fi)) else { return };
    let (w, h) = ((x1 - x0).abs(), (y1 - y0).abs());
    if !(w.is_finite() && h.is_finite()) || w < 1.0 || h < 1.0 || w > 1e5 || h > 1e5 {
        return;
    }
    let Some(img) = decoded(b64) else { return };
    let t = Transform::from_row(w / img.width() as f32, 0.0, 0.0, h / img.height() as f32, x0.min(x1), y0.min(y1));
    let paint = PixmapPaint { opacity, quality: FilterQuality::Bilinear, ..PixmapPaint::default() };
    pm.draw_shared(&img, None, &paint, t);
}

/// Base64 PNG or JPEG bytes decoded ([`decode`]), from this thread's cache of decoded pictures:
/// decoded on the first look, and again only after the cache let it go. The cache keeps each
/// picture's base64 with its pixels, or with none for one that doesn't decode (so that one isn't
/// tried again either), at most [`CACHE`] of them, the one drawn longest ago let go first. It
/// holds at most [`CACHE_BYTES`] ([`held`]: the base64 kept counts with the pixels) less what the
/// other threads' caches hold ([`DECODED_HELD`]), or the newest picture alone where that one holds
/// more, so a picture past the budget isn't decoded on every draw. The budget is the process's,
/// not each thread's, but a thread lets go only its own pictures: where the others hold it all, it
/// keeps the one it draws. Graphics pictures and layout pictures share it.
pub(crate) fn decoded(b64: &str) -> Option<Arc<Pixmap>> {
    decoded_within(b64, CACHE_BYTES)
}

/// [`decoded`], the caches of all threads holding at most `budget` bytes, or this thread's the
/// newest picture alone.
fn decoded_within(b64: &str, budget: usize) -> Option<Arc<Pixmap>> {
    let key = key(b64);
    DECODED.with(|cache| {
        let mut cache = cache.borrow_mut();
        let hit = cache.images.get(&key).is_some_and(|(src, _)| src.as_str() == b64);
        if !hit {
            // The pictures drawn longest ago let go (not all of them) to make room within the
            // count, and a picture held alone past what the other threads leave of the budget
            // before this one is decoded.
            let room = budget.saturating_sub(cache.others());
            while cache.images.len() >= CACHE || (!cache.images.is_empty() && held(&cache) > room) {
                let Some(old) = cache.order.pop_front() else { break };
                cache.images.remove(&old);
            }
            // Counted before the decoding, which takes a while, so the others see the room.
            cache.count();
            #[cfg(test)]
            DECODES.with(|n| n.set(n.get() + 1));
            cache.images.insert(key, (b64.to_string(), decode(b64).map(Arc::new)));
        }
        // The picture drawn now is the last to be let go, also where it replaced another picture
        // under its key.
        if cache.order.back() != Some(&key) {
            if let Some(i) = cache.order.iter().position(|k| *k == key) {
                cache.order.remove(i);
            }
            cache.order.push_back(key);
        }
        // A hit fits too where the threads together hold past the budget: two threads missing at
        // once can each fit in room the other had already taken, and that excess would otherwise
        // stay until this thread's next miss.
        if !hit || cache.pool.load(Ordering::Relaxed) > budget {
            fit(&mut cache, key, budget);
        }
        cache.images.get(&key).and_then(|(_, img)| img.clone())
    })
}

/// Lets the pictures drawn longest ago, but `newest`, go while `cache` and the other threads' caches
/// hold more than `budget` bytes, and counts what `cache` holds then.
fn fit(cache: &mut Cache, newest: u64, budget: usize) {
    let room = budget.saturating_sub(cache.others());
    while held(cache) > room {
        let Some(i) = cache.order.iter().position(|k| *k != newest) else { break };
        if let Some(old) = cache.order.remove(i) {
            cache.images.remove(&old);
        }
    }
    cache.count();
}

/// The bytes `cache` holds: each picture's pixels and the base64 it keeps.
fn held(cache: &Cache) -> usize {
    cache.images.values().map(|(b64, img)| b64.len() + img.as_ref().map_or(0, |p| p.data().len())).sum()
}

/// How many pictures [`decoded`] has decoded on this thread.
#[cfg(test)]
pub(crate) fn decodes() -> usize {
    DECODES.with(std::cell::Cell::get)
}

/// Lets go every decoded picture this thread keeps ([`decoded`]), giving its bytes back to the
/// budget the threads share: a picture drawn again is decoded again, once.
pub(crate) fn forget_decoded() {
    // The old cache is dropped, which gives back what it counted.
    DECODED.with(|cache| *cache.borrow_mut() = Cache::default());
    NORTH_SVG.with(|kept| kept.borrow_mut().clear());
}

/// How many north arrows' drawn SVGs this thread keeps ([`north_svg`]).
#[cfg(test)]
pub(crate) fn north_svg_kept() -> usize {
    NORTH_SVG.with(|kept| kept.borrow().len())
}

/// The bytes of drawn pixels this thread keeps for north arrows ([`north_svg`]).
#[cfg(test)]
pub(crate) fn north_svg_kept_bytes() -> usize {
    NORTH_SVG.with(|kept| kept.borrow().iter().filter_map(|(_, _, d)| d.as_ref().ok()).map(|pm| pm.data().len()).sum())
}

/// The bytes this thread's cache of decoded pictures holds ([`held`]).
#[cfg(test)]
fn held_here() -> usize {
    DECODED.with(|cache| held(&cache.borrow()))
}

/// Runs `f` on picture marker `p`'s decoded image, its height for its width and, with `pack`, the
/// image compressed (see [`Decoded::packed`]); or why it is drawn as a circle.
fn with_marker<R>(p: Picture, pack: bool, f: impl FnOnce(&Arc<Pixmap>, f32, Option<&Arc<Pixels>>) -> R) -> Result<R, MarkerRefusal> {
    let found = marker_met(p)?;
    let charge = |bytes| store().budget.hold(bytes);
    let packed = if pack { found.packed.get_or_init(|| self::pack(&found.image, charge)).as_ref() } else { None };
    Ok(f(&found.image, found.aspect, packed))
}

/// Marker image `image` compressed ([`Decoded::packed`]) and its bytes charged with `charge`
/// (after compressing, so the [`Store`] isn't held meanwhile); `None` where it can't be.
fn pack(image: &Pixmap, charge: impl FnOnce(u64)) -> Option<Arc<Pixels>> {
    let packed = Pixels::new(image.as_ref())?;
    charge(packed.cost() as u64);
    Some(Arc::new(packed))
}

/// Picture marker `p`'s image at most `side` pixels per side (a preview's), and its height for its
/// width; `None` where it's drawn as a circle. Scaled from the run's decoded copy by averaging
/// (the image isn't decoded again), so a much smaller side doesn't alias; a new copy each call.
pub(crate) fn marker_image(p: Picture, side: u32) -> Option<(Pixmap, f32)> {
    let found = marker_met(p).ok()?;
    let (w, h) = (found.image.width(), found.image.height());
    if w <= side && h <= side {
        return Some(((*found.image).clone(), found.aspect));
    }
    let scale = side.max(1) as f32 / w.max(h) as f32;
    let (sw, sh) = (((w as f32 * scale).round() as u32).max(1), ((h as f32 * scale).round() as u32).max(1));
    // Averaging premultiplied pixels keeps them premultiplied.
    let view = image::ImageBuffer::<image::Rgba<u8>, &[u8]>::from_raw(w, h, found.image.data())?;
    let small = image::imageops::thumbnail(&view, sw, sh);
    let pm = Pixmap::from_vec(small.into_raw(), tiny_skia::IntSize::from_wh(sw, sh)?)?;
    Some((pm, found.aspect))
}

/// The colour picture marker `p`'s image makes as a whole, the mean of its pixels by how opaque
/// each is, as opaque as they are on average; and its height for its width. `None` where it's
/// drawn as a circle. Its pixels (at most [`MARKER_SIDE`] a side) are read once for the run.
pub(crate) fn marker_mean(p: Picture) -> Option<(rustgis_map::Rgba, f32)> {
    let found = marker_met(p).ok()?;
    Some((*found.mean.get_or_init(|| mean(&found.image)), found.aspect))
}

/// The mean of `image`'s pixels, each weighing as much as it is opaque.
fn mean(image: &Pixmap) -> rustgis_map::Rgba {
    use rustgis_map::Rgba;
    // Premultiplied, so a sum over the alphas' sum is the colour.
    let mut sum = [0u64; 4];
    for p in image.pixels() {
        for (s, v) in sum.iter_mut().zip([p.red(), p.green(), p.blue(), p.alpha()]) {
            *s += u64::from(v);
        }
    }
    let [r, g, b, a] = sum.map(|v| v as f64);
    if a <= 0.0 {
        return Rgba::new(0, 0, 0, 0);
    }
    let byte = |v: f64| v.round().clamp(0.0, 255.0) as u8;
    let of = |v: f64| byte(v / a * 255.0);
    Rgba::new(of(r), of(g), of(b), byte(a / image.pixels().len() as f64))
}

/// Picture marker `p`'s height for its width; or why it is drawn as a circle.
pub(crate) fn marker_drawn(p: Picture) -> Result<f32, MarkerRefusal> {
    marker_met(p).map(|found| found.aspect)
}

/// Why kept picture marker `p` can't be given again: a refusal that lasts whatever the run
/// ([`MarkerRefusal::lasts`]). One drawn as a circle only for what the run has spent is kept as it
/// is, to draw after a restart. Commands and the symbol editors alike go by this.
pub(crate) fn marker_kept_refusal(p: Picture) -> Option<MarkerRefusal> {
    lasting(&marker_met(p))
}

/// [`marker_kept_refusal`] of what a picture met came to.
fn lasting(found: &Marker) -> Option<MarkerRefusal> {
    found.as_ref().err().copied().filter(|why| why.lasts())
}

/// [`marker_drawn`], `None` where it is drawn as a circle.
pub(crate) fn marker_aspect(p: Picture) -> Option<f32> {
    marker_drawn(p).ok()
}

/// Draws picture marker `p` `width` pixels wide (as tall as its proportions make it), centred at
/// `t`'s origin and turned with it. False if its image doesn't decode.
pub(crate) fn draw_marker(pm: &mut Canvas, p: Picture, width: f32, t: Transform, opacity: f32) -> bool {
    // Compressed once for every point of a vector export.
    let pack = pm.is_recording();
    with_marker(p, pack, |img, aspect, packed| {
        let height = width * aspect;
        let at = t.pre_translate(-width / 2.0, -height / 2.0).pre_scale(width / img.width() as f32, height / img.height() as f32);
        let paint = PixmapPaint { opacity, quality: FilterQuality::Bilinear, ..PixmapPaint::default() };
        pm.draw_shared(img, packed, &paint, at);
    })
    .is_ok()
}

/// Base64 `b64` as a picture marker's image (one already kept, or one before it's set): its
/// height for its width, or why it would be drawn as a circle. Decoded into the run's store, where
/// drawing it finds it.
pub fn check(b64: &str) -> Result<f32, MarkerRefusal> {
    match Picture::kept(b64) {
        Some(kept) => marker_drawn(kept),
        None => marker(b64).map(|found| found.aspect),
    }
}

/// The most north arrows' drawn SVGs a thread keeps ([`NORTH_SVG`]): a layout has a few at most,
/// and a frame that draws more than are kept reads each of them again, so it is the bytes below
/// that bound what is held, as 24 arrows at the smallest size they are drawn come to under them.
pub(crate) const NORTH_SVG_KEPT: usize = 24;
/// The bytes of drawn pixels a thread keeps for them: a few at the largest size they are drawn.
const NORTH_SVG_KEPT_BYTES: usize = 8 << 20;
/// The most text an arrow's SVG may have: a north arrow is a small drawing, and what a colour
/// picker dragged over it costs a frame is its reading, which this bounds below a marker's.
pub const NORTH_SVG_BYTES: usize = 256 << 10;
/// An arrow's SVG by where its text is, and its two colours.
type NorthKey = (usize, [u8; 8]);
/// Least recently used first; each holds its text, so the address in its key is never another text's.
type NorthKept = Vec<(NorthKey, Arc<str>, Result<Arc<Pixmap>, MarkerRefusal>)>;

thread_local! {
    /// The answers [`north_svg`] gave on this thread, so a frame drawn again reads no XML; let go
    /// with the decoded pictures ([`forget_decoded`]), as they are on the thread that calls it.
    /// Each holds its text, so the address in its key is never another text's.
    static NORTH_SVG: RefCell<NorthKept> = const { RefCell::new(Vec::new()) };
}

/// Which of an arrow's colours its SVG takes ([`north_svg_takes_colours`]): a colour reaches an SVG
/// only through its `param(fill)` and `param(outline)`, and the colour's opacity only through
/// `param(fill-opacity)` and `param(outline-opacity)`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NorthSvgParams {
    pub fill: bool,
    pub fill_opacity: bool,
    pub outline: bool,
    pub outline_opacity: bool,
}

impl NorthSvgParams {
    /// Every one, as an SVG that can't be read is taken to have them (it draws no differently).
    pub const ALL: Self = Self { fill: true, fill_opacity: true, outline: true, outline_opacity: true };
}

/// What an arrow's SVG `text` takes of its colours ([`north_svg`]), read as it reads them.
pub fn north_svg_takes_colours(text: &str) -> NorthSvgParams {
    // Read as the drawing reads it: past a byte order mark and the spaces before the text.
    svg::takes_colours(text.trim_start_matches('\u{feff}').trim_start())
}

/// A north arrow's SVG `text` drawn as a marker's image is (#4308): its `param(fill)` and
/// `param(outline)` set from `fill` and `outline`, read within the same caps ([`north_drawn`]) and
/// kept for the next frame by where `text` is, so a frame hashes nothing: the element and its
/// copies share the one text. It refuses with the reason the text can't be drawn, `NotAnImage` for text
/// that isn't an SVG.
pub fn north_svg(text: &Arc<str>, fill: rustgis_map::Rgba, outline: rustgis_map::Rgba) -> Result<Arc<Pixmap>, MarkerRefusal> {
    // Refused before it is parsed, so a refusal costs a frame nothing.
    if text.len() > NORTH_SVG_BYTES {
        return Err(MarkerRefusal::TooManyBytes);
    }
    let key: NorthKey = (
        Arc::as_ptr(text).cast::<u8>() as usize,
        [fill.r(), fill.g(), fill.b(), fill.a(), outline.r(), outline.g(), outline.b(), outline.a()],
    );
    // A hit moves to the back, so what goes first is the one drawn longest ago.
    let hit = NORTH_SVG.with(|kept| {
        let mut kept = kept.borrow_mut();
        let at = kept.iter().position(|(k, ..)| *k == key)?;
        let entry = kept.remove(at);
        let found = entry.2.clone();
        kept.push(entry);
        Some(found)
    });
    if let Some(found) = hit {
        return found;
    }
    // `param(outline-width)` is the marker default (0.8 pt of a 24 pt box): no setting of the arrow gives it yet.
    let colours = SvgColours { fill, outline, outline_width: 0.8, size: 24.0 };
    let found = north_drawn(text, &colours).map(Arc::new);
    NORTH_SVG.with(|kept| {
        let mut kept = kept.borrow_mut();
        let bytes = |kept: &NorthKept| kept.iter().filter_map(|(.., drawn)| drawn.as_ref().ok()).map(|pm| pm.data().len()).sum::<usize>();
        let added = found.as_ref().map_or(0, |pm| pm.data().len());
        // The least recently drawn goes, one at a time: a ninth colour must not make every other arrow be read again.
        while !kept.is_empty() && (kept.len() >= NORTH_SVG_KEPT || bytes(&kept) + added > NORTH_SVG_KEPT_BYTES) {
            drop(kept.remove(0));
        }
        kept.push((key, text.clone(), found.clone()));
    });
    found
}

/// Base64 `b64`, an SVG marker's image, with its `param(…)` values set from `colours`
/// ([`svg::with_params`]), or `None` for one that has none, or isn't SVG text ([`check`] says why
/// it isn't drawn).
pub(crate) fn with_params(b64: &str, colours: &SvgColours) -> Result<Option<String>, MarkerRefusal> {
    if !is_svg(b64) {
        return Ok(None);
    }
    let engine = base64::engine::general_purpose::STANDARD;
    let Ok(bytes) = engine.decode(b64.trim()) else { return Ok(None) };
    let Ok(text) = std::str::from_utf8(&bytes) else { return Ok(None) };
    // From its first `<`, as `svg_in` reads it.
    let text = text.trim_start_matches('\u{feff}').trim_start();
    Ok(svg::with_params(text, colours)?.map(|set| engine.encode(set)))
}

/// What a picture marker's image is, from its first bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Format {
    /// A PNG or a JPEG, decoded.
    Raster,
    /// What may be an SVG (XML: its first character `<`), read ([`svg::read`] decides).
    Svg,
}

/// Whether base64 `b64` starts as an SVG would, as [`format`] tells it.
pub(crate) fn is_svg(b64: &str) -> bool {
    format(b64) == Some(Format::Svg)
}

/// What base64 `b64` starts as, if a picture marker may be one. Picture markers take PNG, JPEG and
/// SVG alone, on every platform: the desktop's decoder also reads GIF (the engine's `gif` feature,
/// for raster files), the web's doesn't, so a GIF marker would draw on one and not the other.
/// Graphics' pictures ([`decode`]) keep what the decoder reads.
fn format(b64: &str) -> Option<Format> {
    // 256 characters of base64 are 192 bytes: more than either signature, and than the spaces an
    // SVG may have before its `<`.
    let b64 = b64.trim().as_bytes();
    let head = b64.get(..256).unwrap_or(b64);
    let bytes = base64::engine::general_purpose::STANDARD.decode(head).ok()?;
    if matches!(image::guess_format(&bytes), Ok(image::ImageFormat::Png | image::ImageFormat::Jpeg)) {
        return Some(Format::Raster);
    }
    let text = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    match text.iter().find(|b| !b.is_ascii_whitespace()) {
        Some(&first) => (first == b'<').then_some(Format::Svg),
        // A whole head of spaces may be an SVG past them: the reader decides.
        None => (bytes.len() == 192).then_some(Format::Svg),
    }
}

#[expect(clippy::disallowed_methods, reason = "a thread the system refuses fails the test, as it should")]
#[cfg(test)]
mod tests {
    use super::*;

    const COLOURS: [(char, [u8; 3]); 4] = [('R', [220, 30, 30]), ('G', [30, 200, 30]), ('B', [30, 30, 220]), ('Y', [230, 220, 30])];

    /// A `w` × `h` picture of four quarters, as stored: red and green above blue and yellow.
    fn quarters(w: u32, h: u32) -> image::RgbImage {
        image::RgbImage::from_fn(w, h, |x, y| image::Rgb(COLOURS[usize::from(x >= w / 2) + 2 * usize::from(y >= h / 2)].1))
    }

    /// [`quarters`] as a JPEG, with `exif` when given.
    fn photo(w: u32, h: u32, exif: Option<Vec<u8>>) -> Vec<u8> {
        use image::ImageEncoder as _;
        let mut bytes = Vec::new();
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 95);
        if let Some(exif) = exif {
            encoder.set_exif_metadata(exif).unwrap();
        }
        encoder.encode_image(&quarters(w, h)).unwrap();
        bytes
    }

    /// Little-endian TIFF with one SHORT entry, Orientation (0x0112).
    fn orientation_exif(tag: u8) -> Vec<u8> {
        let mut exif = b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0".to_vec();
        exif.extend([tag, 0, 0, 0, 0, 0, 0, 0]);
        exif
    }

    /// The colours at the middles of `pm`'s quarters, row by row, each by its letter in [`COLOURS`].
    fn seen(pm: &Pixmap) -> String {
        let (w, h) = (pm.width(), pm.height());
        [(w / 4, h / 4), (w * 3 / 4, h / 4), (w / 4, h * 3 / 4), (w * 3 / 4, h * 3 / 4)]
            .map(|(x, y)| {
                let p = pm.pixel(x, y).unwrap();
                let near = |(_, c): &&(char, [u8; 3])| [p.red(), p.green(), p.blue()].iter().zip(c).all(|(&a, &b)| a.abs_diff(b) < 30);
                COLOURS.iter().find(near).map_or('?', |c| c.0)
            })
            .iter()
            .collect()
    }

    /// #5183: a phone photo is drawn upright, in all eight EXIF orientations, at its size and
    /// scaled down, as a graphic's or a layout's picture and as a marker.
    #[test]
    fn a_jpeg_is_drawn_upright_as_its_exif_says() {
        // What the quarters stored as RGBY show once turned.
        let upright = ["RGBY", "GRYB", "YBGR", "BYRG", "RBGY", "BRYG", "YGBR", "GYRB"];
        for (tag, expected) in (1..=8u8).zip(upright) {
            let bytes = photo(64, 32, Some(orientation_exif(tag)));
            let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
            let (w, h) = if tag >= 5 { (32, 64) } else { (64, 32) };
            assert_eq!(size(&b64), Some((w, h)), "EXIF {tag}");
            let pm = decode(&b64).unwrap();
            assert_eq!((pm.width(), pm.height(), seen(&pm).as_str()), (w, h, expected), "EXIF {tag}");
            let (small, aspect) = decode_bytes(&bytes, 16).unwrap();
            assert_eq!((small.width(), small.height(), seen(&small).as_str()), (w / 4, h / 4, expected), "EXIF {tag}, scaled");
            assert_eq!(aspect, h as f32 / w as f32, "EXIF {tag}");
            assert_eq!(check(&b64), Ok(h as f32 / w as f32), "EXIF {tag}, marker");
            let (marker, _) = marker_image(Picture::new(&b64), 64).unwrap();
            assert_eq!((marker.width(), marker.height(), seen(&marker).as_str()), (w, h, expected), "EXIF {tag}, marker");
        }
    }

    /// A JPEG with no EXIF, one whose EXIF can't be read and a PNG are drawn as stored.
    #[test]
    fn a_picture_with_no_readable_orientation_is_drawn_as_stored() {
        let mut png = Vec::new();
        quarters(64, 32).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let broken = photo(64, 32, Some(b"II*\0\xff\xff\xff\xff".to_vec()));
        for bytes in [photo(64, 32, None), broken, png] {
            let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
            assert_eq!(size(&b64), Some((64, 32)));
            assert_eq!(seen(&decode(&b64).unwrap()), "RGBY");
            assert_eq!(check(&b64), Ok(0.5));
        }
    }

    /// Picture markers take PNG and JPEG images read from their first bytes (SVG too, tested
    /// below): not a GIF (which the desktop's decoder reads and the web's doesn't), nor what isn't
    /// base64 or an image.
    #[test]
    fn a_marker_is_a_png_a_jpeg_or_an_svg() {
        let encoded = |format: image::ImageFormat| {
            let mut bytes = Vec::new();
            image::RgbImage::from_pixel(4, 2, image::Rgb([10, 20, 30])).write_to(&mut std::io::Cursor::new(&mut bytes), format).unwrap();
            base64::engine::general_purpose::STANDARD.encode(&bytes)
        };
        let (png, jpeg) = (encoded(image::ImageFormat::Png), encoded(image::ImageFormat::Jpeg));
        assert!(format(&png) == Some(Format::Raster) && format(&format!(" {jpeg}\n")) == Some(Format::Raster));
        assert!(check(&png).is_ok() && check(&jpeg).is_ok());
        // A 1x1 GIF; a multi-byte character where the signature is read; text; base64 of text.
        let gif = "R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7";
        for not in [gif, "iVBORw0KGgoAAAAé", "", "%%%", "bm90IGFuIGltYWdl"] {
            assert!(format(not).is_none() && check(not) == Err(MarkerRefusal::NotAnImage), "{not}");
        }
    }

    /// A marker's image comes scaled down to the side asked for, keeping its proportions from
    /// before; one the map draws as a circle gives none.
    #[test]
    fn a_marker_image_fits_the_side_asked_for() {
        let mut bytes = Vec::new();
        image::RgbImage::from_pixel(200, 50, image::Rgb([10, 20, 30]))
            .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        let wide = Picture::new(&base64::engine::general_purpose::STANDARD.encode(&bytes));
        let (img, aspect) = marker_image(wide, 64).unwrap();
        assert_eq!((img.width(), img.height(), aspect), (64, 16, 0.25));
        // Smaller than the side: as it is.
        assert_eq!(marker_image(wide, 400).map(|(i, _)| (i.width(), i.height())), Some((200, 50)));
        let gif = Picture::new("R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7");
        for none in [Picture::default(), gif, Picture::new("bm90IGFuIGltYWdl")] {
            assert!(marker_image(none, 64).is_none());
        }
    }

    fn png(w: u32, h: u32) -> String {
        let mut bytes = Vec::new();
        image::GrayImage::from_pixel(w, h, image::Luma([90]))
            .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        base64::engine::general_purpose::STANDARD.encode(&bytes)
    }

    /// A one-pixel PNG whose header says `w` × `h`: the size of a crafted image whose few bytes
    /// would decode to far more.
    fn declaring(w: u32, h: u32) -> String {
        let mut bytes = base64::engine::general_purpose::STANDARD.decode(png(1, 1)).unwrap();
        // The header chunk: its length, "IHDR", width and height, …, and its CRC over type and data.
        bytes[16..20].copy_from_slice(&w.to_be_bytes());
        bytes[20..24].copy_from_slice(&h.to_be_bytes());
        let crc = bytes[12..29].iter().fold(!0u32, |mut c, &b| {
            c ^= u32::from(b);
            for _ in 0..8 {
                c = if c & 1 == 1 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
            }
            c
        });
        bytes[29..33].copy_from_slice(&(!crc).to_be_bytes());
        base64::engine::general_purpose::STANDARD.encode(&bytes)
    }

    /// A marker's image is taken up to 2048 × 2048 pixels by area (a long strip too), and one past
    /// it is refused from its header, before it is decoded: one declaring 11,000 × 11,000 with a
    /// pixel's bytes says so, not that it doesn't decode. Graphics' pictures keep their own limit.
    #[test]
    fn a_marker_image_past_its_pixels_is_refused_before_it_is_decoded() {
        assert_eq!(check(&png(2048, 2048)), Ok(1.0));
        assert_eq!(check(&png(4096, 1024)), Ok(0.25));
        assert_eq!(check(&png(2049, 2048)), Err(MarkerRefusal::TooManyPixels));
        // Past what the header's read is limited to (512 MiB of pixels), the size is still said.
        assert_eq!(size(&declaring(30_000, 30_000)), Some((30_000, 30_000)));
        let crafted = declaring(11_000, 11_000);
        assert_eq!(size(&crafted), Some((11_000, 11_000)));
        assert_eq!(check(&crafted), Err(MarkerRefusal::TooManyPixels));
        assert!(marker_image(Picture::new(&crafted), 64).is_none());
        // A picture graphic as large is still drawn.
        assert_eq!(decode(&png(2049, 2048)).map(|p| (p.width(), p.height())), Some((2049, 2048)));
    }

    /// The run's budget: an image charged at least an icon's worth, refused (charging nothing) past
    /// its pixels or its bytes, so a smaller one still fits.
    #[test]
    fn a_run_decodes_marker_images_within_its_pixels_and_bytes() {
        let mut b = Budget::default();
        let limits = (10 * MARKER_CHARGE, 1000);
        assert_eq!(b.take(8 * MARKER_CHARGE, 100, limits), Ok(()));
        assert_eq!(b.take(3 * MARKER_CHARGE, 100, limits), Err(MarkerRefusal::PastRunPixels));
        assert_eq!(b.take(MARKER_CHARGE, 901, limits), Err(MarkerRefusal::PastRunPixels), "past its bytes");
        assert_eq!((b.pixels, b.bytes), (8 * MARKER_CHARGE, 100), "a refused one charges nothing");
        // Two icons of a pixel are charged an icon's worth each, the second filling the run.
        assert_eq!(b.take(1, 4, limits), Ok(()));
        assert_eq!(b.take(1, 4, limits), Ok(()));
        assert_eq!(b.take(1, 4, limits), Err(MarkerRefusal::PastRunPixels));
        // What a run keeps fits, at 177 × 177 each.
        let keeps = rustgis_map::symbology::MAX_PICTURES as u64;
        assert!(keeps * 177 * 177 <= RUN_MARKER_PIXELS && keeps * 177 * 177 * 4 <= RUN_MARKER_BYTES);
        // A compressed copy is charged on top, even past the bytes, leaving none for new images.
        b.hold(8);
        b.hold(2000);
        assert_eq!(b.bytes, 2116);
        assert_eq!(b.take(1, 4, limits), Err(MarkerRefusal::PastRunPixels));
    }

    /// An image is charged what it holds once scaled down, with its proportions: a wide one is
    /// charged its strip, not a square, so as many fit as hold the run's bytes.
    #[test]
    fn a_marker_image_is_charged_what_it_holds_scaled_down() {
        assert_eq!(fitted(1400, 700, 700), (700, 350));
        assert_eq!(fitted(700, 2048, 700), (239, 700));
        assert_eq!(fitted(4096, 1, 700), (700, 1));
        // 31.5 rows, rounded up here and by the decoding alike.
        assert_eq!(fitted(2000, 90, 700), (700, 32));
        assert_eq!(fitted(300, 200, 700), (300, 200));
        let mut store = Store::default();
        let wide = png(1400, 700);
        let found = marker_in(&mut store, &wide).unwrap();
        assert_eq!((found.image.width(), found.image.height()), (700, 350));
        assert_eq!(store.budget.bytes, 700 * 350 * 4);
        // It fits where only its strip is left, which a square's charge wouldn't.
        let mut store = Store::default();
        store.budget.bytes = RUN_MARKER_BYTES - 700 * 350 * 4;
        assert!(marker_in(&mut store, &wide).is_ok());
        assert_eq!(store.budget.bytes, RUN_MARKER_BYTES);
        // So does one whose height rounds at half a pixel: decoded the size it was charged.
        let mut store = Store::default();
        store.budget.bytes = RUN_MARKER_BYTES - 700 * 32 * 4;
        let found = marker_in(&mut store, &png(2000, 90)).unwrap();
        assert_eq!((found.image.width(), found.image.height()), (700, 32));
        assert_eq!(store.budget.bytes, RUN_MARKER_BYTES);
    }

    /// A marker image's compressed copy is charged to the run's bytes, and kept past them (each
    /// place would otherwise compress its own).
    #[test]
    fn a_marker_image_compressed_is_charged_to_the_run() {
        let mut image = Pixmap::new(64, 64).unwrap();
        image.fill(tiny_skia::Color::from_rgba8(200, 30, 30, 255));
        let mut budget = Budget::default();
        let packed = pack(&image, |b| budget.hold(b)).expect("compressed");
        assert_eq!(budget.bytes, packed.cost() as u64);
        budget.bytes = RUN_MARKER_BYTES;
        assert!(pack(&image, |b| budget.hold(b)).is_some());
        assert_eq!(budget.bytes, RUN_MARKER_BYTES + packed.cost() as u64);
    }

    /// Only the run's refusal passes with a restart: an image kept already keeps it.
    #[test]
    fn only_the_runs_refusal_passes() {
        use MarkerRefusal::*;
        assert_eq!(
            [
                NotAnImage,
                TooManyBytes,
                TooManyPixels,
                TooMuchToDraw,
                SvgTooMuchToRead,
                SvgTooNested,
                SvgUnknownRadius,
                SvgTooSmall,
                SvgNotUtf8,
                SvgUndrawn,
                PastRunPixels
            ]
            .map(MarkerRefusal::lasts),
            [true, true, true, true, true, true, true, true, true, true, false]
        );
        // A kept image the run's spent budget refuses is kept as it is; one refused for itself
        // isn't; one that draws is.
        let mut store = Store::default();
        let fine = png(8, 8);
        assert_eq!(lasting(&marker_in(&mut store, &fine)), None);
        assert_eq!(lasting(&marker_in(&mut store, "bm90IGFuIGltYWdl")), Some(NotAnImage));
        assert_eq!(lasting(&marker_in(&mut store, &declaring(2049, 2048))), Some(TooManyPixels));
        store.budget.pixels = RUN_MARKER_PIXELS;
        let spent = marker_in(&mut store, &png(9, 9));
        assert_eq!((spent.as_ref().err(), lasting(&spent)), (Some(&PastRunPixels), None));
    }

    /// A marker's image is decoded once for the run: the same image met on another thread, or
    /// checked as base64, is the same decoded copy, and a preview is scaled from it.
    #[test]
    fn a_marker_image_is_decoded_once_for_every_thread() {
        let p = Picture::new(&png(300, 150));
        let here = marker_met(p).unwrap();
        let there = std::thread::spawn(move || marker_met(p).unwrap()).join().unwrap();
        assert!(Arc::ptr_eq(&here, &there));
        assert!(Arc::ptr_eq(&here, &marker(p.base64()).unwrap()));
        assert_eq!(marker_image(p, 96).map(|(i, a)| (i.width(), i.height(), a)), Some((96, 48, 0.5)));
    }

    /// An image whose header is fine but whose data doesn't decode keeps its pixels charged (its
    /// decoding took that time) and gives back its bytes (it holds none); met again, it is found
    /// refused, charging nothing more.
    #[test]
    fn a_marker_image_that_does_not_decode_gives_back_its_bytes() {
        let mut store = Store::default();
        // A pixel's data under a header saying 100 × 100.
        let broken = declaring(100, 100);
        assert!(marker_in(&mut store, &broken).is_err_and(|r| r == MarkerRefusal::NotAnImage));
        assert_eq!((store.budget.pixels, store.budget.bytes), (100 * 100, 0));
        assert!(marker_in(&mut store, &broken).is_err());
        assert_eq!(store.budget.pixels, 100 * 100, "found, not charged again");
        let fine = png(100, 50);
        assert_eq!(marker_in(&mut store, &fine).map(|m| m.aspect), Ok(0.5));
        assert_eq!(store.budget.bytes, 100 * 50 * 4);
    }

    /// The refusals' phrases name the caps they are about.
    #[test]
    fn refusals_name_their_caps() {
        let side = MARKER_PIXELS_SIDE.to_string();
        assert!(MarkerRefusal::TooManyPixels.what().contains(&format!("{side} × {side}")));
        let run = format!("({} megapixels, {} MiB)", RUN_MARKER_PIXELS / 1_000_000, RUN_MARKER_BYTES >> 20);
        assert!(MarkerRefusal::PastRunPixels.what().contains(&run));
        assert_eq!(MarkerRefusal::NotAnImage.whose(), "whose image isn't a PNG, JPEG or SVG RustGIS reads");
        assert!(MarkerRefusal::TooMuchToDraw.what().contains(&format!("a {side} × {side} image")));
        let mib = format!("longer than {} MiB as base64", rustgis_map::symbology::MAX_PICTURE_BYTES >> 20);
        assert!(MarkerRefusal::TooManyBytes.what().contains(&mib));
        let (nodes, depth) = (SVG_XML_NODES, SVG_DEPTH);
        let nested = format!("more than {},{:03} XML nodes or nested deeper than {depth} levels", nodes / 1000, nodes % 1000);
        assert!(MarkerRefusal::SvgTooNested.what().contains(&nested));
    }

    /// Matching an SVG's style sheets is charged to the run once it is read, refused or not: a few
    /// hundred bytes of selectors can take every step there is (#2864).
    #[test]
    fn an_svgs_style_sheet_matching_is_charged_to_the_run() {
        let deep = format!("{}<rect width=\"1\" height=\"1\"/>{}", "<g>".repeat(40), "</g>".repeat(40));
        let text = format!(r#"<svg xmlns="http://www.w3.org/2000/svg"><style>x g g g g g g rect {{ fill: red }}</style>{deep}</svg>"#);
        let mut store = Store::default();
        assert_eq!(marker_in(&mut store, &b64(&text)).err(), Some(MarkerRefusal::TooMuchToDraw));
        assert!(store.budget.pixels >= svg::CSS_STEPS, "{} charged", store.budget.pixels);
        // With the run near its end, matching stops where the run does: refused for the run, and
        // kept, as the pixels the run charged are never given back.
        let mut full = Store::default();
        full.budget.pixels = RUN_MARKER_PIXELS - 100_000;
        assert_eq!(marker_in(&mut full, &b64(&text)).err(), Some(MarkerRefusal::PastRunPixels));
        assert_eq!(full.images.len(), 1);
        assert!(full.budget.pixels <= RUN_MARKER_PIXELS);
        // So is one it would draw, the run at its end.
        let drawn = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><style>g rect { fill: red }</style><g><rect width="9" height="9"/></g></svg>"#;
        let mut spent = Store::default();
        spent.budget.pixels = RUN_MARKER_PIXELS - MARKER_CHARGE;
        assert_eq!(marker_in(&mut spent, &b64(drawn)).err(), Some(MarkerRefusal::PastRunPixels));
        assert_eq!(spent.images.len(), 1);
        assert!(marker_in(&mut Store::default(), &b64(drawn)).is_ok(), "drawn with the run's room");
        // One matched within the run's room but refused for itself keeps its cause, and is kept,
        // even when its matching's charge finds the run at its end.
        let nested = r#"<svg xmlns="http://www.w3.org/2000/svg"><style>path { marker-mid: url(#b) }</style><marker id="b"><circle r="1"/></marker><marker id="a"><path d="M0 0L1 1L2 0"/></marker><path d="M0 0L1 1L2 0" marker-mid="url(#a)"/></svg>"#;
        let mut near = Store::default();
        near.budget.pixels = RUN_MARKER_PIXELS - MARKER_CHARGE - 100;
        assert_eq!(marker_in(&mut near, &b64(nested)).err(), Some(MarkerRefusal::TooMuchToDraw));
        assert_eq!(near.images.len(), 1);
        // So does one too small to draw, refused after it is read (#2864).
        let small = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1e-40 1e-40"><style>rect { fill: red }</style><rect width="1" height="1"/></svg>"#;
        let mut low = Store::default();
        low.budget.pixels = RUN_MARKER_PIXELS - MARKER_CHARGE - 100;
        assert_eq!(marker_in(&mut low, &b64(small)).err(), Some(MarkerRefusal::SvgTooSmall));
        // An SVG with no style sheet matches nothing, so the run's room left doesn't refuse it.
        let plain = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><rect width="9" height="9"/></svg>"#;
        let mut room = Store::default();
        room.budget.pixels = RUN_MARKER_PIXELS - 10 * MARKER_CHARGE;
        assert!(marker_in(&mut room, &b64(plain)).is_ok());
    }

    /// Each refusal says its own cause (#2713): a long image, an SVG nested deep or with many
    /// nodes, a radius whose size can't be known, one too small to draw, one that isn't UTF-8.
    #[test]
    fn an_image_is_refused_for_its_own_cause() {
        use MarkerRefusal::*;
        let svg = |body: &str| b64(&format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">{body}</svg>"#));
        let deep = format!("{}<rect width='1' height='1'/>{}", "<g>".repeat(70), "</g>".repeat(70));
        let nodes = "<!---->".repeat(svg::XML_NODES as usize);
        let long_png = {
            let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
            bytes.resize(rustgis_map::symbology::MAX_PICTURE_BYTES, 0);
            base64::engine::general_purpose::STANDARD.encode(bytes)
        };
        let not_utf8 = base64::engine::general_purpose::STANDARD.encode(b"<svg xmlns='http://www.w3.org/2000/svg'>\xff</svg>");
        for (image, why) in [
            (long_png, TooManyBytes),
            (svg(&deep), SvgTooNested),
            (svg(&nodes), SvgTooNested),
            // Its own cause (#2800), not "more to draw": 20,000 declarations in a `style` take too long to read.
            (svg(&format!(r#"<rect width="1" height="1" style="{}"/>"#, "fill: red; ".repeat(20_000))), SvgTooMuchToRead),
            // So do namespaces by the thousand around many elements (#3220).
            (
                svg(&format!(
                    "<g{}>{}</g>",
                    (0..3000).map(|i| format!(r#" xmlns:n{i}="u{i}""#)).collect::<String>(),
                    r#"<g xmlns:a="v"/>"#.repeat(1000)
                )),
                SvgTooMuchToRead,
            ),
            (svg(r#"<circle r="1em"/>"#), SvgUnknownRadius),
            (svg(r#"<rect width="9" height="9" rx="2ex"/>"#), SvgUnknownRadius),
            // A radius in % of a size in em or ex with no view box, or of a nested one past 100%.
            (
                b64(r#"<svg xmlns="http://www.w3.org/2000/svg" width="2em" height="2em"><circle cx="50" cy="50" r="10%"/></svg>"#),
                SvgUnknownRadius,
            ),
            (svg(r#"<svg width="150%" height="50%"><circle r="50%"/></svg>"#), SvgUnknownRadius),
            (b64(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1e-40 1e-40"/>"#), SvgTooSmall),
            (not_utf8, SvgNotUtf8),
        ] {
            assert_eq!(marker_in(&mut Store::default(), &image).err(), Some(why), "{why:?}");
        }
        // A radius of 0 em is 0, drawn; so is one in em where the shape takes no such radius.
        for drawn in [
            r#"<circle r="0em"/>"#,
            r#"<circle r="5" rx="1em"/>"#,
            r#"<rect width="9" height="9" r="1em"/>"#,
            // A % radius of a size it knows, and a nested size in % with no % radius.
            r#"<circle r="10%"/>"#,
            r#"<svg width="50%" height="50%"><circle r="5"/></svg>"#,
        ] {
            assert!(marker_in(&mut Store::default(), &svg(drawn)).is_ok(), "{drawn}");
        }
    }

    fn b64(text: &str) -> String {
        base64::engine::general_purpose::STANDARD.encode(text)
    }

    /// An SVG `w` × `h` units, a red square filling it.
    fn red(w: &str, h: &str) -> String {
        b64(&format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}"><rect width="100%" height="100%" fill="#d00"/></svg>"##
        ))
    }

    /// An SVG is a marker's image: told from its first character, after a byte order mark or
    /// spaces, and drawn at its proportions, at least 256 pixels on its longer side (it scales
    /// without loss) and at most 700, as a PNG. What starts as XML but isn't an SVG isn't one.
    #[test]
    fn an_svg_is_a_marker_image_drawn_at_its_proportions() {
        let xml = b64("\u{feff} \n<?xml version=\"1.0\"?><svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 4 2\"/>");
        assert_eq!(format(&xml), Some(Format::Svg));
        let spaced = b64(&format!("{}<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 4 2\"/>", " ".repeat(300)));
        assert_eq!(check(&spaced), Ok(0.5));
        assert_eq!(format(&b64("  ")), None);
        assert_eq!(check(&xml), Ok(0.5));
        let mut store = Store::default();
        for ((w, h), drawn) in [(("16", "8"), (256, 128)), (("400", "300"), (400, 300)), (("2000", "100"), (700, 35))] {
            let found = marker_in(&mut store, &red(w, h)).unwrap();
            assert_eq!((found.image.width(), found.image.height()), drawn, "{w} × {h}");
            let middle = found.image.pixel(drawn.0 / 2, drawn.1 / 2).unwrap();
            assert_eq!((middle.red(), middle.green(), middle.alpha()), (0xdd, 0, 255));
        }
        for not in [b64("<html><body/></html>"), b64("<svg"), b64("<svg xmlns=\"http://www.w3.org/2000/svg\">\u{0}</svg>")] {
            assert_eq!(check(&not), Err(MarkerRefusal::NotAnImage));
        }
        // One too small to scale up isn't drawn; one thinner than a pixel is drawn a pixel thick,
        // its proportions those it is drawn at.
        let sized = |w: &str, h: &str| b64(&format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}"/>"#));
        assert_eq!(marker_in(&mut store, &sized("1e-40", "1e-40")).err(), Some(MarkerRefusal::SvgTooSmall));
        for ((w, h), drawn) in [(("1e30", "1e-30"), (700, 1, 1.0 / 700.0)), (("1e-30", "1"), (1, 256, 256.0))] {
            let found = marker_in(&mut store, &sized(w, h)).unwrap();
            assert_eq!((found.image.width(), found.image.height(), found.aspect), drawn, "{w} × {h}");
        }
    }

    /// An SVG is charged its reading, by its length, before it is read, then what drawing it costs
    /// and the bytes it holds; refused or not it is kept, so meeting it again costs nothing more.
    #[test]
    fn an_svg_is_charged_its_reading_and_its_drawing() {
        let mut store = Store::default();
        let square = red("100", "100");
        let found = marker_in(&mut store, &square).unwrap();
        let read = (square.len() as u64 * 3 / 4).max(1) * SVG_READ;
        assert!(store.budget.pixels > read.max(MARKER_CHARGE), "{}", store.budget.pixels);
        assert_eq!(store.budget.bytes, 256 * 256 * 4);
        let charged = store.budget.pixels;
        assert!(Arc::ptr_eq(&found, &marker_in(&mut store, &square).unwrap()));
        assert_eq!(store.budget.pixels, charged, "found, not charged again");
        // Refused for what it would draw: its reading, its bytes times `SVG_READ`, stays charged
        // and nothing more, and it is kept refused.
        let text = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">{}</svg>"##,
            r##"<rect width="100" height="100" fill="#0a0" fill-opacity="0.5"/>"##.repeat(200)
        );
        let heavy = b64(&text);
        let mut store = Store::default();
        assert_eq!(marker_in(&mut store, &heavy).err(), Some(MarkerRefusal::TooMuchToDraw));
        let charged = store.budget.pixels;
        assert!(text.len() as u64 * SVG_READ > MARKER_CHARGE);
        assert_eq!((charged, store.budget.bytes), (text.len() as u64 * SVG_READ, 0));
        assert_eq!(marker_in(&mut store, &heavy).err(), Some(MarkerRefusal::TooMuchToDraw));
        assert_eq!(store.budget.pixels, charged);
        // Past the run's budget it isn't kept: after a restart, or bytes given back, it draws.
        let mut store = Store::default();
        store.budget.pixels = RUN_MARKER_PIXELS;
        assert_eq!(marker_in(&mut store, &square).err(), Some(MarkerRefusal::PastRunPixels));
        store.budget.pixels = 0;
        assert!(marker_in(&mut store, &square).is_ok());
    }

    /// What an SVG would take too long to draw is refused before it is drawn: shapes piled up
    /// half transparent, a stroke dashed finer than a pixel, `<use>`s nested to a hundred thousand
    /// elements; and one with filters, which aren't drawn. Each took from 0.2 s to minutes measured.
    #[test]
    fn an_svg_with_too_much_to_draw_is_refused() {
        let svg = |body: String| b64(&format!(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">{body}</svg>"##));
        let piled = svg(r##"<rect width="100" height="100" fill="#0a0" fill-opacity="0.5"/>"##.repeat(2000));
        let dashed =
            svg(r##"<rect width="100" height="100" fill="none" stroke="#000" stroke-width="40" stroke-dasharray="0.01 0.01"/>"##.into());
        let nested =
            (1..=5).map(|l| format!(r##"<g id="l{l}">{}</g>"##, format!(r##"<use href="#l{}"/>"##, l - 1).repeat(10))).collect::<String>();
        let nested = svg(format!(r##"<defs><rect id="l0" width="1" height="1"/>{nested}</defs><use href="#l5"/>"##));
        let blurred =
            svg(r##"<filter id="f"><feGaussianBlur stdDeviation="3"/></filter><rect width="9" height="9" filter="url(#f)"/>"##.into());
        let mut store = Store::default();
        for (heavy, why) in [(piled, "piled"), (dashed, "dashed"), (nested, "nested")] {
            assert_eq!(marker_in(&mut store, &heavy).err(), Some(MarkerRefusal::TooMuchToDraw), "{why}");
        }
        assert_eq!(marker_in(&mut store, &blurred).err(), Some(MarkerRefusal::SvgUndrawn));
        assert_eq!(store.budget.bytes, 0, "none drawn");
        // One past what a kept picture may be is refused before it is read, charging nothing.
        let mut store = Store::default();
        let long = svg(format!("<!--{}-->", " ".repeat(rustgis_map::symbology::MAX_PICTURE_BYTES)));
        assert_eq!(marker_in(&mut store, &long).err(), Some(MarkerRefusal::TooManyBytes));
        assert_eq!((store.budget.pixels, store.budget.bytes), (0, 0));
    }

    /// Graphics' pictures don't check the signature: they keep what the decoder reads.
    #[test]
    fn graphics_pictures_still_decode_what_the_decoder_reads() {
        let mut bytes = Vec::new();
        image::RgbImage::from_pixel(4, 2, image::Rgb([10, 20, 30]))
            .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        let png = base64::engine::general_purpose::STANDARD.encode(&bytes);
        assert_eq!(decode(&png).map(|p| (p.width(), p.height())), Some((4, 2)));
        // A GIF, where the decoder reads one (the desktop's, with the engine's `gif` feature):
        // drawn as a graphic, though not taken as a marker.
        let gif = "R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7";
        assert_eq!(decode(gif).is_some(), image::ImageFormat::Gif.reading_enabled());
        assert!(check(gif).is_err());
    }

    /// The decoded pictures' cache holds at most its budget, or the newest picture alone where that
    /// one holds more: under the budget none is let go early; a picture past it is kept alone, and
    /// let go when the next is decoded; forgetting them lets all go. Told with a small budget, on a
    /// thread of its own.
    #[test]
    fn decoded_pictures_are_kept_within_the_budget_or_the_newest_alone() {
        std::thread::spawn(|| {
            isolate(new_pool());
            let size = |b64: &str| b64.len() + decode(b64).unwrap().data().len();
            let (a, b, c, big) = (png(4, 4), png(5, 5), png(6, 6), png(40, 40));
            let budget = size(&a) + size(&b) + size(&c);
            assert!(size(&big) > budget);
            for p in [&a, &b, &c] {
                assert!(decoded_within(p, budget).is_some());
            }
            assert_eq!(held_here(), budget);
            let n = decodes();
            for p in [&a, &b, &c] {
                assert!(decoded_within(p, budget).is_some());
            }
            assert_eq!(decodes(), n, "under the budget, none let go");
            assert!(decoded_within(&big, budget).is_some());
            assert_eq!(held_here(), size(&big), "the others let go, the large one kept alone");
            assert!(decoded_within(&big, budget).is_some());
            assert_eq!(decodes(), n + 1, "the large one drawn again isn't decoded again");
            assert!(decoded_within(&a, budget).is_some());
            assert_eq!((held_here(), decodes()), (size(&a), n + 2), "the large one let go for the next");
            // Forgotten, as when their project is gone: nothing is held, and one drawn again is
            // decoded again.
            forget_decoded();
            assert_eq!(held_here(), 0);
            assert!(decoded_within(&a, budget).is_some());
            assert_eq!((held_here(), decodes()), (size(&a), n + 3));
        })
        .join()
        .unwrap();
    }

    /// Makes this thread's cache count with `pool` rather than with every thread's, so what the
    /// tests running beside this one hold doesn't count against its budget. Before its first picture.
    fn isolate(pool: &'static AtomicUsize) {
        TEST_POOL.with(|own| own.set(Some(pool)));
    }

    /// A pool of its own, left for the process to end: a test's.
    fn new_pool() -> &'static AtomicUsize {
        Box::leak(Box::new(AtomicUsize::new(0)))
    }

    /// A thread counting in `pool` that decodes `pictures` within `budget` and keeps them until the
    /// returned sender sends (or is dropped), once they are decoded.
    fn holder(
        pool: &'static AtomicUsize,
        pictures: Vec<String>,
        budget: usize,
    ) -> (std::thread::JoinHandle<()>, std::sync::mpsc::Sender<()>) {
        let (ready_tx, ready) = std::sync::mpsc::channel();
        let (done_tx, done) = std::sync::mpsc::channel::<()>();
        let thread = std::thread::spawn(move || {
            isolate(pool);
            for p in &pictures {
                assert!(decoded_within(p, budget).is_some());
            }
            ready_tx.send(()).unwrap();
            let _ = done.recv();
        });
        ready.recv().unwrap();
        (thread, done_tx)
    }

    /// The threads share one budget: a thread decoding pictures beside another that holds some lets
    /// its own oldest go to keep the two within it, and keeps the newest alone where the other holds
    /// it all, never letting go the other's.
    #[test]
    fn threads_share_one_budget_of_decoded_pictures() {
        let pool = new_pool();
        let size = |b64: &str| b64.len() + decode(b64).unwrap().data().len();
        let (a, b, c, d, e) = (png(4, 4), png(5, 5), png(6, 6), png(7, 7), png(8, 8));
        let budget = size(&a) + size(&b) + size(&c) + size(&d);
        let (other, release) = holder(pool, vec![a.clone(), b.clone()], budget);
        let other_holds = size(&a) + size(&b);
        assert_eq!(pool.load(Ordering::Relaxed), other_holds);
        // What is left of the budget holds this thread's next two, not a third.
        std::thread::spawn({
            let (c, d, e) = (c.clone(), d.clone(), e.clone());
            move || {
                isolate(pool);
                for p in [&c, &d] {
                    assert!(decoded_within(p, budget).is_some());
                }
                assert_eq!(held_here(), size(&c) + size(&d), "both fit what the other leaves");
                assert_eq!(pool.load(Ordering::Relaxed), budget);
                let n = decodes();
                assert!(decoded_within(&e, budget).is_some());
                assert!(pool.load(Ordering::Relaxed) <= budget, "the threads together hold within the budget");
                assert!(held_here() >= size(&e) && held_here() < size(&c) + size(&d) + size(&e), "its oldest went");
                assert_eq!(pool.load(Ordering::Relaxed), other_holds + held_here());
                assert!(decoded_within(&e, budget).is_some());
                assert_eq!(decodes(), n + 1, "the newest is kept");
                assert!(decoded_within(&c, budget).is_some());
                assert_eq!(decodes(), n + 2, "the oldest was let go, so is decoded again");
            }
        })
        .join()
        .unwrap();
        assert_eq!(pool.load(Ordering::Relaxed), other_holds, "the other thread's pictures were never let go");
        release.send(()).unwrap();
        other.join().unwrap();
        assert_eq!(pool.load(Ordering::Relaxed), 0);
    }

    /// Where the other threads hold the whole budget, a thread still keeps the picture it draws (a
    /// page is drawn, if over the budget), and no more.
    #[test]
    fn a_thread_keeps_its_newest_picture_where_the_others_hold_the_budget() {
        let pool = new_pool();
        let size = |b64: &str| b64.len() + decode(b64).unwrap().data().len();
        let (a, b, c) = (png(4, 4), png(5, 5), png(6, 6));
        let budget = size(&a) + size(&b);
        let (other, release) = holder(pool, vec![a, b], budget);
        std::thread::spawn(move || {
            isolate(pool);
            let n = decodes();
            for p in [&c, &c] {
                assert!(decoded_within(p, budget).is_some());
            }
            assert_eq!((held_here(), decodes()), (size(&c), n + 1), "the newest alone, decoded once");
            let d = png(7, 7);
            assert!(decoded_within(&d, budget).is_some());
            assert_eq!(held_here(), size(&d), "the next replaces it");
        })
        .join()
        .unwrap();
        release.send(()).unwrap();
        other.join().unwrap();
        assert_eq!(pool.load(Ordering::Relaxed), 0);
    }

    /// Where the threads together hold past the budget, as after two threads missed at once, a
    /// hit lets this thread's oldest pictures go, keeping the one it draws.
    #[test]
    fn a_hit_lets_pictures_go_where_the_threads_hold_past_the_budget() {
        let pool = new_pool();
        std::thread::spawn(move || {
            isolate(pool);
            let size = |b64: &str| b64.len() + decode(b64).unwrap().data().len();
            let (a, b) = (png(4, 4), png(5, 5));
            let budget = size(&a) + size(&b);
            for p in [&a, &b] {
                assert!(decoded_within(p, budget).is_some());
            }
            assert_eq!(held_here(), budget, "both fit");
            // Another thread's miss counted after this thread's: the two now hold past the budget.
            pool.fetch_add(size(&a), Ordering::Relaxed);
            let n = decodes();
            assert!(decoded_within(&b, budget).is_some());
            assert_eq!((held_here(), decodes()), (size(&b), n), "the oldest went on a hit, the newest kept");
            assert_eq!(pool.load(Ordering::Relaxed), budget);
            pool.fetch_sub(size(&a), Ordering::Relaxed);
        })
        .join()
        .unwrap();
        assert_eq!(pool.load(Ordering::Relaxed), 0);
    }

    /// A thread that ends gives back the bytes its cache held; one that forgets its pictures does
    /// too. Without a pool of its own, a thread counts in the process's.
    #[test]
    fn a_thread_gives_back_the_bytes_it_held() {
        let pool = new_pool();
        let held = std::thread::spawn(move || {
            isolate(pool);
            let (a, b) = (png(4, 4), png(5, 5));
            for p in [&a, &b] {
                assert!(decoded(p).is_some());
            }
            assert!(held_here() > 0);
            assert_eq!(pool.load(Ordering::Relaxed), held_here());
            let held = held_here();
            forget_decoded();
            assert_eq!((held_here(), pool.load(Ordering::Relaxed)), (0, 0), "forgotten, given back");
            assert!(decoded(&a).is_some());
            assert_eq!(pool.load(Ordering::Relaxed), held_here(), "counted again");
            held
        })
        .join()
        .unwrap();
        assert!(held > 0);
        assert_eq!(pool.load(Ordering::Relaxed), 0, "the thread's end gave back its bytes");
        let process = std::thread::spawn(|| std::ptr::eq(counting_pool(), &DECODED_HELD)).join().unwrap();
        assert!(process, "decoded pictures count in the process's pool");
    }

    /// A picture drawn between each of more pictures than the cache holds is decoded once: the
    /// one drawn longest ago is let go, not the one decoded first. On a thread of its own.
    #[test]
    fn a_picture_drawn_again_is_the_last_to_be_let_go() {
        std::thread::spawn(|| {
            let (kept, untouched) = (png(3, 3), png(4, 4));
            let others: Vec<String> = (1..=CACHE as u32 + 1).map(|w| png(w, 1)).collect();
            let n = decodes();
            assert!(decoded(&untouched).is_some());
            assert!(decoded(&kept).is_some());
            for other in &others {
                assert!(decoded(other).is_some());
                assert!(decoded(&kept).is_some());
            }
            assert_eq!(decodes(), n + 2 + others.len(), "the picture drawn again decoded once");
            assert!(decoded(&untouched).is_some());
            assert_eq!(decodes(), n + 3 + others.len(), "the picture not drawn again let go");
        })
        .join()
        .unwrap();
    }
}
