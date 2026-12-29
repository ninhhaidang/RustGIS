//! A screen frame's picture kept up to a layer, so the next frame of the same view draws only
//! from the first layer that changed (#1057): restyling a layer over a basemap, its tile layers
//! and the layers below it draws that layer and those above it, not the whole map again.
//!
//! A kept picture is a [`Checkpoint`]: the pixels of a frame as they stood before one of its
//! layers was drawn, with the label candidates, graphics text and tile output gathered so far.
//! What it was drawn from is kept beside it as looks ([`rustgis_map::look`]): the map's, each
//! layer's, and the frame's own (view, expression environment, tile and source generations).
//! A frame starts from the checkpoint when everything it holds still looks the same, which makes
//! it the same frame, pixel for pixel, as drawing it all again (for [`Checkpoint`] and [`Alone`]):
//! the layers below draw first in either case, from the same state.
//!
//! The layer the checkpoint stands under is the one being changed, as a slider drags: when it is
//! drawn on its own and composited (see-through or blended), its picture alone is kept too, as an
//! [`Alone`], with what the frame had gathered once it was drawn. A frame in which that layer
//! looks the same or only its transparency changed ([`Change::Transparency`]) composites that
//! picture at the layer's opacity instead of drawing the layer: the same steps a frame drawn
//! whole takes, so again the same pixels. A layer that shows a selection or graphics text isn't
//! kept alone: both are drawn after the composite, the text in the layer's opacity.
//!
//! Only flat, north-up frames for the screen keep pictures: not exports, recordings, the globe,
//! turned or tilted views, nor maps whose layers read others while drawing (a mask, labels turned
//! square to another layer's lines, terrain water). A layer read in place from its source or a
//! raster has no look ([`LayerLook::of`]): it counts as changed in every frame, so a picture is
//! kept only from below it.
//!
//! A GPU scene keeps its pictures the same way: its checkpoint holds the scene's commands so far
//! ([`GpuPart`]), sharing their data (the pictures drawn on the CPU, the layers' meshes) with the
//! scene that made them, and the CPU picture it was drawing then. The GPU keeps the texture of a
//! picture it has uploaded while the picture lives, so a scene started from a checkpoint uploads
//! none of the pictures under its first changed layer again. On the GPU a see-through layer of
//! normal blend is a picture of its own, which the GPU places at the layer's opacity
//! ([`crate::gpu_scene::DrawCmd::Image`]): the layer alone composited again at a new transparency
//! is that same picture, drawn and uploaded once.
//!
//! Each layer's label candidates are kept beside the picture too ([`LayerLabels`]): a layer drawn
//! again over a restored picture, or in a frame of the same view drawn whole, that looks the same
//! or only its transparency changed takes the candidates it gave last time instead of working them
//! out again. Labels are still placed over all layers, since one layer's labels can hide another's.
//!
//! For CPU frames, the layers above a changed layer (`from..len`) may also be kept as an [`Over`]
//! picture when every layer in that upper run (and any tile layer slotted over it) uses normal
//! blend, has a look, and does not saturate the marker-sprite, shapeburst, obstacle or label-byte
//! budgets. Subsequent edits to the same or a lower layer composite [`Over`] over the redrawn
//! lower layers instead of redrawing the upper run; compositing premultiplied 8-bit layers as a
//! group can differ slightly in 8-bit rounding on overlapping semi-transparent edges.

use rustgis_data::query::Env;
use rustgis_map::look::{Change, LayerLook, MapLook};
use tiny_skia::Pixmap;

use crate::gpu_scene::DrawCmd;
use crate::tiles::TileOutput;
use crate::{Backend, Candidate, Gathered, Obstacle, PlacedLabel, Sprites, View};

/// The most pixels the kept pictures hold together, checkpoints and layers alone, about 66 MB:
/// two views of 3840 × 2160, or one with its layer alone; two views with their layers alone at
/// 1920 × 1080. A GPU checkpoint counts the pictures and raster tiles its commands hold too
/// (each shared one once), though it shares them with the scene on screen: at 1920 × 1080,
/// eight pictures of the view in all.
const MAX_PIXELS: u64 = 2 * 3840 * 2160;

/// The most pixels one frame's marker sprites can hold ([`crate::MAX_SPRITES`] of at most
/// [`crate::MAX_SPRITE_REACH`] around their centre): about 2.5 million, 9.8 MB. Each kept view
/// may hold that beside its pictures, so the sprites never cost a view its layer alone: with them
/// the kept pictures stay within about 86 MB.
const SPRITE_PIXELS: u64 = crate::MAX_SPRITES as u64 * (2 * crate::MAX_SPRITE_REACH as u64 + 1).pow(2);

/// The most bytes of label candidates a view keeps for its layers together, by
/// [`Candidate::bytes`], what they hold beside them included (text, glyphs curved along a line,
/// places to try): about 20,000 point labels, each taking its `Candidate` and the places around it. A
/// layer whose candidates would go past it works them out in every frame. A frame copies no more
/// than this either, its layers bottom first.
pub(crate) const MAX_LABEL_BYTES: usize = 16 << 20;

/// The most pixels kept by per-layer CPU pictures together (about 99.5 MB on desktop: up to 12
/// layers at 1920 × 1080). Disabled on wasm32, where memory is tighter; maps that exceed this
/// budget fall back to the checkpoint + `Over` cache.
#[cfg(not(target_arch = "wasm32"))]
const MAX_LAYER_PIXELS: u64 = 12 * 1920 * 1080;
#[cfg(target_arch = "wasm32")]
const MAX_LAYER_PIXELS: u64 = 0;

/// Minimum layer count before per-layer CPU pictures activate (1–2 layer maps are already covered
/// by `Checkpoint`, `Alone` and `Over`).
const LAYER_PICS_MIN_LAYERS: usize = 3;

/// Pictures kept, one per view drawn (a map and its draft, two maps on screen).
const KEPT: usize = 2;

/// The most bytes of meshes the kept GPU checkpoints hold together ([`GpuPart`]). They share them
/// with the scenes on screen and the meshes [`crate::layer_meshes`] keeps, so this follows
/// [`crate::layer_meshes::max_bytes`] (128–640 MB on desktop, 32 MB in the browser) rather than
/// pinning desktop machines to [`crate::layer_meshes::MIN_BYTES`]. The checkpoints are counted
/// differently from that module's own meshes, though: a buffer two of them share is counted once,
/// and tile meshes are counted (`Kept::total_mesh_bytes`), where `layer_meshes` counts each
/// mesh's buffers in full and leaves tile meshes out.
fn max_mesh_bytes() -> usize {
    crate::layer_meshes::max_bytes()
}

/// What a frame is drawn from besides its layers.
#[derive(Clone, Debug)]
pub(crate) struct Frame {
    /// A CPU frame or a GPU scene (whose raster tile layers are placed live or as tiles).
    pub backend: Backend,
    /// On the GPU, whether see-through layers may be pictures of their own (`GPU_ALONE`), which
    /// a change to any layer's blend can turn: a scene kept with them or without them is no
    /// start for one drawn the other way.
    pub alone: bool,
    pub map: MapLook,
    pub view: View,
    /// Source tile detail can differ at the same preview resolution.
    pub tile_detail: f32,
    /// A scope fixes source detail even when a reprojection mosaic reduces its pixel density.
    pub scoped_tile_detail: bool,
    pub style_env: Env,
    pub label_env: Env,
    /// [`rustgis_tiles::cache::generation`]: a tile arrived, on a map with tile layers or terrain
    /// (a tile for another map's view leaves this one's pictures).
    pub tiles: Option<u64>,
    /// [`rustgis_map::source::generation`]: a streamed read finished, on a map with a layer read
    /// from its source.
    pub sources: Option<u64>,
    /// The world outline's worldview, and how many shapes it had at hand, when it is drawn.
    pub worldview: Option<(crate::sample_data::View, usize)>,
    /// Whether the installed font families were indexed ([`crate::families::installed_now`]).
    pub fonts: bool,
    /// [`crate::fonts::font_generation`]: a downloaded font now draws some text.
    pub font_generation: u32,
    /// How many layers the map has, which labels take their priority from.
    pub layers: usize,
    /// What graphics text shows for `{date}` and `{time}` (the minute) and for `{layers}` (the
    /// layers not of graphics), on a map with graphics ([`rustgis_map::graphics::TokenValues`]).
    pub tokens: Option<(u64, usize)>,
    /// The layer each tile layer is drawn over ([`rustgis_map::Map::tile_slots`]), which follows
    /// the layers present as well as the tile layers' settings.
    pub tile_slots: Vec<Option<u32>>,
}

impl Frame {
    /// Whether `other` draws everything but its layers as this frame did.
    fn same(&self, other: &Frame) -> bool {
        let (a, b) = (&self.view, &other.view);
        self.backend == other.backend
            && self.alone == other.alone
            && a.width.to_bits() == b.width.to_bits()
            && a.height.to_bits() == b.height.to_bits()
            && a.pixels_per_point.to_bits() == b.pixels_per_point.to_bits()
            && self.tile_detail.to_bits() == other.tile_detail.to_bits()
            && self.scoped_tile_detail == other.scoped_tile_detail
            && a.camera == b.camera
            && a.sky == b.sky
            && self.style_env == other.style_env
            && self.label_env == other.label_env
            && self.tiles == other.tiles
            && self.sources == other.sources
            && self.worldview == other.worldview
            && self.fonts == other.fonts
            && self.font_generation == other.font_generation
            && self.layers == other.layers
            && self.tokens == other.tokens
            && self.tile_slots == other.tile_slots
            && self.map.same(&other.map)
    }
}

/// A frame as it stood before the layer at one place in the drawing order was drawn.
pub(crate) struct Checkpoint {
    /// Its pixels; for a GPU scene, those of the CPU picture it was drawing, `None` when that
    /// held nothing yet.
    pub pixels: Option<std::sync::Arc<Pixmap>>,
    /// A GPU scene's commands so far.
    pub gpu: Option<GpuPart>,
    /// The marker sprites drawn so far: a layer above draws a marker from one, or straight once
    /// there are as many as a frame keeps, as it would in a frame drawn whole.
    pub sprites: Sprites,
    /// The shapeburst budget spent so far (`gradient_fill::FRAME_BURST_PX`).
    pub bursts: f32,
    /// When it was drawn: one of a map with tile layers is drawn again once a failed tile may be
    /// asked for again ([`rustgis_tiles::cache::RETRY`]), as the next frame drawn whole would.
    pub taken: web_time::Instant,
    pub candidates: Vec<Candidate>,
    pub obstacles: Vec<Obstacle>,
    pub fixed: Vec<PlacedLabel>,
    pub tiles: TileOutput,
}

/// What a GPU scene had made when a [`Checkpoint`] was taken.
pub(crate) struct GpuPart {
    /// Its commands, sharing their data with the scene's ([`DrawCmd::share`]).
    pub cmds: Vec<DrawCmd>,
    /// The see-through layers it had drawn as pictures of their own (`gpu_alone`).
    pub alone: usize,
    /// The pictures flushed so far, as the CPU fallback counts them.
    pub runs: crate::Runs,
    /// The vertices its layers' meshes took of the scene's budget (`mesh::layer_room`).
    pub meshed: usize,
}

impl GpuPart {
    /// `cmds` shared, with `alone` layers drawn as pictures of their own, `runs`, and `meshed`
    /// vertices of the layers' meshes; `None` when one can't be shared (an extrusion, which only
    /// a tilted view's scenes have).
    pub(crate) fn of(cmds: &[DrawCmd], alone: usize, runs: crate::Runs, meshed: usize) -> Option<GpuPart> {
        Some(GpuPart { cmds: cmds.iter().map(DrawCmd::share).collect::<Option<_>>()?, alone, runs, meshed })
    }

    /// Its commands, shared again for a scene starting from it.
    pub(crate) fn cmds(&self) -> Vec<DrawCmd> {
        self.cmds.iter().filter_map(DrawCmd::share).collect()
    }
}

/// A layer's picture alone, drawn opaque, and what the frame had gathered once the layer was drawn
/// and composited, before the tile layers over it. Shared: on the GPU it is the picture the scene
/// draws.
#[derive(Clone)]
pub(crate) struct Alone {
    pub pixels: std::sync::Arc<Pixmap>,
    pub sprites: Sprites,
    pub bursts: f32,
    pub candidates: Vec<Candidate>,
    pub obstacles: Vec<Obstacle>,
    pub fixed: Vec<PlacedLabel>,
    pub tiles: TileOutput,
}

/// The layers above a changed layer (`from..len`), drawn onto a transparent picture on their own,
/// with the label candidates, obstacles, fixed labels and tile output they gathered. Composited
/// over the frame once the layers below `from` finish when every layer in `from..len` still looks
/// the same, so editing a low layer skips redrawing the layers above it.
#[derive(Clone)]
pub(crate) struct Over {
    /// The first place in the drawing order included in `pixels`.
    pub from: usize,
    pub pixels: std::sync::Arc<Pixmap>,
    /// Conservative upper bound on the marker sprite keys this upper run depends on (all sprite
    /// keys in the cache after the upper run, plus any from an inner reused [`Over`]).
    pub sprites_used: usize,
    pub candidates: Vec<Candidate>,
    pub obstacles: Vec<Obstacle>,
    pub fixed: Vec<PlacedLabel>,
    pub tiles: TileOutput,
}

impl Over {
    /// Bytes held by this upper run's label candidates and obstacles.
    pub(crate) fn label_bytes(&self) -> usize {
        Gathered::bytes(&self.candidates, &self.obstacles)
    }
}

/// One layer's rendered CPU picture and the labels/obstacles it gathered, kept on the initial draw
/// of a 3+ layer normal-blend map so the very first edit to any layer composites the unchanged
/// layers without redrawing them.
#[derive(Clone)]
pub(crate) struct LayerPic {
    /// `(layer_id, place_in_map_layers)`.
    pub key: (u32, usize),
    pub look: LayerLook,
    /// Premultiplied RGBA pixels drawn for this layer, or `None` when the layer was skipped
    /// (hidden / out of scale range / held).
    pub pixels: Option<std::sync::Arc<Pixmap>>,
    /// When `true`, `pixels` was drawn opaque and must be composited at the layer's current
    /// opacity, so `Change::Transparency` can reuse it without redrawing.
    pub opaque: bool,
    /// Whether the layer was hidden by a parent group (`map.held_by_group`) when cached.
    pub held: bool,
    /// Combined parent-group opacity bits (`f32::to_bits`) when cached.
    pub group_opacity: u32,
    /// Marker sprites newly added while drawing this layer (shared `Arc` pointers), restored into
    /// `ctx.sprites` on reuse so later layers see the same sprite cache and limit decisions.
    pub sprites: Sprites,
    /// Obstacle line samples walked while drawing this layer, restored into `line_samples` on reuse.
    pub line_samples: usize,
    pub candidates: Vec<Candidate>,
    pub obstacles: Vec<Obstacle>,
    pub fixed: Vec<PlacedLabel>,
}

impl LayerPic {
    /// Bytes held by this layer's label candidates, obstacles and fixed labels.
    pub(crate) fn label_bytes(&self) -> usize {
        Self::slice_label_bytes(&self.candidates, &self.obstacles, &self.fixed)
    }

    pub(crate) fn slice_label_bytes(candidates: &[Candidate], obstacles: &[Obstacle], fixed: &[PlacedLabel]) -> usize {
        let fixed_bytes =
            fixed.iter().fold(0usize, |n, f| n.saturating_add(std::mem::size_of::<PlacedLabel>()).saturating_add(f.text.capacity()));
        Gathered::bytes(candidates, obstacles).saturating_add(fixed_bytes)
    }
}

/// The looks of a frame's layers, bottom first in drawing order, by id and place in the map's list
/// (which labels take their priority from); `None` for one with no look.
pub(crate) type Looks = Vec<((u32, usize), Option<LayerLook>)>;

/// The label candidates each layer gave a frame, by the layer's id and place in the map's list,
/// before any were placed.
pub(crate) type LayerLabels = Vec<((u32, usize), Gathered)>;

/// A kept picture and what it was drawn from.
struct Kept {
    frame: Frame,
    looks: Looks,
    /// The candidates of the layers that look as in `looks`.
    labels: LayerLabels,
    /// The place in the drawing order the checkpoint stands before.
    at: usize,
    checkpoint: Checkpoint,
    /// The layer at `at` alone.
    alone: Option<Alone>,
    /// The layers above `at` (`over.from..looks.len()`), drawn onto a transparent picture.
    over: Option<Over>,
    /// Per-layer CPU pictures for 3+ layer normal-blend maps, keyed by `(id, place)` and `look`.
    layer_pics: Vec<LayerPic>,
}

impl Kept {
    /// The pixels held specifically by per-layer CPU pictures.
    fn layer_pixels(&self) -> u64 {
        let size = |p: &Pixmap| u64::from(p.width()) * u64::from(p.height());
        let mut seen = std::collections::HashSet::new();
        self.layer_pics
            .iter()
            .filter_map(|lp| lp.pixels.as_ref())
            .filter(|p| seen.insert(std::sync::Arc::as_ptr(p) as usize))
            .map(|p| size(p))
            .sum()
    }

    /// The pixels it holds: its pictures, those of a GPU scene's commands (its pictures and
    /// raster tiles) and their marker sprites, each shared one counted once (the checkpoint and
    /// the layer alone share sprites; on the GPU a scene's command shares the layer alone).
    fn pixels(&self) -> u64 {
        let size = |p: &Pixmap| u64::from(p.width()) * u64::from(p.height());
        let mut seen = std::collections::HashSet::new();
        let alone = self.alone.as_ref();
        let sprites = std::iter::once(&self.checkpoint.sprites)
            .chain(alone.map(|a| &a.sprites))
            .chain(self.layer_pics.iter().map(|lp| &lp.sprites))
            .flat_map(|s| s.values().flatten())
            .map(|sprite| &sprite.pixmap)
            .filter(|p| seen.insert(std::sync::Arc::as_ptr(p) as usize))
            .map(|p| size(p))
            .sum::<u64>();
        let own = self.checkpoint.pixels.as_ref().filter(|p| seen.insert(std::sync::Arc::as_ptr(p) as usize)).map_or(0, |p| size(p));
        let alone_px = alone.filter(|a| seen.insert(std::sync::Arc::as_ptr(&a.pixels) as usize)).map_or(0, |a| size(&a.pixels));
        let over_px = self.over.as_ref().filter(|o| seen.insert(std::sync::Arc::as_ptr(&o.pixels) as usize)).map_or(0, |o| size(&o.pixels));
        let layer_px = self
            .layer_pics
            .iter()
            .filter_map(|lp| lp.pixels.as_ref())
            .filter(|p| seen.insert(std::sync::Arc::as_ptr(p) as usize))
            .map(|p| size(p))
            .sum::<u64>();
        let cmds = self.checkpoint.gpu.iter().flat_map(|g| &g.cmds);
        let mut scene = 0u64;
        for c in cmds {
            match c {
                DrawCmd::Image { pixmap, .. } if seen.insert(std::sync::Arc::as_ptr(pixmap) as usize) => scene += size(pixmap),
                DrawCmd::Tiles { tiles, .. } => {
                    for t in tiles {
                        if let Some(p) = t.pixmap().filter(|_| seen.insert(std::sync::Arc::as_ptr(&t.picture) as usize)) {
                            scene += size(p);
                        }
                    }
                }
                _ => {}
            }
        }
        own + alone_px + over_px + layer_px + sprites + scene
    }

    /// The bytes of meshes across `kept`, counting each shared buffer once.
    fn total_mesh_bytes(kept: &[Kept]) -> usize {
        let mut seen = std::collections::HashSet::new();
        let mut total = 0usize;
        for k in kept {
            for c in k.checkpoint.gpu.iter().flat_map(|g| &g.cmds) {
                match c {
                    DrawCmd::Mesh { vertices, indices, .. } => {
                        if seen.insert(std::sync::Arc::as_ptr(vertices) as usize) {
                            total = total
                                .saturating_add(vertices.capacity().saturating_mul(std::mem::size_of::<crate::gpu_scene::MeshVertex>()));
                        }
                        if seen.insert(std::sync::Arc::as_ptr(indices) as usize) {
                            total = total.saturating_add(indices.capacity().saturating_mul(std::mem::size_of::<u32>()));
                        }
                    }
                    DrawCmd::Points { instances, .. } => {
                        if seen.insert(std::sync::Arc::as_ptr(instances) as usize) {
                            total = total.saturating_add(
                                instances.capacity().saturating_mul(std::mem::size_of::<crate::gpu_scene::PointInstance>()),
                            );
                        }
                    }
                    DrawCmd::TileMeshes { tiles } => {
                        for t in tiles {
                            if seen.insert(std::sync::Arc::as_ptr(&t.mesh) as usize) {
                                total = total.saturating_add(t.mesh.bytes());
                            }
                            if let Some(sheet) = &t.mesh.patterns
                                && seen.insert(std::sync::Arc::as_ptr(sheet) as usize)
                            {
                                total = total.saturating_add(sheet.bytes());
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        total
    }
}

/// The kept pictures, shared by the threads that draw frames (the UI's and the one that draws
/// a view once it settles).
#[cfg(not(test))]
static PICTURES: std::sync::Mutex<Vec<Kept>> = std::sync::Mutex::new(Vec::new());

/// Runs `f` on the kept pictures.
#[cfg(not(test))]
fn with_pictures<R>(f: impl FnOnce(&mut Vec<Kept>) -> R) -> R {
    // A thread that panicked while holding them left nothing half done: each is replaced whole.
    f(&mut PICTURES.lock().unwrap_or_else(std::sync::PoisonError::into_inner))
}

// Each test thread keeps its own, so tests running side by side don't take each other's.
#[cfg(test)]
thread_local! {
    static PICTURES: std::cell::RefCell<Vec<Kept>> = const { std::cell::RefCell::new(Vec::new()) };
    /// Where the last frame planned started drawing its layers.
    static STARTED: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    /// Whether the last frame planned had a layer alone to composite.
    static RECOMBINED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether the last frame planned had an upper-run picture to composite.
    static RECOMBINED_OVER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// How many per-layer CPU pictures the last frame planned to reuse.
    static REUSED_LAYERS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The layers whose label candidates frames took from a kept frame.
    static REUSED: std::cell::RefCell<Vec<u32>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
fn with_pictures<R>(f: impl FnOnce(&mut Vec<Kept>) -> R) -> R {
    PICTURES.with_borrow_mut(f)
}

/// Forgets the pictures kept between frames ([`crate::release_memory`]; in a test, those of its
/// thread).
pub(crate) fn release() {
    with_pictures(|kept| *kept = Vec::new());
}

/// How a frame draws, from [`plan`].
pub(crate) struct Plan {
    /// The place in the drawing order the frame starts drawing layers from: 0 draws everything,
    /// basemap included.
    pub start: usize,
    /// What it starts from when `start` is past 0.
    pub restored: Option<Checkpoint>,
    /// The place to keep the frame at, if not the one it was restored at.
    pub capture_at: Option<usize>,
    /// The layer at `start` alone, to composite instead of drawing it: it looks the same or only
    /// its transparency changed. Kept again when the layer isn't drawn alone this time.
    pub recombine: Option<Alone>,
    /// The place in the drawing order of the layer to keep alone, when it is drawn so.
    pub alone_at: Option<usize>,
    /// The layers from `over.from..` already drawn onto a transparent picture, to composite once
    /// the layers below `over.from` finish instead of redrawing them.
    pub recombine_over: Option<Over>,
    /// The first place in the drawing order to draw onto a fresh transparent picture so the next
    /// frame can composite it as [`Over`].
    pub capture_over_from: Option<usize>,
    /// Whether this CPU frame draws each layer onto its own transparent picture and caches them
    /// individually so the first edit to any layer reuses all unchanged layers.
    pub layer_pics_mode: bool,
    /// Cached per-layer pictures indexed by drawing-order position `at` when `layer_pics_mode` is
    /// true (`Some` when unchanged or transparency-only on an opaque picture, `None` when the
    /// layer must be drawn).
    pub layer_pics: Vec<Option<LayerPic>>,
    /// Whether at least one per-layer picture was reused across a `Change::Transparency`.
    #[cfg(test)]
    pub layer_pic_recombined: bool,
    /// Whether a frame of the same view was kept: only then does it keep its label candidates,
    /// which a frame of another view, as while panning, has no use for.
    pub same_view: bool,
    /// The candidates of the layers that look the same or differ only in transparency, which
    /// labels don't take: each is the same as working them out again in this frame.
    labels: LayerLabels,
    frame: Frame,
    looks: Looks,
}

impl Plan {
    /// The `(layer_id, place)` and [`LayerLook`] of the layer at drawing-order position `at`.
    pub(crate) fn layer_look(&self, at: usize) -> Option<((u32, usize), LayerLook)> {
        let (key, look) = self.looks.get(at)?;
        Some((*key, look.clone()?))
    }

    /// The label candidates the layer at place `place` in the map's list gave the frame kept, when
    /// they still stand. [`keep`] keeps them again for the frames after this one.
    pub(crate) fn take_labels(&mut self, id: u32, place: usize) -> Option<Gathered> {
        let i = self.labels.iter().position(|(k, _)| *k == (id, place))?;
        #[cfg(test)]
        REUSED.with_borrow_mut(|r| r.push(id));
        Some(self.labels.swap_remove(i).1)
    }
}

/// The candidates in `labels` of the layers that look in `now` as in `then`, or differ only in
/// their transparency.
fn standing_labels(labels: LayerLabels, then: &Looks, now: &Looks) -> LayerLabels {
    fn look(looks: &Looks, key: (u32, usize)) -> Option<&LayerLook> {
        looks.iter().find(|(k, _)| *k == key).and_then(|(_, l)| l.as_ref())
    }
    labels
        .into_iter()
        .filter(|(key, _)| match (look(then, *key), look(now, *key)) {
            (Some(a), Some(b)) => matches!(a.change(b), Change::Same | Change::Transparency),
            _ => false,
        })
        .collect()
}

/// The first place in the drawing order where `now` doesn't look as `then` did.
fn first_change(then: &Looks, now: &Looks) -> usize {
    then.iter()
        .zip(now)
        .position(|((a, la), (b, lb))| {
            a != b
                || match (la, lb) {
                    (Some(la), Some(lb)) => la.change(lb) != Change::Same,
                    _ => true,
                }
        })
        .unwrap_or(then.len().min(now.len()))
}

/// The highest place in the drawing order where `now` doesn't look as `then` did; `None` when
/// every layer matches, or `Some(now.len())` when the layer count changed.
fn last_change(then: &Looks, now: &Looks) -> Option<usize> {
    if then.len() != now.len() {
        return Some(now.len());
    }
    then.iter().zip(now).rposition(|((a, la), (b, lb))| {
        a != b
            || match (la, lb) {
                (Some(la), Some(lb)) => la.change(lb) != Change::Same,
                _ => true,
            }
    })
}

/// Whether a frame of `w` × `h` pixels can keep pictures: [`plan`] refuses one past the budget,
/// so a frame checks first rather than take the looks of its layers for nothing.
pub(crate) fn fits(w: u32, h: u32) -> bool {
    (u64::from(w) * u64::from(h)).saturating_mul(KEPT as u64) <= MAX_PIXELS
}

/// How the layer at place `at` in the drawing order differs between `then` and `now`.
fn change_at(then: &Looks, now: &Looks, at: usize) -> Change {
    match (then.get(at), now.get(at)) {
        (Some((a, Some(la))), Some((b, Some(lb)))) if a == b => la.change(lb),
        _ => Change::Drawn,
    }
}

/// The place at which a frame keeping its picture at `at` keeps a layer alone: one with a look,
/// when a view's checkpoint and layer fit within [`MAX_PIXELS`] together.
fn alone_at(looks: &Looks, at: usize, pixels: u64) -> Option<usize> {
    (pixels.saturating_mul(2) <= MAX_PIXELS && looks.get(at).is_some_and(|(_, l)| l.is_some())).then_some(at)
}

/// How to draw `frame` with layers `looks` of `pixels` pixels: from a kept picture when one still
/// shows its bottom layers, and where to keep this one. `over_from_ok` is the earliest layer index
/// from which all remaining layers (and tile layers over them) use normal blend and have a look
/// (`looks.len()` on the GPU). The kept picture is taken out meanwhile; [`keep`] puts the frame's
/// back.
pub(crate) fn plan(frame: Frame, looks: Looks, pixels: u64, over_from_ok: usize) -> Plan {
    let plan = plan_with(frame, looks, pixels, over_from_ok);
    #[cfg(test)]
    STARTED.set(Some(plan.start));
    #[cfg(test)]
    RECOMBINED.set(plan.recombine.is_some() || plan.layer_pic_recombined);
    #[cfg(test)]
    RECOMBINED_OVER.set(plan.recombine_over.is_some());
    #[cfg(test)]
    REUSED_LAYERS.set(plan.layer_pics.iter().filter(|p| p.is_some()).count());
    #[cfg(test)]
    REUSED.take();
    plan
}

/// [`plan`].
fn plan_with(frame: Frame, looks: Looks, pixels: u64, over_from_ok: usize) -> Plan {
    if pixels.saturating_mul(KEPT as u64) > MAX_PIXELS {
        return Plan {
            start: 0,
            restored: None,
            capture_at: None,
            recombine: None,
            alone_at: None,
            recombine_over: None,
            capture_over_from: None,
            layer_pics_mode: false,
            layer_pics: Vec::new(),
            #[cfg(test)]
            layer_pic_recombined: false,
            same_view: false,
            labels: Vec::new(),
            frame,
            looks,
        };
    }
    let layer_pics_mode = frame.backend == Backend::Cpu
        && over_from_ok == 0
        && frame.tile_slots.iter().all(Option::is_none)
        && looks.len() >= LAYER_PICS_MIN_LAYERS
        && pixels > 0
        && pixels.saturating_mul(looks.len() as u64) <= MAX_LAYER_PIXELS;
    // A picture over tile layers lasts until a tile that failed in it may be asked for again: a
    // server that gave no time to come back is asked by the next draw after a minute.
    let fresh = |k: &Kept| k.frame.tiles.is_none() || k.checkpoint.taken.elapsed() < rustgis_tiles::cache::RETRY;
    let found = with_pictures(|kept| {
        kept.retain(fresh);
        kept.iter().position(|k| k.frame.same(&frame)).map(|i| kept.remove(i))
    });
    let Some(k) = found else {
        // Nothing to start from: keep what lies under the first layer (the basemap, the tile
        // layers below every layer), or the frame under its first changed layer next time.
        let alone_at = (!layer_pics_mode).then(|| alone_at(&looks, 0, pixels)).flatten();
        let layer_pics = if layer_pics_mode { vec![None; looks.len()] } else { Vec::new() };
        return Plan {
            start: 0,
            restored: None,
            capture_at: Some(0),
            recombine: None,
            alone_at,
            recombine_over: None,
            capture_over_from: None,
            layer_pics_mode,
            layer_pics,
            #[cfg(test)]
            layer_pic_recombined: false,
            same_view: false,
            labels: Vec::new(),
            frame,
            looks,
        };
    };
    let labels = standing_labels(k.labels, &k.looks, &looks);
    if layer_pics_mode {
        if k.at == 0 && !k.layer_pics.is_empty() {
            let mut reusable = k.layer_pics;
            #[cfg(test)]
            let mut layer_pic_recombined = false;
            let layer_pics = looks
                .iter()
                .map(|(key, now_look)| {
                    let now_look = now_look.as_ref()?;
                    let pos = reusable.iter().position(|lp| {
                        lp.key == *key
                            && match lp.look.change(now_look) {
                                Change::Same => true,
                                Change::Transparency => lp.opaque,
                                Change::Drawn => false,
                            }
                    })?;
                    let mut lp = reusable.swap_remove(pos);
                    if lp.look.change(now_look) == Change::Transparency {
                        #[cfg(test)]
                        {
                            layer_pic_recombined = true;
                        }
                        lp.look = now_look.clone();
                    }
                    Some(lp)
                })
                .collect();
            return Plan {
                start: 0,
                restored: Some(k.checkpoint),
                capture_at: None,
                recombine: None,
                alone_at: None,
                recombine_over: None,
                capture_over_from: None,
                layer_pics_mode: true,
                layer_pics,
                #[cfg(test)]
                layer_pic_recombined,
                same_view: true,
                labels,
                frame,
                looks,
            };
        }
        return Plan {
            start: 0,
            restored: None,
            capture_at: Some(0),
            recombine: None,
            alone_at: None,
            recombine_over: None,
            capture_over_from: None,
            layer_pics_mode: true,
            layer_pics: vec![None; looks.len()],
            #[cfg(test)]
            layer_pic_recombined: false,
            same_view: true,
            labels,
            frame,
            looks,
        };
    }
    let changed = first_change(&k.looks, &looks);
    let last = last_change(&k.looks, &looks);
    let (start, restored, capture_at, recombine, alone_at) = if k.at <= changed {
        let capture_at = (changed > k.at && changed < looks.len()).then_some(changed);
        let recombine = k.alone.filter(|_| matches!(change_at(&k.looks, &looks, k.at), Change::Same | Change::Transparency));
        let alone_at = alone_at(&looks, capture_at.unwrap_or(k.at), pixels);
        (k.at, Some(k.checkpoint), capture_at, recombine, alone_at)
    } else {
        let alone_at = alone_at(&looks, changed, pixels);
        (0, None, Some(changed), None, alone_at)
    };
    let recombine_over = k.over.filter(|o| {
        o.from >= over_from_ok && o.from > start && o.from < looks.len() && k.looks.len() == looks.len() && last.is_none_or(|l| l < o.from)
    });
    // Capture the layers above the last changed layer so repeated edits to a low or middle layer
    // skip redrawing everything above it.
    let target_over = last.and_then(|l| l.checked_add(1)).filter(|&from| {
        from < looks.len()
            && from >= over_from_ok
            && from > start
            && pixels.saturating_mul(2) <= MAX_PIXELS
            && recombine_over.as_ref().is_none_or(|o| o.from > from)
    });
    Plan {
        start,
        restored,
        capture_at,
        recombine,
        alone_at,
        recombine_over,
        capture_over_from: target_over,
        layer_pics_mode: false,
        layer_pics: Vec::new(),
        #[cfg(test)]
        layer_pic_recombined: false,
        same_view: true,
        labels,
        frame,
        looks,
    }
}

/// Keeps the picture a frame drawn by `plan` ends with: `captured` when it took one, else the one
/// it started from, with the layer over it alone (`alone`), the layers above it (`over`), or
/// per-layer pictures (`layer_pics`). `drawn` holds the label candidates of the layers the frame
/// worked them out for or took ([`Plan::take_labels`]), the others' are kept as they were. Called
/// only for a frame drawn to the end.
pub(crate) fn keep(
    plan: Plan,
    captured: Option<(usize, Checkpoint)>,
    alone: Option<(usize, Alone)>,
    over: Option<Over>,
    layer_pics: Vec<LayerPic>,
    drawn: LayerLabels,
) {
    let Plan { start, restored, recombine, recombine_over, labels: standing, frame, looks, .. } = plan;
    let Some((at, checkpoint)) = captured.or(restored.map(|c| (start, c))) else { return };
    let alone = match alone {
        Some((a, alone)) if a == at => Some(alone),
        _ => recombine.filter(|_| at == start),
    };
    let over = over.or(recombine_over).filter(|o| o.from > at && o.from < looks.len() && o.label_bytes() <= MAX_LABEL_BYTES);
    let mut bytes = over.as_ref().map_or(0, Over::label_bytes);
    let mut kept_layer_pics = Vec::new();
    if at == 0 {
        for lp in layer_pics {
            let b = lp.label_bytes();
            if bytes.saturating_add(b) <= MAX_LABEL_BYTES {
                bytes = bytes.saturating_add(b);
                kept_layer_pics.push(lp);
            }
        }
    }
    // Bottom first in drawing order, as many as fit within `MAX_LABEL_BYTES` (shared with `over`
    // and `layer_pics`).
    let mut given: LayerLabels = drawn.into_iter().chain(standing).collect();
    let mut labels: LayerLabels = Vec::new();
    for (key, _) in &looks {
        if let Some((i, b)) = given.iter().position(|(k, _)| k == key).and_then(|i| {
            let g = &given.get(i)?.1;
            let b = Gathered::bytes(&g.candidates, &g.obstacles);
            (bytes + b <= MAX_LABEL_BYTES).then_some((i, b))
        }) {
            bytes += b;
            labels.push(given.swap_remove(i));
        }
    }
    with_pictures(|kept| {
        kept.retain(|k| !k.frame.same(&frame));
        if kept.len() >= KEPT {
            kept.remove(0);
        }
        kept.push(Kept { frame, looks, labels, at, checkpoint, alone, over, layer_pics: kept_layer_pics });
        // The meshes within theirs: the older views go first, then this one.
        let mesh_budget = max_mesh_bytes();
        while Kept::total_mesh_bytes(kept) > mesh_budget {
            if kept.len() > 1 {
                kept.remove(0);
            } else {
                kept.clear();
            }
        }
        // Per-layer pictures within `MAX_LAYER_PIXELS`: older views' first, then this view's.
        while kept.iter().map(Kept::layer_pixels).sum::<u64>() > MAX_LAYER_PIXELS {
            let older = kept.len().saturating_sub(1);
            if let Some(k) = kept.iter_mut().take(older).find(|k| !k.layer_pics.is_empty()) {
                k.layer_pics.clear();
            } else if let Some(k) = kept.last_mut().filter(|k| !k.layer_pics.is_empty()) {
                k.layer_pics.clear();
            } else {
                break;
            }
        }
        // Within the budget: the older views' extra pictures go first, then the older views, then
        // this view's layer alone, its upper-run picture, and its per-layer pictures.
        while kept.iter().map(Kept::pixels).sum::<u64>() > MAX_PIXELS + KEPT as u64 * SPRITE_PIXELS + MAX_LAYER_PIXELS {
            let older = kept.len().saturating_sub(1);
            if let Some(k) = kept.iter_mut().take(older).find(|k| !k.layer_pics.is_empty()) {
                k.layer_pics.clear();
            } else if let Some(k) = kept.iter_mut().take(older).find(|k| k.alone.is_some()) {
                k.alone = None;
            } else if let Some(k) = kept.iter_mut().take(older).find(|k| k.over.is_some()) {
                k.over = None;
            } else if kept.len() > 1 {
                kept.remove(0);
            } else if let Some(k) = kept.first_mut().filter(|k| k.alone.is_some()) {
                k.alone = None;
            } else if let Some(k) = kept.first_mut().filter(|k| k.over.is_some()) {
                k.over = None;
            } else if let Some(k) = kept.first_mut().filter(|k| !k.layer_pics.is_empty()) {
                k.layer_pics.clear();
            } else {
                // A view whose picture and sprites alone are past the budget keeps nothing.
                kept.clear();
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value};
    use rustgis_map::{Basemap, Camera, Map, Renderer, Rgba};

    use super::*;
    use crate::render;

    /// A map of a grid of labelled squares under a layer of points, and a view of it.
    fn map() -> (Map, View, u32, u32) {
        // The installed fonts indexed now: another test indexing them partway would change every
        // frame's key (`Frame::fonts`), and the next frame would draw whole.
        crate::families::installed();
        let mut squares = Dataset::new("squares", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
        for i in 0..40 {
            let (x, y) = (f64::from(i % 8) * 0.01, f64::from(i / 8) * 0.01);
            let ring = vec![
                Coord::new(x, y),
                Coord::new(x + 0.008, y),
                Coord::new(x + 0.008, y + 0.008),
                Coord::new(x, y + 0.008),
                Coord::new(x, y),
            ];
            let pos = rustgis_geom::lonlat_to_merc;
            squares.push(Some(Geometry::Polygon(vec![vec![ring.into_iter().map(pos).collect()]])), vec![Value::Text(format!("S{i}"))]);
        }
        let mut points = Dataset::new("points", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        for i in 0..30 {
            let c = rustgis_geom::lonlat_to_merc(Coord::new(f64::from(i % 6) * 0.013, f64::from(i / 6) * 0.009));
            points.push(Some(Geometry::Point(c)), vec![Value::Text(format!("P{i}"))]);
        }
        let mut map = Map::new("Map");
        map.basemap = Basemap::Blank;
        map.graticule = false;
        let below = map.add_dataset(squares);
        let above = map.add_dataset(points);
        if let Some(l) = map.layer_mut(below) {
            l.labels.enabled = true;
            l.labels.default.field = "name".into();
        }
        let camera = Camera { center: rustgis_geom::lonlat_to_merc(Coord::new(0.04, 0.025)), res: 12.0, bearing: 0.0, pitch: 0.0 };
        (map, View { width: 200.0, height: 160.0, pixels_per_point: 1.0, camera, sky: false }, below, above)
    }

    /// Draws `map` twice: as it comes after the frames before it, and again from nothing. They
    /// must be the same frame; gives where the first started drawing its layers.
    fn draw(map: &mut Map, view: &View) -> Option<usize> {
        let kept = render(map, view).expect("drawn");
        let (started, recombined, recombined_over, reused_layers, reused) =
            (STARTED.get(), RECOMBINED.get(), RECOMBINED_OVER.get(), REUSED_LAYERS.get(), REUSED.take());
        let pictures = PICTURES.take();
        let fresh = render(map, view).expect("drawn");
        PICTURES.set(pictures);
        RECOMBINED.set(recombined);
        RECOMBINED_OVER.set(recombined_over);
        REUSED_LAYERS.set(reused_layers);
        REUSED.set(reused);
        assert!(kept.pixmap.data() == fresh.pixmap.data(), "a frame from a kept picture differs from one drawn whole");
        let texts = |r: &crate::Rendered| r.labels.iter().map(|l| (l.text.clone(), l.x.to_bits(), l.y.to_bits())).collect::<Vec<_>>();
        assert_eq!(texts(&kept), texts(&fresh), "its labels differ");
        started
    }

    #[test]
    fn scoped_tile_detail_does_not_reuse_an_unscoped_mosaic() {
        let (mut map, mut view, _, above) = map();
        map.set_projection(rustgis_map::Projection::Custom("EPSG:32638".into()));
        view.camera.center = map.to_map(Coord::new(45.0, 0.0)).unwrap();
        view.camera.res = 0.75;
        // Wider than the 2048-pixel mosaic cap, while keeping the regression small.
        view.width = 1100.0;
        view.height = 20.0;
        view.pixels_per_point = 2.0;
        crate::tiles::tests::serve();
        let mut tiles = rustgis_map::TileLayer::new("Detail", rustgis_map::TileKind::Raster, "https://mosaic-detail.test/{z}/{x}/{y}.png");
        tiles.max_zoom = 19;
        map.tiles.push(tiles);
        // Complete draws bypass frame checkpoints and load both source levels first.
        for display in [1.0, 2.0] {
            rustgis_tiles::template::with_display_scale(display, || {
                crate::render_complete(&mut map, &view).unwrap();
            });
        }
        let mut started = None;
        for drag in 0..50u8 {
            let before = rustgis_tiles::cache::generation();
            for step in 0..4u8 {
                let layer = map.layer_mut(above).unwrap();
                layer.renderer = Renderer::Single(rustgis_map::Symbol { fill: Rgba::rgb(drag, 40, 100 + step), ..layer.symbol(0) });
                started = draw(&mut map, &view);
            }
            if rustgis_tiles::cache::generation() == before {
                break;
            }
        }
        assert_eq!(started, Some(1), "could not establish an unscoped checkpoint while the tile cache was changing");
        let center = |map: &mut Map| {
            let output = render(map, &view).unwrap();
            let p = output.pixmap.pixel(1100, 20).unwrap();
            [p.red(), p.green(), p.blue()]
        };
        assert_eq!(center(&mut map), [220, 20, 20], "the capped local mosaic uses zoom 18");
        rustgis_tiles::template::with_display_scale(2.0, || {
            draw(&mut map, &view);
            assert_eq!(center(&mut map), [20, 20, 220], "the scoped draw must use zoom 19");
        });
    }

    #[test]
    fn a_frame_draws_from_its_first_changed_layer() {
        let (mut map, view, below, above) = map();
        assert_eq!(draw(&mut map, &view), Some(0), "the first frame draws everything");
        // Restyling the layer on top draws only it, the labels of the one below still placed.
        let restyle = |map: &mut Map, id: u32, rgb: (u8, u8, u8)| {
            if let Some(l) = map.layer_mut(id) {
                l.renderer = Renderer::Single(rustgis_map::Symbol { fill: Rgba::rgb(rgb.0, rgb.1, rgb.2), ..l.symbol(0) });
            }
        };
        // The first change after a new view starts from the picture under every layer, and keeps
        // one under the changed layer for the next.
        restyle(&mut map, above, (200, 30, 30));
        assert_eq!(draw(&mut map, &view), Some(0));
        restyle(&mut map, above, (30, 200, 30));
        assert_eq!(draw(&mut map, &view), Some(1), "each step of a drag draws from the picture under the layer");
        restyle(&mut map, above, (30, 30, 200));
        assert_eq!(draw(&mut map, &view), Some(1));
        // Nothing changed: still from the kept picture.
        assert_eq!(draw(&mut map, &view), Some(1));
        // The layer below changed: everything again.
        restyle(&mut map, below, (10, 10, 120));
        assert_eq!(draw(&mut map, &view), Some(0));
        if let Some(l) = map.layer_mut(below) {
            l.dataset.features.truncate_rows(20);
        }
        assert_eq!(draw(&mut map, &view), Some(0), "an edit to the rows draws the layer again");
        // Moving the view draws everything.
        let mut moved = view;
        moved.camera.center.x += 50.0;
        assert_eq!(draw(&mut map, &moved), Some(0));
    }

    #[test]
    fn a_layer_drawn_again_takes_its_label_candidates_while_it_looks_the_same() {
        let (mut map, view, below, above) = map();
        if let Some(l) = map.layer_mut(above) {
            l.labels.enabled = true;
            l.labels.default.field = "name".into();
        }
        let restyle = |map: &mut Map, id: u32, rgb: (u8, u8, u8)| {
            if let Some(l) = map.layer_mut(id) {
                l.renderer = Renderer::Single(rustgis_map::Symbol { fill: Rgba::rgb(rgb.0, rgb.1, rgb.2), ..l.symbol(0) });
            }
        };
        let reused = |map: &mut Map| {
            draw(map, &view);
            REUSED.take()
        };
        assert_eq!(reused(&mut map), Vec::<u32>::new(), "the first frame works them all out");
        // A view's first frame keeps none (another view's, as while panning, would have no use for
        // them); its second keeps them.
        assert!(PICTURES.with_borrow(|k| k.iter().all(|k| k.labels.is_empty())));
        assert_eq!(reused(&mut map), Vec::<u32>::new());
        assert!(PICTURES.with_borrow(|k| k.iter().any(|k| !k.labels.is_empty())));
        // The layer below restyled: the one above is drawn again over it, with its candidates.
        restyle(&mut map, below, (10, 10, 120));
        assert_eq!(reused(&mut map), vec![above]);
        // The layer above restyled: drawn from the picture under it, its candidates worked out.
        restyle(&mut map, above, (200, 30, 30));
        assert_eq!(reused(&mut map), vec![below], "the frame was drawn whole, the layer below again");
        restyle(&mut map, above, (30, 200, 30));
        assert_eq!(reused(&mut map), Vec::<u32>::new());
        // Those of the layer below, not drawn in that frame, were kept from the one before.
        restyle(&mut map, below, (120, 10, 10));
        assert_eq!(reused(&mut map), vec![above]);
        // Only its transparency changed: still its candidates, which take no transparency.
        if let Some(l) = map.layer_mut(above) {
            l.transparency = 40.0;
        }
        restyle(&mut map, below, (10, 120, 10));
        assert_eq!(reused(&mut map), vec![above]);
        // Labelled by another field, or a moved view: worked out again.
        if let Some(l) = map.layer_mut(above) {
            l.labels.default.field = "missing".into();
        }
        restyle(&mut map, below, (10, 10, 10));
        assert_eq!(reused(&mut map), Vec::<u32>::new());
        restyle(&mut map, below, (20, 20, 20));
        assert_eq!(reused(&mut map), vec![above]);
        let mut moved = view;
        moved.camera.center.x += 50.0;
        draw(&mut map, &moved);
        assert_eq!(REUSED.take(), Vec::<u32>::new(), "another view's");
    }

    #[test]
    fn a_see_through_layer_is_composited_again_at_its_new_transparency() {
        let (mut map, view, _, above) = map();
        let set = |map: &mut Map, t: f32| map.layer_mut(above).map(|l| l.transparency = t);
        set(&mut map, 20.0);
        assert_eq!(draw(&mut map, &view), Some(0));
        // The first change keeps the frame under the layer, and the layer alone.
        set(&mut map, 30.0);
        assert_eq!(draw(&mut map, &view), Some(0));
        assert!(!RECOMBINED.get());
        // Each further step of the drag composites that picture: the same frame as one drawn whole.
        for t in [40.0, 75.0, 5.0] {
            set(&mut map, t);
            assert_eq!(draw(&mut map, &view), Some(1));
            assert!(RECOMBINED.get(), "{t}");
        }
        // Nothing changed: composited again.
        assert_eq!(draw(&mut map, &view), Some(1));
        assert!(RECOMBINED.get());
        // Opaque, it is drawn straight onto the map, which composites nothing.
        set(&mut map, 0.0);
        draw(&mut map, &view);
        set(&mut map, 50.0);
        draw(&mut map, &view);
        // A colour drawn differently: the layer is drawn again, and kept alone again.
        if let Some(l) = map.layer_mut(above) {
            l.renderer = Renderer::Single(rustgis_map::Symbol { fill: Rgba::rgb(10, 200, 90), ..l.symbol(0) });
        }
        assert_eq!(draw(&mut map, &view), Some(1));
        assert!(!RECOMBINED.get());
        set(&mut map, 60.0);
        assert_eq!(draw(&mut map, &view), Some(1));
        assert!(RECOMBINED.get());
        // A selection is drawn over the composite: the layer isn't kept alone while it shows one.
        if let Some(l) = map.layer_mut(above) {
            l.selection = vec![0, 3];
        }
        draw(&mut map, &view);
        set(&mut map, 70.0);
        draw(&mut map, &view);
        assert!(!RECOMBINED.get(), "a layer showing a selection is drawn");
    }

    /// A layer drawn without its drop shadow, as the pictures the shadow needs couldn't be had,
    /// isn't kept so: once they can be, the next frame draws the layer again with its shadow
    /// (#3734).
    #[test]
    fn a_layer_drawn_without_its_shadow_is_not_kept_so() {
        let (mut map, view, squares, _) = map();
        let set = |map: &mut Map, t: f32| {
            map.layer_mut(squares).map(|l| {
                l.transparency = t;
                l.shadow = Some(rustgis_map::effects::DropShadow::default());
            })
        };
        crate::shadow::GRID_LIMIT.with(|l| l.set(Some(1)));
        for t in [20.0, 30.0] {
            set(&mut map, t);
            draw(&mut map, &view);
        }
        crate::shadow::GRID_LIMIT.with(|l| l.set(None));
        let said: Vec<_> = crate::approximations::take().into_iter().map(|n| (n.loss, n.text)).collect();
        let left_out = "squares: its drop shadow isn't drawn, as there isn't memory for the pictures it is cast with; a smaller export or view may draw it";
        assert_eq!(said, [(Some(rustgis_data::loss::LossCode::DroppedEffect), left_out.to_string())]);
        // Each frame drawn from a kept picture is checked against one drawn whole.
        set(&mut map, 40.0);
        draw(&mut map, &view);
        assert!(!RECOMBINED.get(), "the layer without its shadow was kept");
        set(&mut map, 50.0);
        draw(&mut map, &view);
        assert!(RECOMBINED.get(), "with its shadow, it is kept");
        // And the frame shows the shadow.
        let shadowed = render(&mut map, &view).expect("drawn");
        let mut plain = map.clone();
        if let Some(l) = plain.layer_mut(squares) {
            l.shadow = None;
        }
        assert!(shadowed.pixmap.data() != render(&mut plain, &view).expect("drawn").pixmap.data(), "no shadow drawn");
    }

    /// A heat map drawn without the shadow of its heat past the map's edge, as its grid over the
    /// pad couldn't be had, isn't kept so: the next frame draws it whole; once the grid fits, it
    /// is kept (#4047).
    #[test]
    fn heat_drawn_without_its_shadow_past_the_edge_is_not_kept_so() {
        use rustgis_map::effects::{Aggregation, DropShadow, HeatMap};
        let (mut map, view, _, _) = map();
        // Three points 15 pixels past the view's right edge, on its middle row.
        let mut heat = Dataset::new("heat", GeometryType::Point, Vec::new());
        for _ in 0..3 {
            heat.push(Some(Geometry::Point(Coord::new(0.04 + 115.0 * 12.0 / 111_319.49, 0.025))), Vec::new());
        }
        let points = map.add_dataset(heat);
        let set = |map: &mut Map, t: f32| {
            map.layer_mut(points).map(|l| {
                l.transparency = t;
                l.aggregation = Some(Aggregation { heat: Some(HeatMap::default()), ..Aggregation::bins(true, 24.0) });
                l.shadow = Some(DropShadow { dx: -40.0, dy: 0.0, blur: 0.0, ..DropShadow::default() });
            })
        };
        // Room for the pad's pixels, not for its heat grid's cells.
        crate::shadow::PAD_LIMIT.with(|l| l.set(Some(10_000)));
        for t in [20.0, 30.0] {
            set(&mut map, t);
            draw(&mut map, &view);
        }
        let said: Vec<_> = crate::approximations::take().into_iter().map(|n| (n.loss, n.text)).collect();
        let short = "heat: its heat just past the map's edge casts no drop shadow, as there isn't memory for it; a smaller export or view may draw it";
        assert!(said.iter().any(|s| *s == (Some(rustgis_data::loss::LossCode::DroppedEffect), short.to_string())), "{said:?}");
        set(&mut map, 40.0);
        draw(&mut map, &view);
        crate::shadow::PAD_LIMIT.with(|l| l.set(None));
        assert!(!RECOMBINED.get(), "the heat without its shadow past the edge was kept");
        crate::approximations::take();
        // With room for its grid, it is kept: a later frame is drawn from it.
        for t in [50.0, 60.0, 70.0] {
            set(&mut map, t);
            draw(&mut map, &view);
        }
        assert!(RECOMBINED.get(), "with room for its grid, it is kept");
    }

    /// A layer with a line whose marks weren't all drawn, past what a stroke draws, isn't kept
    /// so: a frame drawn from the kept layer wouldn't say it. With all its marks drawn, it is
    /// kept (#4079).
    #[test]
    fn a_layer_with_marks_left_out_is_not_kept_so() {
        use rustgis_map::{LineMarkers, LineStroke};
        let (mut map, view, _, _) = map();
        // 70 sweeps of 180 pixels across the view: 25,200 marks at a mark every half point.
        let at = |x: f64, y: f64| Coord::new(0.04 + x * 12.0 / 111_319.49, 0.025 + y * 12.0 / 111_319.49);
        let mut d = Dataset::new("marked", GeometryType::Polyline, Vec::new());
        d.push(
            Some(Geometry::Line(vec![(0..=70).map(|i| at(if i % 2 == 0 { -90.0 } else { 90.0 }, f64::from(i) * 2.0 - 70.0)).collect()])),
            Vec::new(),
        );
        let line = map.add_dataset(d);
        let set = |map: &mut Map, t: f32, interval: f32| {
            map.layer_mut(line).map(|l| {
                l.transparency = t;
                let markers = LineMarkers { size: 1.0, interval, ..LineMarkers::default() };
                l.line_strokes = vec![LineStroke {
                    color: Some(Rgba::rgb(200, 0, 0)),
                    width: Some(0.0),
                    markers: Some(markers),
                    ..LineStroke::default()
                }];
            })
        };
        for t in [20.0, 30.0, 40.0] {
            set(&mut map, t, 0.5);
            draw(&mut map, &view);
        }
        assert!(!RECOMBINED.get(), "the layer with marks left out was kept");
        let said: Vec<String> = crate::approximations::take().into_iter().map(|n| n.text).collect();
        let capped = "marked: 1 line(s) have more marks or arrows than are drawn, as a stroke draws at most 20,000 of them on a line (fewer arrows along huge curves), those past the map's edge for a drop shadow or outer glow included; zooming in, or a longer interval between marks placed at an interval, may draw them all";
        assert_eq!(said, vec![capped.to_string()]);
        for t in [50.0, 60.0, 70.0] {
            set(&mut map, t, 5.0);
            draw(&mut map, &view);
        }
        assert!(RECOMBINED.get(), "with all its marks drawn, it is kept");
        assert!(crate::approximations::take().is_empty());
    }

    /// A layer in symbol levels whose displaced points draw their marks a point at a time isn't
    /// kept so: a frame drawn from the kept layer wouldn't say it. With levels off, it is kept.
    #[test]
    fn displaced_marks_out_of_levels_are_not_kept_so() {
        use rustgis_map::effects::{Aggregation, Displacement};
        use rustgis_map::{LineMarkers, LineStroke};
        let (mut map, view, _, points) = map();
        let set = |map: &mut Map, t: f32, levels: bool| {
            map.layer_mut(points).map(|l| {
                l.transparency = t;
                let d = Displacement { distance: 2_000.0, ..Displacement::default() };
                l.aggregation = Some(Aggregation { displacement: Some(d), ..Aggregation::bins(true, 24.0) });
                let mark =
                    |size: f32| LineStroke { markers: Some(LineMarkers { size, ..LineMarkers::default() }), ..LineStroke::default() };
                l.line_strokes = vec![mark(8.0), mark(4.0)];
                l.stroke_levels = levels;
            })
        };
        for t in [20.0, 30.0, 40.0] {
            set(&mut map, t, true);
            draw(&mut map, &view);
        }
        assert!(!RECOMBINED.get(), "the layer with displaced marks out of levels was kept");
        let said: Vec<_> = crate::approximations::take().into_iter().map(|n| n.text).collect();
        assert!(said.iter().any(|t| t.contains("draw their marks a point at a time")), "{said:?}");
        for t in [50.0, 60.0, 70.0] {
            set(&mut map, t, false);
            draw(&mut map, &view);
        }
        assert!(RECOMBINED.get(), "with levels off, it is kept");
    }

    /// A layer at no opacity casts no drop shadow, so its picture isn't placed at another opacity:
    /// raised from none, it is drawn again with its shadow (#3734).
    #[test]
    fn a_shadowed_layer_raised_from_no_opacity_is_drawn_with_its_shadow() {
        let (mut map, view, squares, _) = map();
        let set = |map: &mut Map, t: f32| {
            map.layer_mut(squares).map(|l| {
                l.transparency = t;
                l.shadow = Some(rustgis_map::effects::DropShadow::default());
            })
        };
        for t in [100.0, 50.0, 100.0] {
            set(&mut map, t);
            // Each frame drawn from a kept picture is checked against one drawn whole.
            draw(&mut map, &view);
        }
    }

    #[test]
    fn a_layer_moved_in_the_list_draws_whole_though_its_drawing_order_holds() {
        let (mut map, view, below, above) = map();
        // Labels on both, which take their priority from the layers' places in the list; the
        // drawing order is held by the layers' depth priorities whatever the list says.
        for (id, priority) in [(below, 0), (above, 1)] {
            if let Some(l) = map.layer_mut(id) {
                l.labels.enabled = true;
                l.labels.default.field = "name".into();
                l.priority = priority;
            }
        }
        draw(&mut map, &view);
        // Changes to the layer on top keep the picture under it.
        for size in [9.0, 11.0] {
            if let Some(l) = map.layer_mut(above) {
                l.renderer = Renderer::Single(rustgis_map::Symbol { size, ..l.symbol(0) });
            }
            draw(&mut map, &view);
        }
        assert_eq!(draw(&mut map, &view), Some(1));
        map.layers.reverse();
        assert_eq!(draw(&mut map, &view), Some(0), "the labels below place differently");
        // A layer added to the end of the list, drawn on top by its depth priority, leaves the
        // others at their places, but the label priorities of all of them count the layers.
        for size in [9.0, 11.0] {
            if let Some(l) = map.layer_mut(above) {
                l.renderer = Renderer::Single(rustgis_map::Symbol { size, ..l.symbol(0) });
            }
            draw(&mut map, &view);
        }
        assert_eq!(draw(&mut map, &view), Some(1));
        let Some(mut added) = map.layer(above).cloned() else { panic!("the layer above") };
        added.id = 99;
        added.priority = 2;
        map.layers.push(added);
        assert_eq!(draw(&mut map, &view), Some(0), "the labels below rank differently");
    }

    #[test]
    fn a_view_of_3840_by_2160_keeps_its_layer_alone_beside_the_marker_sprites() {
        let (mut map, mut view, _, above) = map();
        (view.width, view.height) = (3840.0, 2160.0);
        // The layer dragged is of point markers, drawn from sprites.
        for t in [20.0, 30.0, 40.0] {
            if let Some(l) = map.layer_mut(above) {
                l.transparency = t;
            }
            draw(&mut map, &view);
        }
        assert!(RECOMBINED.get(), "the layer alone was kept");
    }

    /// `map()` over a raster read into memory, at the bottom: on the GPU a picture drawn on the
    /// CPU, the squares and points meshes over it.
    fn over_a_raster() -> (Map, View, u32, u32) {
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let (mut map, view, below, above) = map();
        let n = 32usize;
        let values: Vec<f32> = (0..n * n).map(|i| (i % n + i / n) as f32).collect();
        let gt = GeoTransform { origin_x: -0.1, origin_y: 0.15, pixel_width: 0.3 / n as f64, pixel_height: -0.25 / n as f64 };
        let r = Raster::new("r", n as u32, n as u32, vec![values], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").expect("a raster");
        map.add_raster("r", rustgis_map::RasterLayer::from_path(r, "r.tif"));
        // Added on top; moved to the bottom.
        let r = map.layers.remove(0);
        map.layers.push(r);
        (map, view, below, above)
    }

    /// A GPU scene's commands, the pictures' pixels, opacities and the meshes' data among them.
    fn commands(scene: &crate::gpu_scene::GpuScene) -> Vec<(&'static str, Vec<u8>)> {
        scene
            .cmds
            .iter()
            .map(|c| match c {
                DrawCmd::Image { pixmap, opacity } => ("image", [&opacity.to_bits().to_le_bytes()[..], pixmap.data()].concat()),
                DrawCmd::Mesh { vertices, indices, .. } => {
                    ("mesh", [bytemuck::cast_slice::<_, u8>(vertices.as_slice()), bytemuck::cast_slice(indices.as_slice())].concat())
                }
                DrawCmd::Points { instances, .. } => ("points", bytemuck::cast_slice(instances.as_slice()).to_vec()),
                _ => ("other", Vec::new()),
            })
            .collect()
    }

    /// The pictures of a GPU scene, by address.
    fn pictures(scene: &crate::gpu_scene::GpuScene) -> Vec<*const Pixmap> {
        scene
            .cmds
            .iter()
            .filter_map(|c| match c {
                DrawCmd::Image { pixmap, .. } => Some(std::sync::Arc::as_ptr(pixmap)),
                _ => None,
            })
            .collect()
    }

    /// [`draw`] for a GPU scene: it must be the same scene as one drawn from nothing, command for
    /// command. Gives where it started drawing its layers, and the scene.
    fn draw_gpu(map: &mut Map, view: &View) -> (Option<usize>, crate::gpu_scene::GpuScene) {
        let Some(crate::RenderOutput::Gpu(kept)) = crate::render_backend(map, view, Backend::Gpu) else { panic!("a GPU scene") };
        let (started, recombined) = (STARTED.get(), RECOMBINED.get());
        let pictures = PICTURES.take();
        let Some(crate::RenderOutput::Gpu(fresh)) = crate::render_backend(map, view, Backend::Gpu) else { panic!("a GPU scene") };
        PICTURES.set(pictures);
        RECOMBINED.set(recombined);
        let (k, f) = (commands(&kept), commands(&fresh));
        let shape = |c: &[(&'static str, Vec<u8>)]| {
            c.iter().map(|(n, d)| (*n, d.len(), d.iter().map(|b| u64::from(*b)).sum::<u64>())).collect::<Vec<_>>()
        };
        assert!(k == f, "a scene from a kept picture differs from one drawn whole: {:?} vs {:?}", shape(&k), shape(&f));
        let texts =
            |s: &crate::gpu_scene::GpuScene| s.labels.iter().map(|l| (l.text.clone(), l.x.to_bits(), l.y.to_bits())).collect::<Vec<_>>();
        assert_eq!(texts(&kept), texts(&fresh), "its labels differ");
        (started, kept)
    }

    #[test]
    fn a_gpu_scene_takes_the_pictures_under_its_first_changed_layer() {
        let (mut map, view, below, above) = over_a_raster();
        let (started, first) = draw_gpu(&mut map, &view);
        assert_eq!(started, Some(0));
        let images: Vec<bool> = first.cmds.iter().map(|c| matches!(c, DrawCmd::Image { .. })).collect();
        assert!(images.first() == Some(&true) && images.iter().skip(1).all(|i| !i), "the raster's picture, then meshes: {images:?}");
        let restyle = |map: &mut Map, id: u32, rgb: (u8, u8, u8)| {
            if let Some(l) = map.layer_mut(id) {
                l.renderer = Renderer::Single(rustgis_map::Symbol { fill: Rgba::rgb(rgb.0, rgb.1, rgb.2), ..l.symbol(0) });
            }
        };
        restyle(&mut map, above, (200, 30, 30));
        let (_, mut last) = draw_gpu(&mut map, &view);
        for rgb in [(30, 200, 30), (30, 30, 200)] {
            restyle(&mut map, above, rgb);
            let (started, scene) = draw_gpu(&mut map, &view);
            assert_eq!(started, Some(2), "from the picture under the points");
            assert_eq!(pictures(&scene), pictures(&last), "the raster's picture is the last scene's, its texture uploaded already");
            last = scene;
        }
        // The squares restyled: the first change under the kept picture draws everything again,
        // the next from under them, the raster's picture the last scene's.
        restyle(&mut map, below, (10, 10, 120));
        let (started, last) = draw_gpu(&mut map, &view);
        assert_eq!(started, Some(0));
        restyle(&mut map, below, (10, 120, 10));
        let (started, scene) = draw_gpu(&mut map, &view);
        assert_eq!(started, Some(1));
        assert_eq!(pictures(&scene), pictures(&last));
        // A CPU frame of the same view takes nothing of the GPU's, nor a GPU scene the CPU's.
        let _ = render(&mut map, &view);
        assert_eq!(STARTED.get(), Some(0));
        let _ = crate::render_backend(&mut map, &view, Backend::Gpu);
        assert!(
            PICTURES
                .with_borrow(|k| k.iter().any(|k| k.frame.backend == Backend::Gpu) && k.iter().any(|k| k.frame.backend == Backend::Cpu))
        );
        // The raster restyled: everything again, a new picture.
        if let Some(r) = map.layers.last_mut().and_then(|l| l.raster.as_mut()) {
            r.style.brightness += 10.0;
        }
        let (started, scene) = draw_gpu(&mut map, &view);
        assert_eq!(started, Some(0));
        assert_ne!(pictures(&scene), pictures(&last));
    }

    #[test]
    fn a_see_through_layer_on_the_gpu_is_placed_again_at_its_new_transparency() {
        let (mut map, view, below, above) = over_a_raster();
        let set = |map: &mut Map, t: f32| map.layer_mut(below).map(|l| l.transparency = t);
        let opacities = |s: &crate::gpu_scene::GpuScene| {
            s.cmds
                .iter()
                .filter_map(|c| match c {
                    DrawCmd::Image { opacity, .. } => Some((opacity * 100.0).round() as i32),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        set(&mut map, 20.0);
        let (_, scene) = draw_gpu(&mut map, &view);
        // The squares, see-through, are a picture of their own over the raster's, placed at their opacity.
        assert_eq!(opacities(&scene), vec![100, 80]);
        set(&mut map, 30.0);
        let (_, mut last) = draw_gpu(&mut map, &view);
        assert!(!RECOMBINED.get());
        for t in [40.0, 75.0, 5.0] {
            set(&mut map, t);
            let (started, scene) = draw_gpu(&mut map, &view);
            assert_eq!(started, Some(1));
            assert!(RECOMBINED.get(), "{t}");
            assert_eq!(pictures(&scene), pictures(&last), "the same pictures, the squares' not drawn again");
            assert_eq!(opacities(&scene), vec![100, 100 - t as i32]);
            last = scene;
        }
        // Restyled: drawn again, a new picture.
        if let Some(l) = map.layer_mut(below) {
            l.renderer = Renderer::Single(rustgis_map::Symbol { fill: Rgba::rgb(10, 200, 90), ..l.symbol(0) });
        }
        let (_, scene) = draw_gpu(&mut map, &view);
        assert!(!RECOMBINED.get());
        let (was, now) = (pictures(&last), pictures(&scene));
        assert!(was.first() == now.first() && was.get(1) != now.get(1), "the raster's kept, the squares' drawn again");
        // Blended, the layer is composited into the picture under it on the CPU, as before; its
        // transparency changed alone still composites the layer kept, not drawn again.
        if let Some(l) = map.layer_mut(below) {
            l.blend = rustgis_map::effects::Blend::Multiply;
        }
        for t in [50.0, 60.0, 70.0] {
            set(&mut map, t);
            let (_, scene) = draw_gpu(&mut map, &view);
            assert_eq!(opacities(&scene), vec![100], "one picture");
        }
        assert!(RECOMBINED.get());
        // Of normal blend under a blended layer, which blends with the picture under it: still
        // composited into it, so the blended layer sees what the see-through one drew.
        if let Some(l) = map.layer_mut(below) {
            l.blend = rustgis_map::effects::Blend::Normal;
        }
        if let Some(l) = map.layer_mut(above) {
            l.blend = rustgis_map::effects::Blend::Multiply;
        }
        let (_, scene) = draw_gpu(&mut map, &view);
        assert_eq!(opacities(&scene), vec![100], "the raster, the squares and the points in one picture");
    }

    #[test]
    fn two_tiles_with_the_same_name_and_repair_report_once_each_across_frames() {
        let (mut map, view, _, _) = map();
        crate::tiles::tests::serve();
        for (path, overlay) in [("repaired.json", false), ("other-repaired.json", true)] {
            let mut tile = rustgis_map::TileLayer::new("Rows", rustgis_map::TileKind::Raster, format!("https://tiles.test/{path}"));
            assert!(tile.id.is_empty());
            tile.overlay = overlay;
            map.tiles.push(tile);
        }
        crate::render_complete(&mut map, &view).expect("tiles loaded");
        let _ = crate::approximations::take();
        render(&mut map, &view).expect("first frame");
        render(&mut map, &view).expect("second frame");
        let repairs: Vec<_> = crate::approximations::take()
            .into_iter()
            .filter(|n| n.loss == Some(rustgis_data::loss::LossCode::ChangedRepaired))
            .map(|n| n.text)
            .collect();
        assert_eq!(repairs, ["Rows: source raster: took minzoom -5 as 0"; 2]);
    }

    #[test]
    fn a_kept_basemap_reports_the_same_source_repair_after_notices_are_taken() {
        let (mut map, view, _, above) = map();
        crate::tiles::tests::serve();
        map.tiles.push(rustgis_map::TileLayer::new("Fixed", rustgis_map::TileKind::Raster, "https://tiles.test/repaired.json"));
        map.tiles.push(rustgis_map::TileLayer::new("Clean", rustgis_map::TileKind::Raster, "https://tiles.test/red/{z}/{x}/{y}.png"));
        crate::render_complete(&mut map, &view).expect("tiles loaded");
        let repairs = || {
            crate::approximations::take()
                .into_iter()
                .filter(|n| n.loss == Some(rustgis_data::loss::LossCode::ChangedRepaired))
                .map(|n| n.text)
                .collect::<Vec<_>>()
        };
        let _ = repairs();
        PICTURES.with_borrow_mut(Vec::clear);
        render(&mut map, &view).expect("cold frame");
        let cold = repairs();
        assert_eq!(cold, ["Fixed: source raster: took minzoom -5 as 0"]);
        // Tiles arriving in another test invalidate the cache. Check an actual reuse.
        for step in 0..50u8 {
            let layer = map.layer_mut(above).unwrap();
            layer.renderer = Renderer::Single(rustgis_map::Symbol { fill: Rgba::rgb(step, 200, 30), ..layer.symbol(0) });
            render(&mut map, &view).expect("redrawn");
            let current = repairs();
            if STARTED.get() == Some(1) {
                assert_eq!(current, cold);
                return;
            }
        }
        panic!("no frame reused the basemap");
    }

    /// Drawing again gives no more of a tile layer whose server has none of its tiles in view, so a
    /// frame with one is kept: restyling a layer over it draws that layer, and the layer is still said.
    #[test]
    fn a_frame_with_a_tile_layer_without_a_tile_in_view_is_kept() {
        let (mut map, view, _, above) = map();
        crate::tiles::tests::serve();
        map.tiles.push(rustgis_map::TileLayer::new("Gone", rustgis_map::TileKind::Raster, "https://tiles.test/gone/kept/{z}/{x}/{y}.png"));
        crate::render_complete(&mut map, &view).expect("drawn");
        // Another test's tiles landing meanwhile rightly draw the frame whole: a drag they fell
        // in is done again.
        let mut started = None;
        for drag in 0..50u8 {
            let before = rustgis_tiles::cache::generation();
            for step in 0..4u8 {
                if let Some(l) = map.layer_mut(above) {
                    l.renderer = Renderer::Single(rustgis_map::Symbol { fill: Rgba::rgb(drag, 200, 30 + step), ..l.symbol(0) });
                }
                started = draw(&mut map, &view);
            }
            if rustgis_tiles::cache::generation() == before {
                break;
            }
        }
        assert_eq!(started, Some(1), "a drag draws from the picture under the layer");
        let r = render(&mut map, &view).expect("drawn");
        assert!(r.tile_errors.iter().any(|e| e.starts_with("Gone: none of the tiles in view")), "{:?}", r.tile_errors);
    }

    #[test]
    fn a_layer_with_no_look_draws_in_every_frame() {
        let (mut map, view, below, _) = map();
        if let Some(l) = map.layer_mut(below) {
            l.source = Some(Default::default());
        }
        draw(&mut map, &view);
        assert_eq!(draw(&mut map, &view), Some(0));
    }

    #[test]
    fn restyling_a_low_layer_reuses_the_upper_run_picture() {
        let (mut map, view, below, above) = map();
        if let Some(l) = map.layer_mut(above) {
            l.labels.enabled = true;
            l.labels.default.field = "name".into();
        }
        let restyle = |map: &mut Map, id: u32, rgb: (u8, u8, u8)| {
            if let Some(l) = map.layer_mut(id) {
                l.renderer = Renderer::Single(rustgis_map::Symbol { fill: Rgba::rgb(rgb.0, rgb.1, rgb.2), ..l.symbol(0) });
            }
        };
        // Initial frame captures at 0; first restyle of `below` captures `over` for `above`.
        assert_eq!(draw(&mut map, &view), Some(0));
        assert!(!RECOMBINED_OVER.get());
        restyle(&mut map, below, (200, 30, 30));
        assert_eq!(draw(&mut map, &view), Some(0));
        assert!(!RECOMBINED_OVER.get());
        // Subsequent restyles of `below` composite `over` without redrawing `above`.
        for rgb in [(30, 200, 30), (30, 30, 200)] {
            restyle(&mut map, below, rgb);
            let kept = render(&mut map, &view).expect("drawn");
            assert_eq!(STARTED.get(), Some(0));
            assert!(RECOMBINED_OVER.get(), "upper layers should be composited from the cached over picture");
            let pictures = PICTURES.take();
            let fresh = render(&mut map, &view).expect("drawn");
            PICTURES.set(pictures);
            let max_diff = kept.pixmap.data().iter().zip(fresh.pixmap.data()).map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(0);
            assert!(max_diff <= 1, "upper-run composite differed by {max_diff} (> 1 LSB)");
            let texts = |r: &crate::Rendered| r.labels.iter().map(|l| (l.text.clone(), l.x.to_bits(), l.y.to_bits())).collect::<Vec<_>>();
            assert_eq!(texts(&kept), texts(&fresh), "labels must match cold render");
        }
        // Restyling `above` invalidates `over`.
        restyle(&mut map, above, (240, 200, 10));
        let _ = render(&mut map, &view).expect("drawn");
        assert!(!RECOMBINED_OVER.get(), "changing an upper layer must invalidate the over picture");
    }

    #[test]
    fn non_normal_blend_in_upper_layer_skips_over_picture() {
        let (mut map, view, below, above) = map();
        if let Some(l) = map.layer_mut(above) {
            l.blend = rustgis_map::effects::Blend::Multiply;
        }
        let restyle = |map: &mut Map, rgb: (u8, u8, u8)| {
            if let Some(l) = map.layer_mut(below) {
                l.renderer = Renderer::Single(rustgis_map::Symbol { fill: Rgba::rgb(rgb.0, rgb.1, rgb.2), ..l.symbol(0) });
            }
        };
        assert_eq!(draw(&mut map, &view), Some(0));
        restyle(&mut map, (200, 30, 30));
        assert_eq!(draw(&mut map, &view), Some(0));
        assert!(!RECOMBINED_OVER.get());
        restyle(&mut map, (30, 200, 30));
        assert_eq!(draw(&mut map, &view), Some(0));
        assert!(!RECOMBINED_OVER.get(), "a non-normal blend above cannot be composited via SourceOver");
    }

    #[test]
    fn gpu_mesh_budget_deduplicates_shared_buffers() {
        use crate::gpu_scene::MeshVertex;
        let (mut map, view, _, _) = map();
        let _ = crate::render_backend(&mut map, &view, Backend::Gpu);
        // Two views sharing the same vertex and index buffers count those buffers once.
        let vertices =
            std::sync::Arc::new(vec![
                MeshVertex { position: [0.0, 0.0], normal: [0.0, 0.0], color: [0.0; 4], stroke_px: 0.0, _pad: 0.0 };
                128
            ]);
        let indices = std::sync::Arc::new(vec![0u32; 256]);
        let expected = vertices.capacity() * std::mem::size_of::<MeshVertex>() + indices.capacity() * std::mem::size_of::<u32>();
        let make_cmd = || DrawCmd::Mesh {
            vertices: std::sync::Arc::clone(&vertices),
            indices: std::sync::Arc::clone(&indices),
            origin: [0.0, 0.0],
            square: None,
        };
        let make_kept = |frame: Frame| Kept {
            frame,
            looks: Vec::new(),
            labels: Vec::new(),
            at: 0,
            checkpoint: Checkpoint {
                pixels: None,
                gpu: GpuPart::of(&[make_cmd()], 0, crate::Runs::default(), 128),
                sprites: Default::default(),
                bursts: 0.0,
                taken: web_time::Instant::now(),
                candidates: Vec::new(),
                obstacles: Vec::new(),
                fixed: Vec::new(),
                tiles: TileOutput::default(),
            },
            alone: None,
            over: None,
            layer_pics: Vec::new(),
        };
        let frame = PICTURES.with_borrow(|k| k.first().expect("a kept frame").frame.clone());
        let pair = [make_kept(frame.clone()), make_kept(frame)];
        assert_eq!(Kept::total_mesh_bytes(&pair), expected);
    }

    #[test]
    fn three_layer_map_reuses_per_layer_pictures_on_first_top_and_bottom_edits() {
        let (mut map, view, below, above) = map();
        // Add a third layer so the stack qualifies for per-layer CPU caching.
        let mut mid = Dataset::new("mid", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        for i in 0..20 {
            let c = rustgis_geom::lonlat_to_merc(Coord::new(f64::from(i % 5) * 0.015 + 0.004, f64::from(i / 5) * 0.012 + 0.003));
            mid.push(Some(Geometry::Point(c)), vec![Value::Text(format!("M{i}"))]);
        }
        let middle = map.add_dataset(mid);
        if let Some(l) = map.layer_mut(middle) {
            l.labels.enabled = true;
            l.labels.default.field = "name".into();
        }
        // Order: below (0), middle (1), above (2).
        map.layers.swap(1, 2);

        let restyle = |map: &mut Map, id: u32, rgb: (u8, u8, u8)| {
            if let Some(l) = map.layer_mut(id) {
                l.renderer = Renderer::Single(rustgis_map::Symbol { fill: Rgba::rgb(rgb.0, rgb.1, rgb.2), ..l.symbol(0) });
            }
        };

        // Initial cold draw populates per-layer pictures for all 3 layers.
        assert_eq!(draw(&mut map, &view), Some(0));
        assert_eq!(REUSED_LAYERS.get(), 0);

        // Very first edit to the top layer reuses the 2 unchanged layers immediately.
        restyle(&mut map, above, (200, 30, 30));
        assert_eq!(draw(&mut map, &view), Some(0));
        assert_eq!(REUSED_LAYERS.get(), 2, "first top restyle reuses both lower layer pictures");

        // Very first edit to the bottom layer reuses the 2 unchanged upper layers immediately.
        restyle(&mut map, below, (30, 180, 60));
        assert_eq!(draw(&mut map, &view), Some(0));
        assert_eq!(REUSED_LAYERS.get(), 2, "first bottom restyle reuses both upper layer pictures");

        // Toggling visibility of the middle layer also reuses the 2 unchanged layers.
        if let Some(l) = map.layer_mut(middle) {
            l.visible = false;
        }
        assert_eq!(draw(&mut map, &view), Some(0));
        assert_eq!(REUSED_LAYERS.get(), 2, "visibility toggle reuses unchanged layer pictures");
    }

    #[test]
    fn non_normal_blend_falls_back_from_per_layer_pictures() {
        let (mut map, view, below, above) = map();
        let mut mid = Dataset::new("mid", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        mid.push(Some(Geometry::Point(rustgis_geom::lonlat_to_merc(Coord::new(0.02, 0.02)))), vec![Value::Text("M0".into())]);
        let _middle = map.add_dataset(mid);
        if let Some(l) = map.layer_mut(above) {
            l.blend = rustgis_map::effects::Blend::Multiply;
        }
        assert_eq!(draw(&mut map, &view), Some(0));
        assert_eq!(REUSED_LAYERS.get(), 0);
        if let Some(l) = map.layer_mut(below) {
            l.renderer = Renderer::Single(rustgis_map::Symbol { fill: Rgba::rgb(200, 50, 50), ..l.symbol(0) });
        }
        assert_eq!(draw(&mut map, &view), Some(0));
        assert_eq!(REUSED_LAYERS.get(), 0, "non-normal blend must disable per-layer SourceOver cache");
    }

    #[test]
    fn swiped_layer_is_not_cached_unmasked_on_three_layer_map() {
        let (mut map, view, below, above) = map();
        let mut mid = Dataset::new("mid_pts", GeometryType::Point, Vec::new());
        mid.push(Some(Geometry::Point(rustgis_geom::lonlat_to_merc(Coord::new(0.02, 0.02)))), Vec::new());
        let _mid_id = map.add_dataset(mid);
        // Masked/swiped maps bypass `frame_cache` via `keeps_pictures`, and `draw` verifies pixel parity.
        let unswiped = render(&mut map, &view).expect("unswiped");
        map.swipe = Some((below, 0.5));
        draw(&mut map, &view);
        assert_eq!(REUSED_LAYERS.get(), 0);
        let swiped = render(&mut map, &view).expect("swiped");
        assert_ne!(swiped.pixmap.data(), unswiped.pixmap.data());
        if let Some(l) = map.layer_mut(above) {
            l.renderer = Renderer::Single(rustgis_map::Symbol { fill: Rgba::rgb(200, 40, 40), ..l.symbol(0) });
        }
        draw(&mut map, &view);
        assert_eq!(REUSED_LAYERS.get(), 0, "swiped map must not reuse unmasked layer pictures");
    }

    #[test]
    fn direct_drawn_transparency_change_matches_cold_draw() {
        let (mut map, view, _below, _above) = map();
        let mut mid = Dataset::new("mid_polys", GeometryType::Polygon, Vec::new());
        let p = |x0, y0, x1, y1| {
            let a = rustgis_geom::lonlat_to_merc(Coord::new(x0, y0));
            let b = rustgis_geom::lonlat_to_merc(Coord::new(x1, y0));
            let c = rustgis_geom::lonlat_to_merc(Coord::new(x1, y1));
            let d = rustgis_geom::lonlat_to_merc(Coord::new(x0, y1));
            Geometry::Polygon(vec![vec![vec![a, b, c, d, a]]])
        };
        // Two overlapping polygons on the same direct-drawn layer: cold draw at 0.5 alpha
        // composites each polygon separately (0.75 where they overlap), not as a flattened layer.
        mid.push(Some(p(-0.04, -0.04, 0.02, 0.04)), Vec::new());
        mid.push(Some(p(-0.02, -0.04, 0.04, 0.04)), Vec::new());
        let mid_id = map.add_dataset(mid);
        if let Some(l) = map.layer_mut(mid_id) {
            l.renderer = Renderer::Single(rustgis_map::Symbol { fill: Rgba::rgb(200, 40, 40), ..l.symbol(0) });
        }
        assert_eq!(draw(&mut map, &view), Some(0));
        if let Some(l) = map.layer_mut(mid_id) {
            l.transparency = 0.5;
        }
        // `draw` asserts exact pixel parity against a cold render.
        assert_eq!(draw(&mut map, &view), Some(0));
        assert_eq!(REUSED_LAYERS.get(), 2, "only the two unchanged layers are reused; direct-drawn transparency redraws");
    }

    /// A layer made wholly transparent and shown again, by its transparency or a group's, draws
    /// at once from a kept frame as from nothing, on the CPU (its picture kept apart) and on the
    /// GPU: no picture kept while it showed nothing stands in for it.
    #[test]
    fn a_layer_shown_again_from_none_is_drawn_at_once() {
        let (map, view, below, above) = over_a_raster();
        let raster = map.layers.last().map(|l| l.id).expect("the raster");
        for id in [raster, below, above] {
            for grouped in [false, true] {
                for gpu in [false, true] {
                    let mut map = map.clone();
                    PICTURES.take();
                    for transparency in [0.0, 100.0, 50.0, 100.0, 0.0] {
                        map.groups.clear();
                        let own = if grouped {
                            let mut g = rustgis_map::LayerGroup::new("g");
                            g.children = vec![id];
                            g.transparency = transparency;
                            map.groups.push(g);
                            0.0
                        } else {
                            transparency
                        };
                        if let Some(l) = map.layer_mut(id) {
                            l.transparency = own;
                        }
                        if gpu {
                            draw_gpu(&mut map, &view);
                        } else {
                            draw(&mut map, &view);
                        }
                    }
                }
            }
        }
    }
}
