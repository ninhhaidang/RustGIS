//! The map's web tile layers, drawn over the basemap, each at its place among the map's layers
//! (see `Map::stack`).
//!
//! On the flat Web Mercator map tiles draw straight into the map. In any other projection, and
//! on the globe, they draw into a Web Mercator mosaic of the area in view, which is then warped
//! into place pixel by pixel.

use std::sync::Arc;

use rustgis_geom::{Coord, Extent, MAX_LAT, lonlat_to_merc};
use rustgis_map::effects::Blend;
use rustgis_map::layout::TextAlign;
use rustgis_map::projection::Flat;
use rustgis_map::{Camera, Map, Rgba, TileKind, TileLayer};
use rustgis_tiles::{Frame, Kind, Spec};
use tiny_skia::{Pixmap, PixmapPaint};

use crate::gpu_scene::{DrawCmd, MeshTile, TileQuad};
use crate::raster::Place;
use crate::{PlacedIcon, PlacedLabel, View};

/// The largest side of the mosaic warped onto the globe or another projection.
const MOSAIC: f64 = 2048.0;

/// What drawing the tile layers found.
#[derive(Clone, Default)]
pub(crate) struct TileOutput {
    pub labels: Vec<(PlacedLabel, f64)>,
    pub attribution: Vec<String>,
    pub pending: bool,
    pub errors: Vec<String>,
    /// Source repairs by map tile index, kept with the pixels for cached frames.
    pub repairs: Vec<(usize, String)>,
    /// Layers whose server has none of their tiles in view: said with the errors, but drawing
    /// again gives no more, so a frame with one is kept as any other (see `frame_cache`).
    pub absent: Vec<String>,
    /// Raster layers read in place drawn from less than the view needs (a coarser level, tiles
    /// they couldn't read), by id, each with its error (also in `errors`): shown; an export refuses them.
    pub partial: Vec<(u32, String)>,
    /// Raster layers read in place whose tiles are still on their way, by id.
    pub pending_in_place: Vec<u32>,
    /// Tile layers whose elevation tiles in view drew nothing (hillshade, color relief), by map
    /// tile index and name: said as approximations ([`crate::approximations::elevation_gaps`]),
    /// not errors.
    pub elevation: Vec<(usize, String, rustgis_tiles::ElevationGaps)>,
}

impl TileOutput {
    /// Its labels and their icons in a layer's tone (#5200), as the pixels beneath them are: each
    /// by the `share` of 255 the tone has at its anchor.
    pub fn tone(&mut self, tone: crate::post::Adjust, share: impl Fn(&PlacedLabel) -> u8) {
        // Labels share their icons: each picture is toned once for a share.
        let mut icons: std::collections::HashMap<(*const tiny_skia::Pixmap, u8), Arc<tiny_skia::Pixmap>> = std::collections::HashMap::new();
        for (l, _) in &mut self.labels {
            let share = share(l);
            l.color = tone.color(l.color, share);
            l.halo = l.halo.map(|h| tone.color(h, share));
            if let Some(icon) = &mut l.icon {
                let toned = icons.entry((Arc::as_ptr(&icon.image), share)).or_insert_with(|| {
                    let mut own = tiny_skia::Pixmap::clone(&icon.image);
                    tone.pixels(&mut own, |_| share);
                    Arc::new(own)
                });
                icon.image = Arc::clone(toned);
            }
        }
    }

    /// Adds what another draw of tile layers gave (those at another place in the drawing order).
    pub fn add(&mut self, o: TileOutput) {
        self.labels.extend(o.labels);
        for a in o.attribution {
            if !self.attribution.contains(&a) {
                self.attribution.push(a);
            }
        }
        self.pending |= o.pending;
        self.errors.extend(o.errors);
        self.repairs.extend(o.repairs);
        self.absent.extend(o.absent);
        self.elevation.extend(o.elevation);
    }
}

/// A tile style's label as the map places it (in its logical points), with its priority:
/// sized, wrapped and anchored as MapLibre lays it out. `None` when it has nothing to show.
pub(crate) fn tile_label(l: rustgis_tiles::Label) -> Option<(PlacedLabel, f64)> {
    // Styles often label in two scripts ("Syria\nسوريا"): only the lines the font can
    // draw are kept, so a name never shows as boxes, and a label left with neither text
    // nor an icon is left out.
    let lines: Vec<&str> = l
        .text
        .lines()
        .map(str::trim)
        .filter(|s| {
            if s.is_empty() {
                return false;
            }
            let covered = crate::text::covers(s, l.bold);
            if !covered {
                crate::approximations::missing_label_line();
                crate::approximations::missing_glyphs(
                    s.chars().filter(|c| !c.is_whitespace() && !crate::text::covers(&c.to_string(), l.bold)),
                );
            }
            covered
        })
        .collect();
    if lines.is_empty() && l.icon.is_none() {
        return None;
    }
    // text-size is in CSS pixels, the map's logical points; a label's size is in type
    // points (its font is 1.33 × that many pixels tall).
    let size = l.size / 1.33;
    // Letter spacing in points, as a text graphic's.
    let spacing = l.letter_spacing * size;
    // Wrapped at spaces to text-max-width (in ems) as MapLibre wraps a point's label,
    // its own line breaks kept.
    let max_w = l.max_width * l.size;
    let text = if max_w > 0.0 {
        lines.iter().flat_map(|line| crate::text::wrap(line, size, l.bold, spacing, max_w)).collect::<Vec<_>>().join("\n")
    } else {
        lines.join(" ")
    };
    // The text sits against the point as the style anchors and offsets it (beside its
    // icon, for instance); without either it is centred on the point. Across, it is
    // placed by the edge it is anchored at, so each renderer lines it up with its own
    // measure of the width.
    let (th, em) = (crate::text::block_height(&text, size), l.size);
    let x = l.x + l.offset[0] * em;
    let y = l.y + l.anchor[1] * th + l.offset[1] * em;
    let icon =
        l.icon.map(|i| PlacedIcon { image: i.image, x: l.x + i.dx, y: l.y + i.dy, w: i.width, h: i.height, angle: i.angle, alpha: 1.0 });
    let line_align = match l.justify {
        j if j < -0.25 => TextAlign::Left,
        j if j > 0.25 => TextAlign::Right,
        _ => TextAlign::Center,
    };
    Some((
        PlacedLabel {
            text,
            x,
            y,
            size,
            color: Rgba(l.color),
            halo: l.halo.map(Rgba),
            halo_width: None,
            bold: l.bold,
            icon,
            align: -l.anchor[0],
            framed: false,
            italic: l.italic,
            spacing,
            font: None,
            line_align,
            angle: l.angle,
            collide: l.collide,
            glyphs: Vec::new(),
            background: None,
        },
        l.priority,
    ))
}

/// A colour with its alpha times `k`.
fn faded(c: Rgba, k: f32) -> Rgba {
    Rgba([c.0[0], c.0[1], c.0[2], (f32::from(c.0[3]) * k).round() as u8])
}

/// A tile layer's label at the layer's opacity: its text, halo and icon fainter by it.
fn fade(mut l: PlacedLabel, opacity: f32) -> PlacedLabel {
    if !opacity.is_finite() || opacity >= 1.0 {
        return l;
    }
    let k = opacity.max(0.0);
    l.color = faded(l.color, k);
    l.halo = l.halo.map(|c| faded(c, k));
    if let Some(i) = &mut l.icon {
        i.alpha *= k;
    }
    l
}

/// The address `t` is fetched from: wrapped for an anonymous read when the layer or the date shown takes one,
/// while keeping `t.url` itself clean for display and saving.
fn fetch_url(t: &TileLayer) -> String {
    if t.reads_anonymously(&t.url) { rustgis_tiles::s3::anonymous_once(&t.url) } else { t.url.clone() }
}

/// How the tiles crate sees a tile layer.
pub fn spec(t: &TileLayer) -> Spec {
    Spec {
        kind: match t.kind {
            TileKind::Raster => Kind::Raster,
            TileKind::Vector => Kind::Vector,
            TileKind::Style => Kind::Style,
            TileKind::PmTiles => Kind::PmTiles,
            TileKind::MbTiles => Kind::MbTiles,
            TileKind::Cog => Kind::Cog,
        },
        url: fetch_url(t),
        subdomains: t.subdomains.clone(),
        min_zoom: t.min_zoom,
        max_zoom: t.max_zoom,
        tile_size: t.tile_size,
        tms: t.tms,
        attribution: t.attribution.clone(),
        layers: t.layers.clone(),
        style_layers: t.style_layers.clone(),
        hidden_layers: t.hidden_layers.clone(),
        nearest: t.resampling == rustgis_map::raster::Resampling::Nearest,
    }
}

/// A vector PMTiles or MBTiles archive's source layers (`vector_layers`), each once in its
/// order, as [`source_layers::of_metadata`](rustgis_data::source_layers::of_metadata) keeps
/// them. `None` for other tile layers, and while the archive's header is on its way.
pub fn source_layers(t: &TileLayer) -> Option<Vec<String>> {
    let _guard = t.open_guard.enter();
    let kind = match t.kind {
        TileKind::PmTiles => Kind::PmTiles,
        TileKind::MbTiles => Kind::MbTiles,
        _ => return None,
    };
    rustgis_tiles::source::source_layers(kind, &fetch_url(t))
}

/// Non-blocking fetch error recorded when every recent visible fetch of `t` failed (#4086).
pub fn fetch_error(t: &TileLayer) -> Option<String> {
    rustgis_tiles::fetch_error(&spec(t))
}

/// The zoom range, and the tile size of picture tiles, of the source `t`'s address resolves to
/// ([`rustgis_tiles::source::range`]), read as drawing it reads it.
pub fn source_range(t: &TileLayer) -> Option<(u8, u8, Option<u32>)> {
    let _guard = t.open_guard.enter();
    rustgis_tiles::source::range(&spec(t))
}

/// Attribution known for a tile layer without starting network fetches or waiting on disk I/O.
pub(crate) fn known_attributions(t: &TileLayer) -> rustgis_tiles::source::KnownAttribution {
    let _guard = t.open_guard.enter();
    rustgis_tiles::source::known_attribution(&spec(t))
}

/// Whether a tile layer draws pictures (`Some(true)`) rather than vector shapes (`Some(false)`):
/// raster tiles and a cloud-optimised GeoTIFF do, vector tiles and a style don't, and an archive
/// is known once its header is read (`None` until then; its error when it can't be).
pub fn draws_pictures(t: &TileLayer) -> Result<Option<bool>, String> {
    let _guard = t.open_guard.enter();
    let archive = |kind| rustgis_tiles::source::archive_holds_vectors(kind, &fetch_url(t)).map(|v| v.map(|vectors| !vectors));
    match t.kind {
        TileKind::Raster | TileKind::Cog => Ok(Some(true)),
        TileKind::Vector | TileKind::Style => Ok(Some(false)),
        TileKind::PmTiles => archive(Kind::PmTiles),
        TileKind::MbTiles => archive(Kind::MbTiles),
    }
}

/// Whether a tile layer can draw labels of its own (#4607): a style, vector tiles or an archive of
/// vector tiles whose resolved style has a shown symbol layer drawing from one of its sources (the
/// built-in style's place names, a style's or the layer's own), or is still loading, as is an
/// archive whose header is on its way. Not raster tiles, a GeoTIFF, a raster archive, vector tiles
/// drawn in shapes alone (the named layers' colours, own style layers without a symbol layer), a
/// style of pictures alone (a satellite basemap's), or one that can't be read (it draws nothing).
/// The style is asked for, which starts loading it, as the layer's tiles are drawn: under the open
/// guard the layer kept (#4005). A symbol layer counts only when its source exists in the style
/// and can draw from it (for vector sources, with a `source-layer`).
pub fn draws_labels(t: &TileLayer) -> bool {
    let _guard = t.open_guard.enter();
    match t.kind {
        TileKind::Raster | TileKind::Cog => return false,
        TileKind::PmTiles | TileKind::MbTiles => match draws_pictures(t) {
            Ok(Some(true)) | Err(_) => return false,
            Ok(None) => return true,
            Ok(Some(false)) => {}
        },
        TileKind::Vector | TileKind::Style => {}
    }
    match rustgis_tiles::source::resolve(&spec(t)) {
        rustgis_tiles::source::Resolve::Ready(r) => r.draws_labels(),
        rustgis_tiles::source::Resolve::Pending => true,
        rustgis_tiles::source::Resolve::Failed(_) => false,
    }
}

/// The tile layers of `map` (runtime identity and name), seen with `camera`, whose labels a label
/// lock hides: drawn and able to draw labels of their own ([`draws_labels`]: not a style of pictures
/// alone, raster tiles or an archive that can't be read). None unless the map is a flat Web Mercator
/// one, the only one whose tiles are drawn with their labels (the globe and other projections draw
/// them as a mosaic without); none tilted (a tilted view of a map with tile layers is drawn by
/// `render_tilted`, which places every label afresh with the lock taken out, tile labels too); and
/// none at opacity 0 (not drawn).
pub fn labelled_tile_layers(map: &Map, camera: &Camera) -> Vec<(u64, String)> {
    if map.projection.is_globe() || !matches!(map.flat(), Flat::Mercator) || rustgis_map::camera::normalize_pitch(camera.pitch) != 0.0 {
        return Vec::new();
    }
    map.tiles.iter().filter(|t| t.draws() && t.opacity > 0.0 && draws_labels(t)).map(|t| (t.instance_id(), t.name.clone())).collect()
}

/// Where a MapLibre style layer's root properties place the map; `Ok(None)` while the style is
/// still loading (asking starts loading it). Other tile layers have no view of their own.
pub fn style_view(t: &TileLayer) -> Result<Option<rustgis_tiles::style::StyleView>, String> {
    let _guard = t.open_guard.enter();
    if t.kind != TileKind::Style {
        return Ok(Some(Default::default()));
    }
    match rustgis_tiles::source::resolve(&spec(t)) {
        rustgis_tiles::source::Resolve::Ready(r) => Ok(Some(r.style.view)),
        rustgis_tiles::source::Resolve::Pending => Ok(None),
        rustgis_tiles::source::Resolve::Failed(e) => Err(e),
    }
}

/// A tile last drawn as a mesh: its mesh held weakly (the mesh cache decides how long it
/// stays), where it is and the square it was drawn in, and its level.
type LastTile = (std::sync::Weak<crate::tile_mesh::TileMesh>, [f64; 2], [f32; 4], u8);

/// The tiles of each style last drawn as meshes (by the resolved style's address), which stand in
/// for tiles whose meshes are still to be made. Any map's do: a mesh is the same wherever it is
/// drawn, and only its square's part of it is.
type Last = std::collections::HashMap<usize, (std::sync::Weak<rustgis_tiles::source::Resolved>, Vec<LastTile>)>;
static LAST: std::sync::OnceLock<std::sync::Mutex<Last>> = std::sync::OnceLock::new();

/// The meshes of `v`'s tiles, and whether a sprite they use is on its way. A map
/// drawn for the screen at a pace (see `rustgis_tiles::Pace`) makes those missing a frame's worth
/// at a time, nearest `centre` first, the tiles drawn last standing in for the rest meanwhile,
/// clipped to their squares.
fn mesh_tiles(v: &rustgis_tiles::shapes::VectorTiles, centre: [f64; 2]) -> (Vec<MeshTile>, bool) {
    let pace = rustgis_tiles::pace();
    let (meshes, mut waiting) = crate::tile_mesh::meshes(&v.style, &v.source, &v.tiles, v.level, pace.map(|(_, until)| (until, centre)));
    let lock = || LAST.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    let key = std::sync::Arc::as_ptr(&v.style) as usize;
    let last: Vec<MeshTile> = lock()
        .get(&key)
        // The same style still, not a new one at a freed address.
        .filter(|(s, _)| s.upgrade().is_some_and(|s| std::sync::Arc::ptr_eq(&s, &v.style)))
        .map(|(_, t)| {
            t.iter()
                .filter_map(|(m, origin, clip, level)| Some(MeshTile { mesh: m.upgrade()?, origin: *origin, clip: *clip, level: *level }))
                .collect()
        })
        .unwrap_or_default();
    let (mut stood_in, mut tiles) = (Vec::new(), Vec::new());
    for (d, m) in v.tiles.iter().zip(meshes) {
        let o = [d.at.min_x, d.at.max_y];
        match m {
            Some(mesh) => {
                waiting |= mesh.waiting;
                if !mesh.indices.is_empty() {
                    let c = &d.clip;
                    let clip = [(c.min_x - o[0]) as f32, (c.min_y - o[1]) as f32, (c.max_x - o[0]) as f32, (c.max_y - o[1]) as f32];
                    tiles.push(MeshTile { mesh, origin: o, clip, level: v.level });
                }
            }
            None if matches!(&*d.payload, rustgis_tiles::cache::Payload::Vector(_)) => {
                // Still to be made: what was drawn over its square last stands in.
                let before = stood_in.len();
                let s = &d.clip;
                for t in &last {
                    let c = [
                        (t.origin[0] + f64::from(t.clip[0])).max(s.min_x),
                        (t.origin[1] + f64::from(t.clip[1])).max(s.min_y),
                        (t.origin[0] + f64::from(t.clip[2])).min(s.max_x),
                        (t.origin[1] + f64::from(t.clip[3])).min(s.max_y),
                    ];
                    if c[0] < c[2] && c[1] < c[3] {
                        let clip = [
                            (c[0] - t.origin[0]) as f32,
                            (c[1] - t.origin[1]) as f32,
                            (c[2] - t.origin[0]) as f32,
                            (c[3] - t.origin[1]) as f32,
                        ];
                        stood_in.push(MeshTile { clip, ..t.clone() });
                    }
                }
                let covered = stood_in.len() > before;
                rustgis_tiles::unfinished(match pace {
                    Some((rustgis_tiles::Pace::Moving, _)) if covered => rustgis_tiles::Unfinished::Later,
                    _ => rustgis_tiles::Unfinished::Next,
                });
            }
            None => {}
        }
    }
    // Under the tiles drawn now.
    stood_in.extend(tiles);
    let mut l = lock();
    l.retain(|_, (s, _)| s.strong_count() > 0);
    let kept = stood_in.iter().map(|t| (std::sync::Arc::downgrade(&t.mesh), t.origin, t.clip, t.level)).collect();
    l.insert(key, (std::sync::Arc::downgrade(&v.style), kept));
    (stood_in, waiting)
}

/// Where a GPU scene's tile layers go: raster tile layers as [`DrawCmd::Tiles`] in `cmds`,
/// anything else drawn into the accumulator pixmap (`dirty` then set), which is flushed to `cmds`
/// first so the layers keep their order.
pub(crate) struct Gpu<'a> {
    pub cmds: &'a mut Vec<DrawCmd>,
    pub dirty: &'a mut bool,
    /// The pictures flushed so far, as the CPU fallback counts them ([`crate::Runs`]).
    pub runs: &'a mut crate::Runs,
    /// Vector tile styles may be drawn as meshes ([`DrawCmd::TileMeshes`]).
    pub meshes: bool,
    /// Raster tile layers are left for the GPU map to place for each frame ([`DrawCmd::LiveTiles`]).
    pub live: bool,
}

/// How far past the view a live raster tile layer's tiles are fetched, a share of its size.
const LIVE_FETCH_MARGIN: f64 = 0.25;

/// A live raster tile layer's tiles for one frame (see [`live`]).
pub struct Live {
    /// Bottom first, from the camera's centre.
    pub quads: Vec<TileQuad>,
    /// Tiles in view are still on their way.
    pub pending: bool,
    /// What resolving or placing these tiles left out, reported just as for a full drawing.
    pub error: Option<String>,
    /// See [`rustgis_tiles::Drawn::elevation`].
    pub elevation: rustgis_tiles::ElevationGaps,
}

/// A live raster tile layer's tiles for `view` ([`DrawCmd::LiveTiles`]): over the view, fetching
/// those missing, and out to the margin a moving camera reaches, from the cache only, with
/// parents and children standing in for tiles on their way, placed from the camera's centre.
/// `None` when the layer draws anything but raster tiles (its style changed since the scene was
/// drawn). Cheap: cache lookups.
pub fn live(spec: &Spec, opacity: f32, view: &View) -> Option<Live> {
    let archive = matches!(spec.kind, Kind::PmTiles | Kind::MbTiles).then_some(spec.url.as_str());
    let revision = rustgis_tiles::cache::archive_revision(archive);
    let output = live_inner(spec, opacity, view);
    (revision == rustgis_tiles::cache::archive_revision(archive)).then_some(output).flatten()
}

fn live_inner(spec: &Spec, opacity: f32, view: &View) -> Option<Live> {
    let res = view.camera.res;
    let ppp = view.pixels_per_point as f32;
    let frame = Frame {
        left: view.camera.center.x - view.width / 2.0 * res,
        top: view.camera.center.y + view.height / 2.0 * res,
        m_per_px: res / view.pixels_per_point.max(0.01),
        ppp,
    };
    // Fetched a quarter of the view past each side, so a pan finds its tiles waiting, and held
    // out to the reach of a moving camera. Fetch status counts only tiles inside the actual view.
    let screen = view.camera.extent(view.width, view.height);
    let fetch = crate::cull_extent(view, LIVE_FETCH_MARGIN);
    let reach = crate::cull_extent(view, crate::GPU_CULL_MARGIN);
    let p = rustgis_tiles::place_raster(spec, opacity, &frame, &fetch, &reach, &screen)?;
    // The view's tiles three levels up (a tile or two) are fetched too: a coarse picture of
    // anywhere the camera goes next stands in until its own tiles arrive, so the map shows no
    // holes while they load (as the root tile is kept in forge3d's tile streaming).
    let coarse = Frame { m_per_px: frame.m_per_px * 8.0, ..frame };
    let _ = rustgis_tiles::prefetch_raster(spec, opacity, &coarse, &fetch, &fetch);
    let origin = [view.camera.center.x, view.camera.center.y];
    let said: Vec<String> = p.error.into_iter().chain(p.absent).collect();
    let error = (!said.is_empty()).then(|| said.join("; "));
    Some(Live { quads: p.tiles.iter().map(|q| quad(q, origin)).collect(), pending: p.pending, error, elevation: p.elevation })
}

/// Draws the map's visible tile layers at `which` (indices, top first), bottom first. With
/// `gpu`, on the flat Web Mercator map, raster tile layers are placed as tiles for the GPU
/// instead.
pub(crate) fn draw(
    pm: &mut Pixmap,
    map: &Map,
    which: &[usize],
    view: &View,
    place: Place,
    labels: bool,
    mut gpu: Option<Gpu<'_>>,
) -> TileOutput {
    let mut out = TileOutput::default();
    let layers: Vec<_> =
        which.iter().rev().filter_map(|&i| map.tiles.get(i).map(|t| (i, t))).filter(|(_, t)| t.draws() && t.opacity > 0.0).collect();
    if layers.is_empty() {
        return out;
    }
    let ppp = view.pixels_per_point as f32;
    if let Place::Flat(Flat::Mercator, _) = place {
        let res = view.camera.res;
        let frame = Frame {
            left: view.camera.center.x - view.width / 2.0 * res,
            top: view.camera.center.y + view.height / 2.0 * res,
            m_per_px: res / view.pixels_per_point.max(0.01),
            ppp,
        };
        let mut scratch = None;
        // The actual screen extent (for fetch status), the tiles fetched (the view and the CPU
        // path's margin), and those held for a moving camera (the GPU meshes' margin), from the
        // cache only.
        let screen = view.camera.extent(view.width, view.height);
        let fetch = crate::cull_extent(view, crate::CULL_MARGIN);
        let reach = crate::cull_extent(view, crate::GPU_CULL_MARGIN);
        let origin = [view.camera.center.x, view.camera.center.y];
        let north_up = view.camera.bearing == 0.0 && view.camera.pitch == 0.0;
        for (index, t) in layers {
            // Its archive read under the open guard the layer kept (#4005).
            let _guard = t.open_guard.enter();
            // One picture of the view, where the layer is asked for so (#1162).
            if view.camera.pitch == 0.0
                && let Some(req) = crate::single_image::of(t, 3857)
                && let Some((pending, error)) = crate::single_image::draw(pm, &req, t, view, &Flat::Mercator)
            {
                if let Some(g) = gpu.as_mut() {
                    *g.dirty = true;
                }
                let attribution = if t.attribution.trim().is_empty() { Vec::new() } else { vec![t.attribution.clone()] };
                collect(rustgis_tiles::Drawn { attribution, pending, error, ..Default::default() }, index, t, &mut out);
                continue;
            }
            // A vector tile style as meshes, made once a tile and level and drawn at any zoom
            // (see `tile_mesh`); a see-through or blended layer, as pictures.
            if let Some(g) = gpu.as_mut()
                && north_up
                && g.meshes
                && t.blend == Blend::Normal
                && t.opacity >= 0.999
                && let Some(v) = rustgis_tiles::shapes::vector_tiles_in_view(
                    &spec(t),
                    &frame,
                    &fetch,
                    Some(&reach),
                    labels.then_some((pm.width(), pm.height())),
                    &screen,
                )
                && crate::flush_acc(pm, g.cmds, g.dirty, g.runs).is_some()
            {
                let (tiles, waiting) = mesh_tiles(&v, origin);
                if !tiles.is_empty() {
                    g.cmds.push(DrawCmd::TileMeshes { tiles });
                }
                let d = rustgis_tiles::Drawn {
                    labels: v.labels,
                    attribution: v.attribution,
                    pending: v.pending || waiting,
                    error: v.error,
                    ..Default::default()
                };
                collect(d, index, t, &mut out);
                continue;
            }
            // A raster tile layer placed for every frame by the GPU map: the scene holds the layer.
            // Placed here too for what the scene reports (credits, tiles on their way, errors),
            // and to start fetching them.
            let s = spec(t);
            if let Some(g) = gpu.as_mut()
                && g.live
                && north_up
                && t.blend == Blend::Normal
                && let Some(p) = rustgis_tiles::place_raster(&s, t.opacity, &frame, &fetch, &reach, &screen)
                && crate::flush_acc(pm, g.cmds, g.dirty, g.runs).is_some()
            {
                let archive_revision = if matches!(s.kind, Kind::PmTiles | Kind::MbTiles) {
                    rustgis_tiles::cache::archive_revision([s.url.as_str()])
                } else {
                    0
                };
                let open_guard = t.open_guard.clone();
                let (name, at) = (t.name.clone(), u32::try_from(index).unwrap_or(u32::MAX));
                g.cmds.push(DrawCmd::LiveTiles { index: at, name, spec: s, opacity: t.opacity, archive_revision, open_guard });
                let d = rustgis_tiles::Drawn {
                    labels: Vec::new(),
                    attribution: p.attribution,
                    pending: p.pending,
                    error: p.error,
                    absent: p.absent,
                    // Not counted while tiles are on their way: each kind is said once, and the
                    // layer's frames count them when they have come.
                    elevation: if p.pending { Default::default() } else { p.elevation },
                };
                collect(d, index, t, &mut out);
                continue;
            }
            if let Some(g) = gpu.as_mut()
                && t.blend == Blend::Normal
                && let Some(p) =
                    rustgis_tiles::place(&spec(t), t.opacity, &frame, &fetch, &reach, labels.then_some((pm.width(), pm.height())), &screen)
            {
                // What the accumulator holds goes first, under the tiles; with no room for a new
                // accumulator the layer is drawn into this one instead.
                let flushed = p.tiles.is_empty() || crate::flush_acc(pm, g.cmds, g.dirty, g.runs).is_some();
                if flushed {
                    if !p.tiles.is_empty() {
                        g.cmds.push(DrawCmd::Tiles { origin, tiles: p.tiles.iter().map(|q| quad(q, origin)).collect() });
                    }
                    let d = rustgis_tiles::Drawn {
                        labels: p.labels,
                        attribution: p.attribution,
                        pending: p.pending,
                        error: p.error,
                        absent: p.absent,
                        elevation: p.elevation,
                    };
                    collect(d, index, t, &mut out);
                    continue;
                }
            }
            let d = draw_layer(pm, t, &frame, labels, &mut scratch);
            if let Some(g) = gpu.as_mut() {
                *g.dirty = true;
            }
            collect(d, index, t, &mut out);
        }
        return out;
    }
    if let Some(g) = gpu {
        *g.dirty = true;
    }
    // Elsewhere: a layer offered in the map's own system drawn in it as its service gives it
    // (#769); runs of the others, a mosaic in Web Mercator warped into place. (A tilted map's
    // pictures aren't flat on screen: it warps them all, pixel by pixel.)
    let native_to = match place {
        Place::Flat(flat @ Flat::Custom(_), code) if view.camera.pitch == 0.0 => {
            rustgis_data::ogc::warp::epsg_of(code).and_then(|c| u16::try_from(c).ok()).map(|e| (flat, e))
        }
        _ => None,
    };
    // A layer blended with what is beneath it (multiply…) is drawn in the mosaic with the tile
    // layers beneath it: those are mosaicked too, not drawn natively.
    let blended = layers.iter().rposition(|(_, t)| t.blend != Blend::Normal);
    let mut run = Vec::new();
    for (i, (index, t)) in layers.into_iter().enumerate() {
        // One picture of the view, asked for in the map's system (#1162).
        if let Some((flat, epsg)) = native_to.filter(|_| blended.is_none_or(|b| i > b))
            && let Some(req) = crate::single_image::of(t, epsg)
        {
            // Those beneath first.
            mosaic(pm, &run, view, place, &mut out);
            run.clear();
            if let Some((pending, error)) = crate::single_image::draw(pm, &req, t, view, flat) {
                let attribution = if t.attribution.trim().is_empty() { Vec::new() } else { vec![t.attribution.clone()] };
                collect(rustgis_tiles::Drawn { attribution, pending, error, ..Default::default() }, index, t, &mut out);
                continue;
            }
        }
        let native = native_to
            .filter(|_| blended.is_none_or(|b| i > b))
            .and_then(|(flat, epsg)| crate::native_tiles::of(t, epsg).map(|n| (flat, n)));
        let Some((flat, n)) = native else {
            run.push((index, t));
            continue;
        };
        mosaic(pm, &run, view, place, &mut out);
        run.clear();
        let crate::native_tiles::Found { pending, error, absent } = crate::native_tiles::draw(pm, &n, t, view, flat);
        let attribution = if t.attribution.trim().is_empty() { Vec::new() } else { vec![t.attribution.clone()] };
        collect(rustgis_tiles::Drawn { attribution, pending, error, absent, ..Default::default() }, index, t, &mut out);
    }
    mosaic(pm, &run, view, place, &mut out);
    out
}

/// What a tile layer drew, into what the map's tile layers drew: tiles on their way, credits,
/// errors and labels.
fn collect(d: rustgis_tiles::Drawn, index: usize, t: &TileLayer, out: &mut TileOutput) {
    let name = &t.name;
    // Adjusting a tile source setting is a loss, but doesn't mean any part of the map is empty.
    if let Some(changes) = rustgis_tiles::source::cached_source_changes(&spec(t)) {
        out.repairs.push((index, format!("{name}: {changes}")));
    }
    out.pending |= d.pending;
    for a in d.attribution {
        if !out.attribution.contains(&a) {
            out.attribution.push(a);
        }
    }
    if let Some(e) = d.error {
        out.errors.push(format!("{name}: {e}"));
    }
    if let Some(e) = d.absent {
        // One for each of a style's sources: a tilted view's bands may agree on some of them.
        out.absent.extend(e.split("; ").map(|e| format!("{name}: {e}")));
    }
    if !d.elevation.is_empty() {
        out.elevation.push((index, name.clone(), d.elevation));
    }
    // The layer's opacity fades its text and icons as it fades the rest of what it draws (#1358).
    let _layer = crate::approximations::NamedLayer::new(name);
    out.labels.extend(d.labels.into_iter().filter_map(tile_label).map(|(l, p)| (fade(l, t.opacity), p)));
}

/// Tile layers (bottom first) on a map in another projection than Web Mercator, or the globe:
/// drawn together into a mosaic in Web Mercator, warped into place over `pm`.
fn mosaic(pm: &mut Pixmap, layers: &[(usize, &TileLayer)], view: &View, place: Place, out: &mut TileOutput) {
    if layers.is_empty() {
        return;
    }
    let ppp = view.pixels_per_point as f32;
    let (w, h) = (pm.width(), pm.height());
    let k = view.pixels_per_point.max(0.01);
    let to_lonlat = |dx: f64, dy: f64| -> Option<Coord> {
        let (sx, sy) = (dx / k, dy / k);
        let c = match place {
            Place::Globe(g) => g.inverse(sx, sy)?,
            Place::Flat(flat, _) => flat.inverse(view.camera.to_map(sx, sy, view.width, view.height))?,
        };
        (c.is_finite() && c.y.abs() <= 90.0).then_some(c)
    };
    // Longitudes are unwrapped around the centre's, so a view across the antimeridian is one
    // stretch of an unwrapped world (the tiles past 180° are world copies) rather than two ends
    // of it with the strip between the last points sampled on either side left out.
    let (cx, cy) = (f64::from(w) / 2.0, f64::from(h) / 2.0);
    let lon0 = to_lonlat(cx, cy).map_or(0.0, |c| c.x);
    let to_merc = |c: Coord| {
        let lon = c.x + 360.0 * ((lon0 - c.x) / 360.0).round();
        lonlat_to_merc(Coord::new(lon, c.y.clamp(-MAX_LAT, MAX_LAT)))
    };
    // The area in view, from a grid of points, and the detail needed at its centre.
    let n = 24;
    let grid: Vec<Vec<Option<Coord>>> = (0..=n)
        .map(|j| {
            (0..=n)
                .map(|i| to_lonlat(f64::from(w) * f64::from(i) / f64::from(n), f64::from(h) * f64::from(j) / f64::from(n)).map(to_merc))
                .collect()
        })
        .collect();
    let mut e = Extent::EMPTY;
    // The most a grid cell spans: the area in view reaches up to that past its outermost points
    // (the limb, the Web Mercator latitude limit, the meridian behind a pole).
    let (mut step_x, mut step_y) = (0.0f64, 0.0f64);
    let mut step = |a: Option<&Option<Coord>>, b: &Coord| {
        if let Some(Some(a)) = a {
            step_x = step_x.max((a.x - b.x).abs());
            step_y = step_y.max((a.y - b.y).abs());
        }
    };
    for (j, row) in grid.iter().enumerate() {
        for (i, c) in row.iter().enumerate() {
            let Some(c) = c else { continue };
            e.expand(*c);
            step(row.get(i + 1), c);
            step(grid.get(j + 1).and_then(|r| r.get(i)), c);
        }
    }
    if e.is_empty() {
        return;
    }
    let x0 = lonlat_to_merc(Coord::new(lon0, 0.0)).x;
    // A pole in sight brings the latitudes up to it into view, whether or not the grid reached
    // them, and every longitude when it is in sight on the far side too (on the globe a pole is
    // a point; a world projection draws it as a line, which can run out of the view).
    let (vw, vh) = (f64::from(w) / k, f64::from(h) / k);
    let in_view = |lon: f64, lat: f64| {
        let pole = Coord::new(lon, lat);
        let at = match place {
            Place::Globe(g) => g.forward(pole),
            Place::Flat(flat, _) => flat.forward_checked(pole).map(|m| view.camera.to_screen(m, view.width, view.height)),
        };
        at.is_some_and(|(x, y)| x >= 0.0 && y >= 0.0 && x <= vw && y <= vh)
    };
    let (north, south) = (in_view(lon0, 90.0), in_view(lon0, -90.0));
    let all_lons = (north && in_view(lon0 + 180.0, 90.0)) || (south && in_view(lon0 + 180.0, -90.0));
    let min_y = if south { -HALF } else { (e.min_y - step_y).max(-HALF) };
    let max_y = if north { HALF } else { (e.max_y + step_y).min(HALF) };
    let e = if all_lons || e.width() > HALF {
        // Over HALF the world across: every longitude.
        Extent::new(x0 - HALF, min_y, x0 + HALF, max_y)
    } else {
        Extent::new((e.min_x - step_x).max(x0 - HALF), min_y, (e.max_x + step_x).min(x0 + HALF), max_y)
    };
    let detail = match (to_lonlat(cx, cy), to_lonlat(cx + 4.0, cy)) {
        (Some(a), Some(b)) => (to_merc(a).x - to_merc(b).x).hypot(to_merc(a).y - to_merc(b).y) / 4.0,
        _ => 0.0,
    };
    let m_per_px = detail.max(e.width() / MOSAIC).max(e.height() / MOSAIC).max(0.01);
    let (mw, mh) = ((e.width() / m_per_px).ceil().clamp(1.0, MOSAIC) as u32, (e.height() / m_per_px).ceil().clamp(1.0, MOSAIC) as u32);
    let Some(mut mosaic) = Pixmap::new(mw, mh) else { return };
    // Pixels per point in the mosaic: line widths and the style's zoom then match the view's
    // centre once the mosaic is warped there.
    let mosaic_ppp = if detail > 0.0 { (detail * k / m_per_px) as f32 } else { ppp };
    let frame = Frame { left: e.min_x, top: e.max_y, m_per_px, ppp: mosaic_ppp.clamp(0.05, 8.0) };
    let mut scratch = None;
    for &(index, t) in layers {
        let _guard = t.open_guard.enter();
        let d = draw_layer(&mut mosaic, t, &frame, false, &mut scratch);
        collect(d, index, t, out);
    }
    warp(pm, &mosaic, &frame, &to_lonlat, &to_merc);
}

/// A placed tile as the GPU draws it: its clipped square about `origin`, and the part of its
/// picture in that square.
fn quad(p: &rustgis_tiles::Placement, origin: [f64; 2]) -> TileQuad {
    let (w, h) = (p.at.width().max(1e-9), p.at.height().max(1e-9));
    let c = &p.clip;
    TileQuad {
        picture: p.picture.clone(),
        rect: [(c.min_x - origin[0]) as f32, (c.min_y - origin[1]) as f32, (c.max_x - origin[0]) as f32, (c.max_y - origin[1]) as f32],
        uv: [
            ((c.min_x - p.at.min_x) / w) as f32,
            ((p.at.max_y - c.max_y) / h) as f32,
            ((c.max_x - p.at.min_x) / w) as f32,
            ((p.at.max_y - c.min_y) / h) as f32,
        ],
        opacity: p.opacity,
        nearest: p.nearest,
    }
}

/// Draws one tile layer into `pm`: straight in, or (blended) on a layer of its own composited
/// with its blend mode over what's beneath. `scratch` holds that layer between calls, so the
/// blended layers of one draw share one allocation; with no memory for it the layer isn't drawn,
/// which is its error.
fn draw_layer(pm: &mut Pixmap, t: &TileLayer, frame: &Frame, labels: bool, scratch: &mut Option<Pixmap>) -> rustgis_tiles::Drawn {
    if t.blend == Blend::Normal {
        return rustgis_tiles::draw(pm, &spec(t), t.opacity, frame, labels);
    }
    let fits = scratch.as_ref().is_some_and(|s| s.width() == pm.width() && s.height() == pm.height());
    if fits {
        if let Some(s) = scratch.as_mut() {
            s.fill(tiny_skia::Color::TRANSPARENT);
        }
    } else {
        *scratch = crate::shadow::try_pixmap(pm.width(), pm.height());
    }
    let Some(own) = scratch.as_mut() else {
        return rustgis_tiles::Drawn { error: Some(crate::single_image::NO_BLEND.to_string()), ..Default::default() };
    };
    let d = rustgis_tiles::draw(own, &spec(t), t.opacity, frame, labels);
    let paint = PixmapPaint { blend_mode: crate::blend_mode(t.blend), ..PixmapPaint::default() };
    crate::color_blend::place_pixmap(&mut pm.as_mut(), 0, 0, own.as_ref(), &paint);
    d
}

/// Half the width (and height) of the Web Mercator world, metres.
const HALF: f64 = std::f64::consts::PI * rustgis_geom::MERCATOR_R;

/// The side of the cells the warp works out exactly at their corners and interpolates inside.
const WARP_CELL: usize = 8;

/// How far (mosaic pixels) the interpolated middle of a cell may be from its exact place before
/// the cell is worked out pixel by pixel.
const WARP_TOLERANCE: f64 = 0.25;

/// Draws the mosaic over `pm`: each pixel takes the mosaic pixel under its longitude/latitude.
///
/// The projections are worked out at the corners of [`WARP_CELL`]-pixel cells and interpolated
/// inside them, where the mapping is smooth (checked at each cell's middle): every pixel of the
/// globe took an inverse projection and a Web Mercator one, millions a frame, and the browser
/// draws the globe on its one thread. Cells at the globe's edge or across the antimeridian, where
/// it isn't smooth, are worked out pixel by pixel.
fn warp(pm: &mut Pixmap, mosaic: &Pixmap, frame: &Frame, to_lonlat: &dyn Fn(f64, f64) -> Option<Coord>, to_merc: &dyn Fn(Coord) -> Coord) {
    let (w, h) = (pm.width() as usize, pm.height() as usize);
    let (mw, mh) = (mosaic.width() as usize, mosaic.height() as usize);
    // The latitudes past the Web Mercator limit, clamped to it, land a hair outside the mosaic
    // (the poles' caps), and its last row can hang past the world's south edge, where no tile
    // draws: the row above it is the edge then.
    let (fw, fh) = (mw as f64, (mh as f64).min(((frame.top + HALF) / frame.m_per_px).floor().max(1.0)));
    let src = mosaic.data();
    let dst = pm.data_mut();
    // The mosaic position (pixels) under a pixel's centre.
    let at = |x: f64, y: f64| -> Option<(f64, f64)> {
        let m = to_merc(to_lonlat(x + 0.5, y + 0.5)?);
        Some(((m.x - frame.left) / frame.m_per_px, (frame.top - m.y) / frame.m_per_px))
    };
    let mut put = |x: usize, y: usize, (mx, my): (f64, f64)| {
        // Within a pixel of the mosaic's edge takes the edge (`fw`, `fh`).
        if !(mx > -1.0 && my > -1.0 && mx < fw + 1.0 && my < fh + 1.0) {
            return;
        }
        let (mx, my) = (mx.max(0.0).min(fw - 1.0) as usize, my.max(0.0).min(fh - 1.0) as usize);
        let si = (my * mw + mx) * 4;
        let di = (y * w + x) * 4;
        let (Some(s), Some(d)) = (src.get(si..si + 4), dst.get_mut(di..di + 4)) else { return };
        // Source-over, premultiplied.
        let a = u32::from(s[3]);
        if a == 0 {
            return;
        }
        for i in 0..4 {
            d[i] = (u32::from(s[i]) + u32::from(d[i]) * (255 - a) / 255).min(255) as u8;
        }
    };
    let n = WARP_CELL;
    let (cols, rows) = (w.div_ceil(n), h.div_ceil(n));
    // The corners' positions, a row of them at a time.
    let corners = |j: usize| -> Vec<Option<(f64, f64)>> { (0..=cols).map(|i| at((i * n) as f64, (j * n) as f64)).collect() };
    let mut above = corners(0);
    for j in 0..rows {
        let below = corners(j + 1);
        let (y0, y1) = (j * n, ((j + 1) * n).min(h));
        for i in 0..cols {
            let (x0, x1) = (i * n, ((i + 1) * n).min(w));
            let quad = match (above.get(i), above.get(i + 1), below.get(i), below.get(i + 1)) {
                (Some(&Some(a)), Some(&Some(b)), Some(&Some(c)), Some(&Some(d))) => Some((a, b, c, d)),
                _ => None,
            };
            // Bilinear between the corners, `t` across and `u` down the cell.
            let lerp = |(a, b, c, d): ((f64, f64), (f64, f64), (f64, f64), (f64, f64)), t: f64, u: f64| {
                let top = (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
                let bottom = (c.0 + (d.0 - c.0) * t, c.1 + (d.1 - c.1) * t);
                (top.0 + (bottom.0 - top.0) * u, top.1 + (bottom.1 - top.1) * u)
            };
            let smooth = quad.filter(|&q| {
                let half = n as f64 / 2.0;
                at((x0 as f64) + half, (y0 as f64) + half).is_some_and(|e| {
                    let g = lerp(q, 0.5, 0.5);
                    (e.0 - g.0).abs() <= WARP_TOLERANCE && (e.1 - g.1).abs() <= WARP_TOLERANCE
                })
            });
            for y in y0..y1 {
                for x in x0..x1 {
                    let m = match smooth {
                        Some(q) => Some(lerp(q, (x - x0) as f64 / n as f64, (y - y0) as f64 / n as f64)),
                        None => at(x as f64, y as f64),
                    };
                    if let Some(m) = m {
                        put(x, y, m);
                    }
                }
            }
        }
        above = below;
    }
}

#[cfg(test)]
mod missing_label_tests {
    /// Collection is shared by CPU, GPU and warped tiles, so scope the actual omission there.
    #[test]
    fn tile_label_omissions_name_the_tile_layer_and_restore_the_parent() {
        let _ = crate::approximations::take();
        crate::approximations::layer(Some("Parent"));
        let layer = rustgis_map::TileLayer::new("Place tiles", rustgis_map::TileKind::Vector, "https://tiles.test/{z}/{x}/{y}.pbf");
        let label = rustgis_tiles::Label {
            text: "\u{10ffff}".into(),
            x: 0.0,
            y: 0.0,
            size: 12.0,
            color: [0, 0, 0, 255],
            halo: None,
            bold: false,
            italic: false,
            letter_spacing: 0.0,
            max_width: 0.0,
            justify: 0.0,
            priority: 0.0,
            anchor: [0.0, 0.0],
            offset: [0.0, 0.0],
            angle: None,
            icon: None,
            collide: Default::default(),
        };
        let drawn = rustgis_tiles::Drawn { labels: vec![label], ..Default::default() };
        let mut output = super::TileOutput::default();
        super::collect(drawn, 0, &layer, &mut output);
        assert!(output.labels.is_empty());
        crate::approximations::missing_glyphs(['\u{10fffe}']);
        crate::approximations::layer(None);
        let notices = crate::approximations::take();
        assert!(notices.iter().any(|n| n.starts_with("Place tiles:") && n.contains("U+10FFFF")), "{notices:?}");
        assert!(notices.iter().any(|n| n.starts_with("Parent:") && n.contains("U+10FFFE")), "{notices:?}");
        assert_eq!(notices.len(), 2, "{notices:?}");
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use rustgis_geom::{Coord, lonlat_to_merc};
    use rustgis_map::{Camera, Map, Projection, TileKind, TileLayer};

    use crate::View;

    /// A tile layer's opacity fades its labels' text, halo and icon with the rest of the layer
    /// (#1358), and leaves them as they are at full opacity.
    #[test]
    fn a_tile_layers_opacity_fades_its_labels_and_icons() {
        use super::{PlacedIcon, PlacedLabel, Rgba, fade};
        let icon = PlacedIcon {
            image: std::sync::Arc::new(tiny_skia::Pixmap::new(2, 2).unwrap()),
            x: 5.0,
            y: 5.0,
            w: 2.0,
            h: 2.0,
            angle: None,
            alpha: 1.0,
        };
        let label = PlacedLabel {
            color: Rgba([10, 20, 30, 255]),
            halo: Some(Rgba([255, 255, 255, 200])),
            icon: Some(icon),
            ..crate::tests::label("Hoek", 5.0, None, 0.0)
        };
        assert_eq!(fade(label.clone(), 1.0), label);
        let half = fade(label.clone(), 0.5);
        assert_eq!(half.color, Rgba([10, 20, 30, 128]));
        assert_eq!(half.halo, Some(Rgba([255, 255, 255, 100])));
        assert_eq!(half.icon.as_ref().map(|i| i.alpha), Some(0.5));
        // Only the opacity changes: where it sits and what it says.
        assert_eq!((half.x, half.y, &half.text), (label.x, label.y, &label.text));
        // A fade of a fade multiplies; junk opacity never panics.
        assert_eq!(fade(half, 0.5).icon.as_ref().map(|i| i.alpha), Some(0.25));
        assert_eq!(fade(label.clone(), -3.0).color.0[3], 0);
        assert_eq!(fade(label.clone(), f32::NAN), label);
    }

    /// `collect` applies the layer's opacity to what the layer drew (the one place every way of
    /// drawing a tile layer passes through), not only `fade` on its own.
    #[test]
    fn collecting_a_tile_layers_labels_applies_its_opacity() {
        let label = || rustgis_tiles::Label {
            text: "Hoek".into(),
            x: 20.0,
            y: 20.0,
            size: 12.0,
            color: [10, 20, 30, 255],
            halo: Some([255, 255, 255, 200]),
            bold: false,
            italic: false,
            letter_spacing: 0.0,
            max_width: 0.0,
            justify: 0.0,
            priority: 0.0,
            anchor: [0.0, 0.0],
            offset: [0.0, 0.0],
            angle: None,
            icon: Some(rustgis_tiles::LabelIcon {
                image: std::sync::Arc::new(tiny_skia::Pixmap::new(2, 2).unwrap()),
                width: 8.0,
                height: 8.0,
                dx: 0.0,
                dy: 0.0,
                angle: None,
            }),
            collide: Default::default(),
        };
        let collected = |opacity: f32| {
            let mut t = TileLayer::new("Seamap", TileKind::Style, "https://tiles.test/style.json");
            t.opacity = opacity;
            let mut out = super::TileOutput::default();
            let drawn = rustgis_tiles::Drawn { labels: vec![label()], ..Default::default() };
            super::collect(drawn, 0, &t, &mut out);
            assert_eq!(out.labels.len(), 1);
            out.labels.remove(0).0
        };
        let full = collected(1.0);
        assert_eq!((full.color.0[3], full.halo.map(|h| h.0[3]), full.icon.as_ref().map(|i| i.alpha)), (255, Some(200), Some(1.0)));
        let faint = collected(0.5);
        assert_eq!((faint.color.0[3], faint.halo.map(|h| h.0[3]), faint.icon.as_ref().map(|i| i.alpha)), (128, Some(100), Some(0.5)));
    }

    /// The warp interpolating across cells puts every pixel where working it out pixel by pixel
    /// does: on a globe zoomed in, on a whole one with its edge in view, across the antimeridian
    /// (where the mosaic's longitudes jump from one side to the other), and with a pole in sight
    /// (where latitudes are clamped to Web Mercator's limit).
    #[test]
    fn the_warp_matches_the_exact_projection() {
        use rustgis_geom::MERCATOR_R;
        let half = std::f64::consts::PI * MERCATOR_R;
        // A whole-world mosaic whose colour is its position: red across, green down.
        let side = 1024u32;
        let mut mosaic = tiny_skia::Pixmap::new(side, side).unwrap();
        for (i, px) in mosaic.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x, y) = (i as u32 % side, i as u32 / side);
            px.copy_from_slice(&[(x / 4) as u8, (y / 4) as u8, 128, 255]);
        }
        let frame = rustgis_tiles::Frame { left: -half, top: half, m_per_px: 2.0 * half / f64::from(side), ppp: 1.0 };
        for (lon, lat, res) in [
            (10.0, 45.0, 2_000.0),
            (10.0, 20.0, 40_000.0),
            (179.0, -30.0, 5_000.0),
            (30.0, 80.0, 15_000.0),
            (-60.0, -84.0, 4_000.0),
            (0.0, 85.0, 800.0),
        ] {
            let camera = Camera { center: lonlat_to_merc(Coord::new(lon, lat)), res, bearing: 0.0, pitch: 0.0 };
            let g = rustgis_map::globe::Globe::new(&camera, 300.0, 200.0);
            let to_lonlat = |x: f64, y: f64| g.inverse(x, y);
            let to_merc = |c: Coord| lonlat_to_merc(Coord::new(c.x, c.y.clamp(-rustgis_geom::MAX_LAT, rustgis_geom::MAX_LAT)));
            let mut fast = tiny_skia::Pixmap::new(300, 200).unwrap();
            super::warp(&mut fast, &mosaic, &frame, &to_lonlat, &to_merc);
            let (mut drawn, mut worst) = (0, 0);
            for y in 0..200u32 {
                for x in 0..300u32 {
                    let got = fast.pixel(x, y).unwrap();
                    let Some(m) = to_lonlat(f64::from(x) + 0.5, f64::from(y) + 0.5).map(to_merc) else {
                        assert_eq!(got.alpha(), 0, "drawn off the globe at {x}, {y}");
                        continue;
                    };
                    let (mx, my) =
                        (((m.x - frame.left) / frame.m_per_px).clamp(0.0, 1023.0), ((frame.top - m.y) / frame.m_per_px).clamp(0.0, 1023.0));
                    let want = ((mx as u32 / 4) as i32, (my as u32 / 4) as i32);
                    assert_eq!(got.alpha(), 255, "left out at {x}, {y}");
                    drawn += 1;
                    worst = worst.max((i32::from(got.red()) - want.0).abs()).max((i32::from(got.green()) - want.1).abs());
                }
            }
            assert!(drawn > 1000, "the globe at {lon}, {lat} is in view");
            assert!(worst <= 1, "a pixel {worst} mosaic steps off at {lon}, {lat}");
        }
    }

    /// What `wms.test` and `wmts.test` were asked for.
    static ASKED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

    /// What `one.test` was asked for (a test of its own: tests run at once).
    static ASKED_ONE: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    /// `one.test/down/` fails every request while this is set: a service down for a while.
    static ONE_DOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    /// Held by the tests reading `ASKED_ONE`, one at a time.
    static ONE_TEST: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Requests that are never answered: their tiles stay on their way.
    static PARKED: std::sync::Mutex<Vec<rustgis_tiles::cache::Done>> = std::sync::Mutex::new(Vec::new());
    /// The unanswered half of `live-relief-gap.test/part/`, its own test's to let go.
    static PART: std::sync::Mutex<Vec<rustgis_tiles::cache::Done>> = std::sync::Mutex::new(Vec::new());
    /// Fetches under `stuck.test/`, left unanswered until a test lets them go: another's fetch
    /// still under way.
    static STUCK: std::sync::Mutex<Vec<rustgis_tiles::cache::Done>> = std::sync::Mutex::new(Vec::new());
    /// Fetches under `tiles.test/held/`, kept in [`HELD`] while `HOLD` is set (a layout page drawn
    /// short of its frame's tiles), answered at once after.
    static HOLD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    static HELD: std::sync::Mutex<Vec<rustgis_tiles::cache::Done>> = std::sync::Mutex::new(Vec::new());

    /// Per-address controlled fetches, shared by render regressions without replacing the fetcher.
    static WAITING: std::sync::Mutex<std::collections::BTreeMap<String, std::sync::mpsc::Sender<rustgis_tiles::cache::Done>>> =
        std::sync::Mutex::new(std::collections::BTreeMap::new());

    pub(crate) fn hold_fetch(url: &str) -> std::sync::mpsc::Receiver<rustgis_tiles::cache::Done> {
        serve();
        let (tx, rx) = std::sync::mpsc::channel();
        WAITING.lock().unwrap().insert(url.to_string(), tx);
        rx
    }

    pub(crate) static PRIVATE_SPRITE_REQUESTS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    /// Serves tiles and documents for `https://tiles.test/…` without a network. Under `split/`,
    /// zoom 11 is red, zoom 13 blue, and zoom 12 never arrives.
    pub(crate) fn serve() {
        rustgis_tiles::cache::set_fetcher(|url, done| {
            if url.starts_with("http://127.0.0.1/mesh-private-only") {
                PRIVATE_SPRITE_REQUESTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            let color = |r, g, b| {
                let mut pm = tiny_skia::Pixmap::new(256, 256).unwrap();
                pm.fill(tiny_skia::Color::from_rgba8(r, g, b, 255));
                pm.encode_png().unwrap()
            };
            if let Some(tx) = WAITING.lock().unwrap().remove(&url) {
                let _ = tx.send(done);
                return;
            }
            // A place's name in the middle of every vector tile; under `place-late/` it comes only
            // after a while, so a first pass is drawn without it (#5115).
            if url.starts_with("https://tiles.test/place/") || url.starts_with("https://tiles.test/place-late/") {
                let place = rustgis_tiles::mvt::Feature {
                    id: Some(1),
                    kind: rustgis_tiles::mvt::GeomKind::Point,
                    geometry: vec![vec![[2048.0, 2048.0]]],
                    props: vec![("name".into(), rustgis_tiles::mvt::Value::String("Tileville".into()))],
                };
                let layer = rustgis_tiles::mvt::Layer { name: "place_labels".into(), extent: 4096, features: vec![place] };
                let tile = rustgis_tiles::mvt::encode(&rustgis_tiles::mvt::Tile { layers: vec![layer] });
                if url.contains("/place-late/") {
                    let late = move || {
                        std::thread::sleep(std::time::Duration::from_millis(500)); // test-wait: the tile lands after the first pass
                        done(Ok(tile));
                    };
                    std::thread::Builder::new().spawn(late).unwrap();
                } else {
                    done(Ok(tile));
                }
                return;
            }
            // A raster layer over a raster-dem source, for straight/live placement regressions.
            if let Some(rest) = url.strip_prefix("https://live-relief-gap.test/") {
                if rest == "style.json" || rest == "gone-style.json" || rest == "mixed-style.json" {
                    let case = if rest == "gone-style.json" { "gone/" } else { "" };
                    let layers = if rest == "mixed-style.json" {
                        serde_json::json!([
                            {"id": "raster-dem-as-raster", "type": "raster", "source": "dem"},
                            {"id": "raster-dem-as-relief", "type": "hillshade", "source": "dem"}
                        ])
                    } else {
                        serde_json::json!([{"id": "raster-dem-as-raster", "type": "raster", "source": "dem"}])
                    };
                    let doc = serde_json::json!({"version": 8,
                        "sources": {"dem": {"type": "raster-dem", "maxzoom": 0,
                            "tiles": [format!("https://live-relief-gap.test/{case}{{z}}/{{x}}/{{y}}.png")]}},
                        "layers": layers});
                    done(Ok(doc.to_string().into_bytes()));
                } else if rest == "part-style.json" {
                    let doc = serde_json::json!({"version": 8,
                        "sources": {"dem": {"type": "raster-dem", "minzoom": 1, "maxzoom": 1,
                            "tiles": ["https://live-relief-gap.test/part/{z}/{x}/{y}.png"]}},
                        "layers": [{"id": "raster-dem-as-raster", "type": "raster", "source": "dem"}]});
                    done(Ok(doc.to_string().into_bytes()));
                } else if rest.starts_with("gone/") {
                    done(Err("http status: 404".into()));
                } else if rest.starts_with("part/1/1/") {
                    PART.lock().unwrap().push(done);
                } else {
                    done(Err("http status: 500".into()));
                }
                return;
            }
            // Under `relief.test/{case}/`, a hillshade style whose elevation tiles the server has
            // no data for (`gone`), can't give (`broken`) or has (`fine`) (#3282).
            if let Some(rest) = url.strip_prefix("https://relief.test/") {
                let case = rest.split('/').next().unwrap_or_default();
                if rest.ends_with("/style.json") {
                    let doc = serde_json::json!({"version": 8,
                        "sources": {"dem": {"type": "raster-dem", "tiles": [format!("https://relief.test/{case}/{{z}}/{{x}}/{{y}}.png")]}},
                        "layers": [{"id": "hs", "type": "hillshade", "source": "dem"}]});
                    done(Ok(doc.to_string().into_bytes()));
                } else if case == "gone" {
                    done(Err("http status: 404".into()));
                } else if case == "broken" {
                    done(Err("http status: 500".into()));
                } else {
                    done(Ok(color(1, 134, 160)));
                }
                return;
            }
            // Under `gone/`, a retired service: no tile at all. Under `edge/`, one with the
            // tiles of even columns only, as at its coverage's edge.
            let column = ["https://tiles.test/edge/", "https://wmts.test/edge/"]
                .iter()
                .find_map(|p| url.strip_prefix(p))
                .and_then(|p| p.split('/').nth(1)?.parse::<u32>().ok());
            let gone = ["https://tiles.test/gone/", "https://wmts.test/gone/"].iter().any(|p| url.starts_with(p));
            // Under `deep/`, one with no tile above zoom 8.
            let deep = url.strip_prefix("https://tiles.test/deep/").and_then(|p| p.split('/').next()?.parse::<u32>().ok());
            if gone || deep.is_some_and(|z| z < 8) || column.is_some_and(|x| x % 2 == 1) {
                done(Err("http status: 404".into()));
            } else if url.starts_with("https://mosaic-detail.test/") {
                done(Ok(if url.contains("/19/") { color(20, 20, 220) } else { color(220, 20, 20) }));
            } else if url.starts_with("https://tiles.test/margin-ok/") {
                if url.ends_with("/1/0/0.png") {
                    done(Err("http status: 400".into()));
                } else {
                    done(Ok(color(220, 20, 20)));
                }
            } else if url.starts_with("https://tiles.test/red/")
                || url.starts_with("https://tiles.test/split/11/")
                || column.is_some()
                || deep.is_some()
            {
                done(Ok(color(220, 20, 20)));
            } else if url.starts_with("https://tiles.test/green/") {
                done(Ok(color(20, 200, 20)));
            } else if url.starts_with("https://tiles.test/split/13/") {
                done(Ok(color(20, 20, 220)));
            } else if url.starts_with("https://tiles.test/split/12/") {
                PARKED.lock().unwrap().push(done);
            } else if url.starts_with("https://stuck.test/") {
                STUCK.lock().unwrap().push(done);
            } else if url.starts_with("https://tiles.test/held/") {
                if HOLD.load(std::sync::atomic::Ordering::SeqCst) {
                    HELD.lock().unwrap().push(done);
                } else {
                    done(Ok(color(220, 20, 20)));
                }
            } else if url.starts_with("https://wms.test/") || url.starts_with("https://wmts.test/") {
                // A service drawing in a system of its own (#769): green, and what it was asked.
                ASKED.lock().unwrap().push(url.clone());
                done(Ok(color(20, 200, 20)));
            } else if url.starts_with("https://one.test/") {
                ASKED_ONE.lock().unwrap().push(url.clone());
                // Under `tiles-only/`, a service drawing no picture larger than a tile; under
                // `no-dpi/`, one refusing a resolution it doesn't know.
                if (url.starts_with("https://one.test/tiles-only/") && !url.contains("&WIDTH=256&HEIGHT=256"))
                    || (url.starts_with("https://one.test/no-dpi/") && url.contains("DPI="))
                    || (url.starts_with("https://one.test/down/") && ONE_DOWN.load(std::sync::atomic::Ordering::Relaxed))
                    || (url.starts_with("https://one.test/max1024/")
                        && url.split("&WIDTH=").nth(1).and_then(|w| w.split('&').next()?.parse::<u32>().ok()).is_some_and(|w| w > 1024))
                    || (url.starts_with("https://one.test/max2048/")
                        && url.split("&WIDTH=").nth(1).and_then(|w| w.split('&').next()?.parse::<u32>().ok()).is_some_and(|w| w > 2048))
                {
                    done(Err("http status: 400".into()));
                } else if url.starts_with("https://one.test/busy-big/")
                    && url.split("&WIDTH=").nth(1).and_then(|w| w.split('&').next()?.parse::<u32>().ok()).is_some_and(|w| w > 1024)
                {
                    // A passing failure of every picture over 1024 pixels.
                    done(Err("http status: 503".into()));
                } else if url.starts_with("https://one.test/xml-dpi/") && url.contains("DPI=") {
                    // A WMS exception, sent as a document, for a parameter it doesn't know.
                    done(Ok(
                        b"<?xml version=\"1.0\"?><ServiceExceptionReport><ServiceException>DPI</ServiceException></ServiceExceptionReport>"
                            .to_vec(),
                    ));
                } else if url.starts_with("https://one.test/empty-big/")
                    && url.split("&WIDTH=").nth(1).and_then(|w| w.split('&').next()?.parse::<u32>().ok()).is_some_and(|w| w > 1024)
                {
                    // An empty answer for every picture over 1024 pixels.
                    done(Ok(Vec::new()));
                } else if url.starts_with("https://one.test/empty2048/")
                    && url.split("&WIDTH=").nth(1).and_then(|w| w.split('&').next()?.parse::<u32>().ok()).is_some_and(|w| w > 2048)
                {
                    // An empty answer for every picture over 2048 pixels.
                    done(Ok(Vec::new()));
                } else if url.starts_with("https://one.test/empty-all/") {
                    // Nothing here: an empty answer to every request.
                    done(Ok(Vec::new()));
                } else if url.starts_with("https://one.test/empty-dpi/") && url.contains("DPI=") {
                    // An empty answer to the picture with its resolution.
                    done(Ok(Vec::new()));
                } else if url.starts_with("https://one.test/busy-dpi/") && url.contains("DPI=") {
                    // A passing failure of the picture with its resolution.
                    done(Err("http status: 503".into()));
                } else {
                    done(Ok(color(20, 200, 20)));
                }
            } else if matches!(url.as_str(), "https://tiles.test/repaired.json" | "https://tiles.test/other-repaired.json") {
                done(Ok(br#"{"tiles":["https://tiles.test/red/{z}/{x}/{y}.png"],"minzoom":-5}"#.to_vec()));
            } else if url == "https://tiles.test/style.json" {
                let style = r##"{"version": 8, "sources": {}, "layers": [{"id": "bg", "type": "background", "paint": {"background-color": "#2050e0"}}]}"##;
                done(Ok(style.as_bytes().to_vec()));
            } else if let Some(there) = url.strip_prefix("https://tiles.test/gone-style/") {
                let source = |kind: &str| serde_json::json!({"type": "raster", "tiles": [format!("https://tiles.test/{kind}/{{z}}/{{x}}/{{y}}.png")]});
                let style = serde_json::json!({"version": 8, "sources": {"there": source(there), "retired": source("gone")},
                    "layers": [{"id": "a", "type": "raster", "source": "there"}, {"id": "b", "type": "raster", "source": "retired"}]});
                done(Ok(serde_json::to_vec(&style).unwrap()));
            } else if url == "https://tiles.test/missing-source-style.json" {
                let style = serde_json::json!({"version": 8,
                "sources": {
                    "s": {"type": "raster", "tiles": ["https://tiles.test/red/{z}/{x}/{y}.png"]},
                    "unsupported": {"type": "geojson", "data": {"type": "FeatureCollection", "features": []}}
                },
                "layers": [
                    {"id": "valid", "type": "raster", "source": "s"},
                    {"id": "no-source", "type": "raster"},
                    {"id": "no-definition", "type": "raster", "source": "absent"},
                    {"id": "no-reader", "type": "raster", "source": "unsupported"}
                ]});
                done(Ok(serde_json::to_vec(&style).unwrap()));
            } else {
                done(Err("404".into()));
            }
        });
    }

    fn pixel(map: &mut Map) -> [u8; 4] {
        let camera = Camera { center: lonlat_to_merc(Coord::new(10.0, 50.0)), res: 2000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 200.0, height: 100.0, pixels_per_point: 1.0, camera, sky: false };
        let png = crate::render_png(map, &view).unwrap();
        let pm = tiny_skia::Pixmap::decode_png(&png).unwrap();
        let p = pm.pixel(100, 50).unwrap();
        [p.red(), p.green(), p.blue(), p.alpha()]
    }

    /// A WMS layer offered only in Switzerland's LV95 (EPSG:2056) and a WMTS layer whose matrices
    /// are in it (#769): on a Web Mercator map, asked for in LV95 and warped into the map's tiles;
    /// on a map drawn in LV95, asked for in its own tiles (the WMS layer's 256 pixels a side, on a
    /// grid of powers of two; the WMTS layer's of its matrix) and drawn as they come.
    #[test]
    fn layers_in_a_system_of_their_own() {
        use rustgis_data::ogc::warp::{Grid, Matrix, System, Warp};
        serve();
        let area = Some([5.9, 45.8, 10.5, 47.8]);
        let lv95 = System { epsg: 2056, name: "EPSG:2056".into(), lat_first: false };
        let wms = Warp { epsg: 2056, grid: Grid::Map { lat_first: false }, area, systems: vec![lv95] }.address(
            "https://wms.test/?SERVICE=WMS&VERSION=1.3.0&REQUEST=GetMap&LAYERS=a&STYLES=&CRS={ncrs}&BBOX={nbbox}&WIDTH={nw}&HEIGHT={nh}",
        );
        let matrices: Vec<Matrix> = [20.0, 10.0, 5.0, 2.5]
            .iter()
            .enumerate()
            .map(|(i, cell)| Matrix {
                id: format!("m{i}"),
                left: 2_420_000.0,
                top: 1_350_000.0,
                cell: *cell,
                tile_w: 256,
                tile_h: 256,
                cols: 5000,
                rows: 5000,
            })
            .collect();
        let wmts =
            Warp { epsg: 2056, grid: Grid::Tiles(matrices), area, systems: Vec::new() }.address("https://wmts.test/{nm}/{ncol}/{nrow}.png");
        let bern = Coord::new(7.4474, 46.948);
        for (name, url) in [("WMS", &wms), ("WMTS", &wmts)] {
            let mut m = Map::new("Map");
            m.graticule = false;
            m.tiles.push(TileLayer::new(name, TileKind::Raster, url));
            let at_ppp = |m: &mut Map, res: f64, ppp: f64, dx: f64| {
                let c = m.to_map(bern).unwrap();
                let center = Coord::new(c.x + dx, c.y);
                let view = View {
                    width: 200.0,
                    height: 100.0,
                    pixels_per_point: ppp,
                    camera: Camera { center, res, bearing: 0.0, pitch: 0.0 },
                    sky: false,
                };
                ASKED.lock().unwrap().clear();
                let png = crate::render_png(m, &view).unwrap();
                let pm = tiny_skia::Pixmap::decode_png(&png).unwrap();
                let p = pm.pixel(100, 50).unwrap();
                ([p.red(), p.green(), p.blue(), p.alpha()], std::mem::take(&mut *ASKED.lock().unwrap()))
            };
            let at = |m: &mut Map, res: f64| at_ppp(m, res, 1.0, 0.0);
            // On Web Mercator: in LV95, warped.
            let (p, asked) = at(&mut m, 8.0);
            assert_eq!(p, [20, 200, 20, 255], "{name} on Web Mercator");
            assert!(!asked.is_empty(), "{name}");
            if name == "WMS" {
                assert!(asked.iter().all(|u| u.contains("&CRS=EPSG:2056&BBOX=2")), "{asked:?}");
            } else {
                assert!(asked.iter().all(|u| u.starts_with("https://wmts.test/m")), "{asked:?}");
            }
            // On a map in LV95: its own tiles, drawn as they come. (From another path: those the
            // warp asked for are in the cache.)
            m.set_projection(Projection::Custom("EPSG:2056".into()));
            m.tiles[0].url = m.tiles[0].url.replacen(".test/", ".test/lv95/", 1);
            let (p, asked) = at(&mut m, 5.0);
            assert_eq!(p, [20, 200, 20, 255], "{name} on LV95");
            if name == "WMS" {
                // 4 m pixels (the power of two below 5 m): tiles 1024 m a side on that grid.
                for u in &asked {
                    let bbox = u.split("&BBOX=").nth(1).unwrap().split('&').next().unwrap();
                    let n: Vec<f64> = bbox.split(',').map(|v| v.parse().unwrap()).collect();
                    assert!(u.ends_with("&WIDTH=256&HEIGHT=256") && n[2] - n[0] == 1024.0 && n[0] % 1024.0 == 0.0, "{u}");
                }
            } else {
                // The 5 m matrix's.
                assert!(!asked.is_empty() && asked.iter().all(|u| u.starts_with("https://wmts.test/lv95/m2/")), "{asked:?}");
                // At 10 m a point on a 2x display, the 5 m matrix's too (#2390); on a 3x one no
                // finer (the 2.5 m matrix), as sharp tiles go to twice a point's detail at most.
                // Each somewhere new, so its tiles are asked for.
                for (ppp, dx) in [(2.0, 20_000.0), (3.0, 40_000.0)] {
                    let (p, asked) = at_ppp(&mut m, 10.0, ppp, dx);
                    assert_eq!(p, [20, 200, 20, 255]);
                    assert!(!asked.is_empty() && asked.iter().all(|u| u.starts_with("https://wmts.test/lv95/m2/")), "{ppp}: {asked:?}");
                }
            }
        }
    }

    /// Auto-refresh asks again for the one picture of a `singleImage` overlay, as the renderer
    /// asked for it (the view's size, a HiDPI resolution), and not for the basemap's beside it.
    #[test]
    fn auto_refresh_asks_for_a_single_images_picture_again() {
        let _one = ONE_TEST.lock().unwrap_or_else(|e| e.into_inner());
        serve();
        let address = |layer: &str| {
            format!(
                "https://one.test/auto/?SERVICE=WMS&REQUEST=GetMap&LAYERS={layer}&CRS=EPSG:3857&BBOX={{bbox-epsg-3857}}&WIDTH=256&HEIGHT=256"
            )
        };
        let mut m = Map::new("Map");
        m.graticule = false;
        for layer in ["base", "radar"] {
            let mut t = TileLayer::new(layer, TileKind::Raster, address(layer));
            t.single_image = true;
            t.overlay = layer == "radar";
            m.tiles.push(t);
        }
        let center = m.to_map(Coord::new(7.4474, 46.948)).unwrap();
        let view = View {
            width: 200.0,
            height: 100.0,
            pixels_per_point: 2.0,
            camera: Camera { center, res: 30.0, bearing: 0.0, pitch: 0.0 },
            sky: false,
        };
        let mut asked = || {
            ASKED_ONE.lock().unwrap().clear();
            crate::render_png(&mut m, &view).unwrap();
            std::mem::take(&mut *ASKED_ONE.lock().unwrap())
        };
        let first = asked();
        assert!(first.len() == 2 && first.iter().all(|u| u.contains("&WIDTH=768&HEIGHT=512") && u.contains("&DPI=")), "{first:?}");
        assert!(asked().is_empty(), "kept between frames");
        rustgis_tiles::cache::forget_matching(&[&address("radar")]);
        let again = asked();
        assert!(again.len() == 1 && again[0].contains("&LAYERS=radar&"), "{again:?}");
    }

    /// A WMS layer asked for one picture of the view (#1162): one request for the view, of its
    /// size and more, in Web Mercator and in a system of its own; a small pan asks nothing new;
    /// in tiles, many.
    #[test]
    fn a_wms_layer_as_one_picture_of_the_view() {
        let _one = ONE_TEST.lock().unwrap_or_else(|e| e.into_inner());
        use rustgis_data::ogc::warp::{Grid, System, Warp};
        serve();
        let bern = Coord::new(7.4474, 46.948);
        let at = |m: &mut Map, res: f64, dx: f64| {
            let c = m.to_map(bern).unwrap();
            let center = Coord::new(c.x + dx, c.y);
            let view = View {
                width: 200.0,
                height: 100.0,
                pixels_per_point: 2.0,
                camera: Camera { center, res, bearing: 0.0, pitch: 0.0 },
                sky: false,
            };
            ASKED_ONE.lock().unwrap().clear();
            let png = crate::render_png(m, &view).unwrap();
            let pm = tiny_skia::Pixmap::decode_png(&png).unwrap();
            let px = |x, y| pm.pixel(x, y).map(|p| [p.red(), p.green(), p.blue(), p.alpha()]).unwrap();
            ([px(5, 5), px(200, 100), px(394, 194)], std::mem::take(&mut *ASKED_ONE.lock().unwrap()))
        };
        let green = [20, 200, 20, 255];
        // The resolution a picture says it is for (#2390): 96 a logical pixel's worth of its own
        // pixels, which are up to a quarter of a level finer than asked for.
        // An address with the resolution it says taken out again.
        let without_dpi = |u: &str| -> String {
            u.split('&').filter(|p| !p.starts_with("DPI=") && !p.starts_with("FORMAT_OPTIONS=dpi:")).collect::<Vec<_>>().join("&")
        };
        let dpi = |u: &str| -> Option<f64> {
            let d: f64 = u.split("&DPI=").nth(1)?.split('&').next()?.parse().ok()?;
            let ogc: f64 = u.split("FORMAT_OPTIONS=dpi:").nth(1)?.split('&').next()?.parse().ok()?;
            ((d * 25.4 / 0.28 / 96.0 - ogc).abs() <= 1.0).then_some(d)
        };
        // In Web Mercator.
        let mut m = Map::new("Map");
        m.graticule = false;
        let url = "https://one.test/merc/?SERVICE=WMS&VERSION=1.3.0&REQUEST=GetMap&LAYERS=a&STYLES=&CRS=EPSG:3857&BBOX={bbox-epsg-3857}&WIDTH=256&HEIGHT=256&FORMAT=image%2Fpng";
        m.tiles.push(TileLayer::new("WMS", TileKind::Raster, url));
        let (_, tiled) = at(&mut m, 30.0, 0.0);
        assert!(tiled.len() > 1 && tiled.iter().all(|u| u.contains("&WIDTH=256&HEIGHT=256&")), "{tiled:?}");
        // Tiles for the display's own pixels (#2390): 30 m a point is 15 a pixel at 2 a point,
        // zoom 13 (4.9 km tiles) rather than 12.
        let bbox_width = |u: &str| -> Option<f64> {
            let b: Vec<f64> = u.split("BBOX=").nth(1)?.split('&').next()?.split(',').filter_map(|v| v.parse().ok()).collect();
            Some(b.get(2)? - b.first()?)
        };
        let z13 = 2.0 * rustgis_tiles::template::HALF_WORLD / 8192.0;
        assert!(tiled.iter().all(|u| bbox_width(u).is_some_and(|w| (w - z13).abs() < 1.0)), "{tiled:?}");
        m.tiles[0].single_image = true;
        let (p, asked) = at(&mut m, 30.0, 0.0);
        assert_eq!(p, [green; 3], "the whole view drawn");
        // One picture, past the view, for the display's own pixels (200 × 100 logical pixels at
        // 2 a point: 768 × 512 with the margin), at their resolution (#2390).
        assert_eq!(asked.len(), 1, "{asked:?}");
        assert!(asked[0].contains("&CRS=EPSG:3857&BBOX=") && asked[0].contains("&WIDTH=768&HEIGHT=512&"), "{}", asked[0]);
        assert!(dpi(&asked[0]).is_some_and(|d| (192.0..229.0).contains(&d)), "{}", asked[0]);
        // A small pan: the same picture, from the cache.
        let (p, asked) = at(&mut m, 30.0, 300.0);
        assert_eq!((p, asked.len()), ([green; 3], 0));
        // Blended as tiny-skia doesn't (Color, #3998) with no memory for the picture that takes, it
        // isn't drawn and says so; in Normal, which takes none, it is, with nothing to say.
        use rustgis_map::effects::Blend;
        for (blend, said) in [(Blend::Color, Some("there isn't enough memory to blend its picture")), (Blend::Normal, None)] {
            m.tiles[0].blend = blend;
            let view = View {
                width: 200.0,
                height: 100.0,
                pixels_per_point: 2.0,
                camera: Camera { center: m.to_map(bern).unwrap(), res: 30.0, bearing: 0.0, pitch: 0.0 },
                sky: false,
            };
            let mut pm = tiny_skia::Pixmap::new(400, 200).unwrap();
            let request = crate::single_image::of(&m.tiles[0], 3857).unwrap();
            let limit = crate::shadow::PIXMAP_LIMIT.replace(Some(1));
            let drawn = crate::single_image::draw(&mut pm, &request, &m.tiles[0], &view, &rustgis_map::projection::Flat::Mercator);
            crate::shadow::PIXMAP_LIMIT.set(limit);
            assert_eq!(drawn, Some((false, said.map(str::to_string))), "{blend:?}");
            assert_eq!(pm.pixel(200, 100).unwrap().alpha() == 255, said.is_none(), "{blend:?}");
        }
        // A view whose picture would pass the most a service draws (1500 points at 2 a point:
        // 5632 pixels with the margin) is asked coarser, and says the resolution it came out at,
        // not the screen's.
        {
            let center = m.to_map(bern).unwrap();
            let view = View {
                width: 1500.0,
                height: 100.0,
                pixels_per_point: 2.0,
                camera: Camera { center, res: 30.0, bearing: 0.0, pitch: 0.0 },
                sky: false,
            };
            ASKED_ONE.lock().unwrap().clear();
            crate::render_png(&mut m, &view).unwrap();
            let asked = std::mem::take(&mut *ASKED_ONE.lock().unwrap());
            let said: Vec<f64> = asked.iter().filter_map(|u| dpi(u)).collect();
            assert!(said.len() == 1 && (135.0..162.0).contains(&said[0]), "{asked:?}");
        }
        // At one pixel a point the picture is asked for as before: its logical size, and no
        // resolution, though its pixel is rounded a little finer than asked.
        {
            let center = m.to_map(bern).unwrap();
            let view = View {
                width: 200.0,
                height: 100.0,
                pixels_per_point: 1.0,
                camera: Camera { center, res: 31.0, bearing: 0.0, pitch: 0.0 },
                sky: false,
            };
            ASKED_ONE.lock().unwrap().clear();
            crate::render_png(&mut m, &view).unwrap();
            let asked = std::mem::take(&mut *ASKED_ONE.lock().unwrap());
            assert!(asked.len() == 1 && asked[0].contains("&WIDTH=512&HEIGHT=256&") && !asked[0].contains("DPI"), "{asked:?}");
        }
        // A service refusing a picture too large: asked again smaller, and not taken to refuse
        // the resolution (the size was refused).
        {
            let mut m = Map::new("Map");
            m.graticule = false;
            let mut t = TileLayer::new("WMS", TileKind::Raster, url.replace("one.test/merc/", "one.test/max2048/"));
            t.single_image = true;
            m.tiles.push(t);
            let center = m.to_map(bern).unwrap();
            let view = View {
                width: 1500.0,
                height: 100.0,
                pixels_per_point: 2.0,
                camera: Camera { center, res: 30.0, bearing: 0.0, pitch: 0.0 },
                sky: false,
            };
            ASKED_ONE.lock().unwrap().clear();
            crate::render_png(&mut m, &view).unwrap();
            let asked = std::mem::take(&mut *ASKED_ONE.lock().unwrap());
            let width = |u: &String| u.split("&WIDTH=").nth(1).and_then(|w| w.split('&').next()?.parse::<u32>().ok());
            // With its resolution, without, then at most 2048 pixels a side.
            assert_eq!(asked.len(), 3, "{asked:?}");
            assert!(dpi(&asked[0]).is_some() && asked[1] == without_dpi(&asked[0]), "{asked:?}");
            assert!(width(&asked[2]).is_some_and(|w| (1..=2048).contains(&w)), "{asked:?}");
            // Its resolution wasn't what was refused: a view whose picture fits still says it.
            let narrow = View { width: 200.0, ..view };
            ASKED_ONE.lock().unwrap().clear();
            crate::render_png(&mut m, &narrow).unwrap();
            let asked = std::mem::take(&mut *ASKED_ONE.lock().unwrap());
            assert!(asked.len() == 1 && dpi(&asked[0]).is_some(), "{asked:?}");
        }
        // A view whose HiDPI picture is over 2048 pixels but whose standard one isn't (700 points
        // at 2 a point): asked at most 2048 pixels a side, still sharper than a standard screen's
        // and saying its resolution, not at a standard screen's detail.
        {
            let mut m = Map::new("Map");
            m.graticule = false;
            // An address of its own: the layer before is kept to 2048 pixels for a while.
            let mut t = TileLayer::new("WMS", TileKind::Raster, url.replace("one.test/merc/", "one.test/max2048/b/"));
            t.single_image = true;
            m.tiles.push(t);
            let center = m.to_map(bern).unwrap();
            let view = View {
                width: 700.0,
                height: 100.0,
                pixels_per_point: 2.0,
                camera: Camera { center, res: 30.0, bearing: 0.0, pitch: 0.0 },
                sky: false,
            };
            ASKED_ONE.lock().unwrap().clear();
            crate::render_png(&mut m, &view).unwrap();
            let asked = std::mem::take(&mut *ASKED_ONE.lock().unwrap());
            let width = |u: &String| u.split("&WIDTH=").nth(1).and_then(|w| w.split('&').next()?.parse::<u32>().ok());
            assert!(asked.len() == 3 && width(&asked[0]) > Some(2048), "{asked:?}");
            assert!(width(&asked[2]).is_some_and(|w| w > 1280 && w <= 2048) && dpi(&asked[2]).is_some(), "{asked:?}");
        }
        // A service down for a while fails the picture with its resolution and without: once it
        // is back, the next picture says its resolution again (it wasn't what was refused).
        {
            let mut m = Map::new("Map");
            m.graticule = false;
            let mut t = TileLayer::new("WMS", TileKind::Raster, url.replace("one.test/merc/", "one.test/down/"));
            t.single_image = true;
            m.tiles.push(t);
            ONE_DOWN.store(true, std::sync::atomic::Ordering::Relaxed);
            let (_, asked) = at(&mut m, 30.0, 0.0);
            ONE_DOWN.store(false, std::sync::atomic::Ordering::Relaxed);
            // Its picture with the resolution and without, then its tiles.
            assert!(asked.len() > 2 && dpi(&asked[0]).is_some() && asked[1] == without_dpi(&asked[0]), "{asked:?}");
            let (p, asked) = at(&mut m, 30.0, 50_000.0);
            assert!(p == [green; 3] && asked.len() == 1 && dpi(&asked[0]).is_some(), "{asked:?}");
        }
        // A service drawing no picture over 1024 pixels a side: the sharp picture fails with its
        // resolution and without, and the picture at a standard screen's detail draws, as on main.
        {
            let mut m = Map::new("Map");
            m.graticule = false;
            let mut t = TileLayer::new("WMS", TileKind::Raster, url.replace("one.test/merc/", "one.test/max1024/"));
            t.single_image = true;
            m.tiles.push(t);
            let center = m.to_map(bern).unwrap();
            let view = View {
                width: 400.0,
                height: 100.0,
                pixels_per_point: 2.0,
                camera: Camera { center, res: 30.0, bearing: 0.0, pitch: 0.0 },
                sky: false,
            };
            ASKED_ONE.lock().unwrap().clear();
            let png = crate::render_png(&mut m, &view).unwrap();
            let asked = std::mem::take(&mut *ASKED_ONE.lock().unwrap());
            let pm = tiny_skia::Pixmap::decode_png(&png).unwrap();
            let p = pm.pixel(400, 100).map(|p| [p.red(), p.green(), p.blue(), p.alpha()]).unwrap();
            assert!(p == green && asked.len() == 3, "{p:?} {asked:?}");
            assert!(dpi(&asked[0]).is_some() && asked[1] == without_dpi(&asked[0]), "{asked:?}");
            assert!(asked[2].contains("&WIDTH=768&") && !asked[2].contains("DPI="), "{asked:?}");
            // And for a while: a panned view asks for the standard screen's picture at once.
            let view = View { camera: Camera { center: Coord::new(center.x + 50_000.0, center.y), ..view.camera }, ..view };
            ASKED_ONE.lock().unwrap().clear();
            crate::render_png(&mut m, &view).unwrap();
            let asked = std::mem::take(&mut *ASKED_ONE.lock().unwrap());
            assert!(asked.len() == 1 && asked[0].contains("&WIDTH=768&"), "{asked:?}");
            // A narrower view's HiDPI picture (768 pixels) is smaller than the one refused: asked
            // sharp again, with its resolution, and drawn.
            let view = View { width: 200.0, camera: Camera { center: Coord::new(center.x + 100_000.0, center.y), ..view.camera }, ..view };
            ASKED_ONE.lock().unwrap().clear();
            crate::render_png(&mut m, &view).unwrap();
            let asked = std::mem::take(&mut *ASKED_ONE.lock().unwrap());
            assert!(asked.len() == 1 && asked[0].contains("&WIDTH=768&") && dpi(&asked[0]).is_some(), "{asked:?}");
            // A tall view's HiDPI picture (512 × 1536), narrower than the refused one (1536 × 512)
            // though as long: asked sharp again.
            let view = View {
                width: 100.0,
                height: 400.0,
                camera: Camera { center: Coord::new(center.x + 150_000.0, center.y), ..view.camera },
                ..view
            };
            ASKED_ONE.lock().unwrap().clear();
            crate::render_png(&mut m, &view).unwrap();
            let asked = std::mem::take(&mut *ASKED_ONE.lock().unwrap());
            assert!(asked.len() == 1 && asked[0].contains("&WIDTH=512&HEIGHT=1536&") && dpi(&asked[0]).is_some(), "{asked:?}");
        }
        // A passing failure (a 503) of the HiDPI picture with its resolution and without: the
        // standard screen's picture draws for that frame, but nothing is kept, so the next view's
        // HiDPI picture is asked again.
        {
            let mut m = Map::new("Map");
            m.graticule = false;
            let mut t = TileLayer::new("WMS", TileKind::Raster, url.replace("one.test/merc/", "one.test/busy-big/"));
            t.single_image = true;
            m.tiles.push(t);
            let center = m.to_map(bern).unwrap();
            let view = View {
                width: 400.0,
                height: 100.0,
                pixels_per_point: 2.0,
                camera: Camera { center, res: 30.0, bearing: 0.0, pitch: 0.0 },
                sky: false,
            };
            ASKED_ONE.lock().unwrap().clear();
            let png = crate::render_png(&mut m, &view).unwrap();
            let asked = std::mem::take(&mut *ASKED_ONE.lock().unwrap());
            let pm = tiny_skia::Pixmap::decode_png(&png).unwrap();
            let p = pm.pixel(400, 100).map(|p| [p.red(), p.green(), p.blue(), p.alpha()]).unwrap();
            assert!(p == green && asked.len() == 3, "{p:?} {asked:?}");
            assert!(asked[1] == without_dpi(&asked[0]) && asked[2].contains("&WIDTH=768&"), "{asked:?}");
            let view = View { camera: Camera { center: Coord::new(center.x + 50_000.0, center.y), ..view.camera }, ..view };
            ASKED_ONE.lock().unwrap().clear();
            crate::render_png(&mut m, &view).unwrap();
            let asked = std::mem::take(&mut *ASKED_ONE.lock().unwrap());
            assert!(asked.first().is_some_and(|u| dpi(u).is_some() && u.contains("&WIDTH=1536&")), "{asked:?}");
        }
        // A WMS exception sent as a document for the resolution: a refusal, so the picture without
        // it draws and the layer is asked without it for a while.
        {
            let mut m = Map::new("Map");
            m.graticule = false;
            let mut t = TileLayer::new("WMS", TileKind::Raster, url.replace("one.test/merc/", "one.test/xml-dpi/"));
            t.single_image = true;
            m.tiles.push(t);
            let (p, asked) = at(&mut m, 30.0, 0.0);
            assert!(p == [green; 3] && asked.len() == 2 && asked[1] == without_dpi(&asked[0]), "{asked:?}");
            let (p, asked) = at(&mut m, 30.0, 50_000.0);
            assert!(p == [green; 3] && asked.len() == 1 && !asked[0].contains("DPI="), "{asked:?}");
        }
        // Empty answers to the HiDPI picture with its resolution and without: the standard
        // screen's picture draws.
        {
            let mut m = Map::new("Map");
            m.graticule = false;
            let mut t = TileLayer::new("WMS", TileKind::Raster, url.replace("one.test/merc/", "one.test/empty-big/"));
            t.single_image = true;
            m.tiles.push(t);
            let center = m.to_map(bern).unwrap();
            let view = View {
                width: 400.0,
                height: 100.0,
                pixels_per_point: 2.0,
                camera: Camera { center, res: 30.0, bearing: 0.0, pitch: 0.0 },
                sky: false,
            };
            ASKED_ONE.lock().unwrap().clear();
            let png = crate::render_png(&mut m, &view).unwrap();
            let asked = std::mem::take(&mut *ASKED_ONE.lock().unwrap());
            let pm = tiny_skia::Pixmap::decode_png(&png).unwrap();
            let p = pm.pixel(400, 100).map(|p| [p.red(), p.green(), p.blue(), p.alpha()]).unwrap();
            assert!(p == green && asked.len() == 3 && asked[2].contains("&WIDTH=768&"), "{p:?} {asked:?}");
        }
        // Empty answers over 2048 pixels: the picture of at most 2048 pixels is asked this frame
        // and draws, and nothing is kept (the next view asks its full size first again).
        {
            let mut m = Map::new("Map");
            m.graticule = false;
            let mut t = TileLayer::new("WMS", TileKind::Raster, url.replace("one.test/merc/", "one.test/empty2048/"));
            t.single_image = true;
            m.tiles.push(t);
            let center = m.to_map(bern).unwrap();
            let view = View {
                width: 1500.0,
                height: 100.0,
                pixels_per_point: 2.0,
                camera: Camera { center, res: 30.0, bearing: 0.0, pitch: 0.0 },
                sky: false,
            };
            let width = |u: &String| u.split("&WIDTH=").nth(1).and_then(|w| w.split('&').next()?.parse::<u32>().ok());
            ASKED_ONE.lock().unwrap().clear();
            let png = crate::render_png(&mut m, &view).unwrap();
            let asked = std::mem::take(&mut *ASKED_ONE.lock().unwrap());
            let pm = tiny_skia::Pixmap::decode_png(&png).unwrap();
            let p = pm.pixel(1500, 100).map(|p| [p.red(), p.green(), p.blue(), p.alpha()]).unwrap();
            assert!(p == green && asked.len() == 3, "{p:?} {asked:?}");
            assert!(width(&asked[2]).is_some_and(|w| (1..=2048).contains(&w)), "{asked:?}");
            let view = View { camera: Camera { center: Coord::new(center.x + 200_000.0, center.y), ..view.camera }, ..view };
            ASKED_ONE.lock().unwrap().clear();
            crate::render_png(&mut m, &view).unwrap();
            let asked = std::mem::take(&mut *ASKED_ONE.lock().unwrap());
            assert!(asked.first().and_then(width).is_some_and(|w| w > 2048), "{asked:?}");
        }
        // An empty answer to a standard screen's picture is "nothing here", as before: one
        // request, no tiles asked.
        {
            let mut m = Map::new("Map");
            m.graticule = false;
            let mut t = TileLayer::new("WMS", TileKind::Raster, url.replace("one.test/merc/", "one.test/empty-all/"));
            t.single_image = true;
            m.tiles.push(t);
            let center = m.to_map(bern).unwrap();
            let view = View {
                width: 200.0,
                height: 100.0,
                pixels_per_point: 1.0,
                camera: Camera { center, res: 30.0, bearing: 0.0, pitch: 0.0 },
                sky: false,
            };
            ASKED_ONE.lock().unwrap().clear();
            crate::render_png(&mut m, &view).unwrap();
            let asked = std::mem::take(&mut *ASKED_ONE.lock().unwrap());
            assert_eq!(asked.len(), 1, "{asked:?}");
        }
        // An empty answer to the picture with its resolution: asked again without it, and drawn.
        {
            let mut m = Map::new("Map");
            m.graticule = false;
            let mut t = TileLayer::new("WMS", TileKind::Raster, url.replace("one.test/merc/", "one.test/empty-dpi/"));
            t.single_image = true;
            m.tiles.push(t);
            let (p, asked) = at(&mut m, 30.0, 0.0);
            assert!(p == [green; 3] && asked.len() == 2 && asked[1] == without_dpi(&asked[0]), "{asked:?}");
        }
        // A passing failure (a 503) of the picture with its resolution, the one without drawing:
        // the resolution wasn't refused, so the next picture says it again.
        {
            let mut m = Map::new("Map");
            m.graticule = false;
            let mut t = TileLayer::new("WMS", TileKind::Raster, url.replace("one.test/merc/", "one.test/busy-dpi/"));
            t.single_image = true;
            m.tiles.push(t);
            let (p, asked) = at(&mut m, 30.0, 0.0);
            assert!(p == [green; 3] && asked.len() == 2 && asked[1] == without_dpi(&asked[0]), "{asked:?}");
            let (_, asked) = at(&mut m, 30.0, 50_000.0);
            assert!(asked.first().is_some_and(|u| dpi(u).is_some()), "{asked:?}");
        }
        // A service refusing the resolution: asked again without it, and drawn so.
        {
            let mut m = Map::new("Map");
            m.graticule = false;
            let mut t = TileLayer::new("WMS", TileKind::Raster, url.replace("one.test/merc/", "one.test/no-dpi/"));
            t.single_image = true;
            m.tiles.push(t);
            let (p, asked) = at(&mut m, 30.0, 0.0);
            assert_eq!(p, [green; 3], "{asked:?}");
            assert!(asked.len() == 2 && asked[0].contains("DPI=") && !asked[1].contains("DPI="), "{asked:?}");
            assert!(asked[1].contains("&WIDTH=768&HEIGHT=512&"), "at the same size: {asked:?}");
            // And so for a while after: not asked with it again.
            let (p, asked) = at(&mut m, 30.0, 5000.0);
            assert!(p == [green; 3] && asked.iter().all(|u| !u.contains("DPI=")), "{asked:?}");
        }
        // Closer in than its finest zoom (10: 153 m a pixel), its picture there stretched, as its
        // finest tiles are: fewer pixels for the same view.
        m.tiles[0].max_zoom = 10;
        let (p, asked) = at(&mut m, 30.0, 0.0);
        assert_eq!((p, asked.len()), ([green; 3], 1));
        assert!(asked[0].contains("&WIDTH=256&HEIGHT=256&"), "{}", asked[0]);
        assert!(!asked[0].contains("DPI"), "a stretched picture is asked at its own resolution: {}", asked[0]);
        // Zoomed out past its coarsest zoom: nothing asked, nothing drawn.
        m.tiles[0].max_zoom = 19;
        m.tiles[0].min_zoom = 15;
        let (p, asked) = at(&mut m, 30.0, 0.0);
        assert!(p[1] != green && asked.is_empty(), "{p:?} {asked:?}");
        // A service drawing no picture larger than a tile: its tiles, after its picture failed,
        // and at once though a fetch of another's is still under way.
        let _ = rustgis_tiles::cache::get("https://stuck.test/0.png", rustgis_tiles::cache::Want::Image);
        let mut m = Map::new("Map");
        m.graticule = false;
        let mut t = TileLayer::new("WMS", TileKind::Raster, url.replace("one.test/merc/", "one.test/tiles-only/"));
        t.single_image = true;
        m.tiles.push(t);
        let t0 = std::time::Instant::now();
        let (p, asked) = at(&mut m, 30.0, 0.0);
        let took = t0.elapsed();
        for done in std::mem::take(&mut *STUCK.lock().unwrap()) {
            done(Err("404".into()));
        }
        assert_eq!(p, [green; 3], "drawn in tiles");
        assert!(took < std::time::Duration::from_secs(10), "waited {took:?} for another's fetch");
        assert!(asked.iter().any(|u| u.contains("&WIDTH=768&HEIGHT=512&")), "its picture asked first: {asked:?}");
        // In a system of its own, on a map in it.
        let lv95 = System { epsg: 2056, name: "EPSG:2056".into(), lat_first: false };
        let wms = Warp { epsg: 2056, grid: Grid::Map { lat_first: false }, area: Some([5.9, 45.8, 10.5, 47.8]), systems: vec![lv95] }.address(
            "https://one.test/lv95/?SERVICE=WMS&VERSION=1.3.0&REQUEST=GetMap&LAYERS=a&STYLES=&CRS={ncrs}&BBOX={nbbox}&WIDTH={nw}&HEIGHT={nh}",
        );
        let mut m = Map::new("Map");
        m.graticule = false;
        m.set_projection(Projection::Custom("EPSG:2056".into()));
        let mut t = TileLayer::new("WMS", TileKind::Raster, wms);
        t.single_image = true;
        m.tiles.push(t);
        let (p, asked) = at(&mut m, 5.0, 0.0);
        assert_eq!(p, [green; 3]);
        assert_eq!(asked.len(), 1, "{asked:?}");
        assert!(asked[0].contains("&CRS=EPSG:2056&BBOX=2") && asked[0].contains("&WIDTH=768&HEIGHT=512&DPI="), "{}", asked[0]);
        assert!(dpi(&asked[0]).is_some_and(|d| (192.0..229.0).contains(&d)), "{}", asked[0]);
    }

    /// Turning the map round asks a single picture layer for a picture or two, not one every few
    /// degrees (the turned view's box widens and narrows as it turns): a picture holding the
    /// view at its detail is drawn again.
    #[test]
    fn a_turning_map_asks_for_a_picture_or_two() {
        let _one = ONE_TEST.lock().unwrap_or_else(|e| e.into_inner());
        use rustgis_data::ogc::warp::{Grid, System, Warp};
        serve();
        let bern = Coord::new(7.4474, 46.948);
        let turned = |m: &mut Map, res: f64, bearing: f64| {
            let center = m.to_map(bern).unwrap();
            let view = View {
                width: 200.0,
                height: 100.0,
                pixels_per_point: 2.0,
                camera: Camera { center, res, bearing, pitch: 0.0 },
                sky: false,
            };
            ASKED_ONE.lock().unwrap().clear();
            let png = crate::render_png(m, &view).unwrap();
            let pm = tiny_skia::Pixmap::decode_png(&png).unwrap();
            let px = |x, y| pm.pixel(x, y).map(|p| [p.red(), p.green(), p.blue(), p.alpha()]).unwrap();
            ([px(1, 1), px(200, 100), px(398, 198)], std::mem::take(&mut *ASKED_ONE.lock().unwrap()))
        };
        let green = [20, 200, 20, 255];
        let merc = "https://one.test/merc/?SERVICE=WMS&VERSION=1.3.0&REQUEST=GetMap&LAYERS=turn&STYLES=&CRS=EPSG:3857&BBOX={bbox-epsg-3857}&WIDTH=256&HEIGHT=256&FORMAT=image%2Fpng";
        let lv95 = System { epsg: 2056, name: "EPSG:2056".into(), lat_first: false };
        let own = Warp { epsg: 2056, grid: Grid::Map { lat_first: false }, area: Some([5.9, 45.8, 10.5, 47.8]), systems: vec![lv95] }.address(
            "https://one.test/lv95/?SERVICE=WMS&VERSION=1.3.0&REQUEST=GetMap&LAYERS=turn&STYLES=&CRS={ncrs}&BBOX={nbbox}&WIDTH={nw}&HEIGHT={nh}",
        );
        for (projection, url, res) in
            [(Projection::WebMercator, merc.to_string(), 30.0), (Projection::Custom("EPSG:2056".into()), own, 5.0)]
        {
            let mut m = Map::new("Map");
            m.graticule = false;
            m.set_projection(projection);
            let mut t = TileLayer::new("WMS", TileKind::Raster, url);
            t.single_image = true;
            m.tiles.push(t);
            let (p, asked) = turned(&mut m, res, 0.0);
            assert_eq!((p, asked.len()), ([green; 3], 1), "{asked:?}");
            let mut all = Vec::new();
            for step in 0..120 {
                let (p, asked) = turned(&mut m, res, 0.5 + f64::from(step) * 3.0);
                assert_eq!(p, [green; 3], "{step}");
                all.extend(asked);
            }
            assert!(all.len() <= 2, "{all:?}");
        }
    }

    /// A tile layer draws at its place in the drawing order (#808): under all the map's layers
    /// without one (as every tile layer did), over the layer it's placed over, and under a layer
    /// added later.
    #[test]
    fn tile_layers_draw_at_their_place_among_the_layers() {
        use rustgis_data::{Dataset, Geometry, GeometryType};
        serve();
        let mut m = Map::new("Map");
        m.graticule = false;
        let square = |m: &mut Map, name: &str, rgb: (u8, u8, u8)| {
            let mut d = Dataset::new(name, GeometryType::Polygon, vec![]);
            let ring =
                vec![Coord::new(0.0, 40.0), Coord::new(20.0, 40.0), Coord::new(20.0, 60.0), Coord::new(0.0, 60.0), Coord::new(0.0, 40.0)];
            d.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
            let id = m.add_dataset(d);
            if let Some(l) = m.layer_mut(id) {
                let mut s = l.renderer.base_symbol();
                s.fill = rustgis_map::Rgba::rgb(rgb.0, rgb.1, rgb.2);
                s.stroke = s.fill;
                l.renderer = rustgis_map::Renderer::Single(s);
            }
            id
        };
        let green = square(&mut m, "Green", (20, 200, 20));
        m.tiles.push(TileLayer::new("Red", TileKind::Raster, "https://tiles.test/red/{z}/{x}/{y}.png"));
        assert_eq!(pixel(&mut m), [20, 200, 20, 255], "under the layers");
        m.tiles[0].over = Some(green);
        assert_eq!(pixel(&mut m), [220, 20, 20, 255], "over the layer it's placed over");
        square(&mut m, "Blue", (20, 20, 200));
        assert_eq!(pixel(&mut m), [20, 20, 200, 255], "under a layer added after it");
        // A layer it names that the map no longer has: under them all.
        m.tiles[0].over = Some(9999);
        assert_eq!(pixel(&mut m), [20, 20, 200, 255]);
    }

    /// A tile layer masked by a polygon layer (#2530) draws only inside its shapes, as a masked
    /// layer does, the mask layer hidden or not; without a polygon layer of that name, whole.
    #[test]
    fn a_masked_tile_layer_draws_only_inside_its_masks_polygons() {
        use rustgis_data::{Dataset, Geometry, GeometryType};
        serve();
        let mut m = Map::new("Map");
        m.graticule = false;
        // The view's western half, from 10°E (its middle) westward.
        let mut d = Dataset::new("Area", GeometryType::Polygon, vec![]);
        let ring =
            vec![Coord::new(0.0, 40.0), Coord::new(10.0, 40.0), Coord::new(10.0, 60.0), Coord::new(0.0, 60.0), Coord::new(0.0, 40.0)];
        d.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
        let area = m.add_dataset(d);
        m.layer_mut(area).unwrap().visible = false;
        let at = |m: &mut Map| {
            let camera = Camera { center: lonlat_to_merc(Coord::new(10.0, 50.0)), res: 2000.0, bearing: 0.0, pitch: 0.0 };
            let view = View { width: 200.0, height: 100.0, pixels_per_point: 1.0, camera, sky: false };
            let pm = tiny_skia::Pixmap::decode_png(&crate::render_png(m, &view).unwrap()).unwrap();
            let rgba = |x, y| pm.pixel(x, y).map(|p| [p.red(), p.green(), p.blue(), p.alpha()]).unwrap();
            (rgba(40, 50), rgba(160, 50))
        };
        let (_, bare) = at(&mut m);
        assert_ne!(bare, [220, 20, 20, 255]);
        m.tiles.push(TileLayer::new("Red", TileKind::Raster, "https://tiles.test/red/{z}/{x}/{y}.png"));
        assert_eq!(at(&mut m), ([220, 20, 20, 255], [220, 20, 20, 255]), "unmasked, whole");
        m.tiles[0].mask = Some("area".into());
        assert_eq!(at(&mut m), ([220, 20, 20, 255], bare), "inside the mask and not outside it");
        m.layer_mut(area).unwrap().visible = true;
        assert_eq!(at(&mut m).1, bare, "the mask layer shown");
        m.layer_mut(area).unwrap().visible = false;
        m.tiles[0].mask = Some("Nowhere".into());
        assert_eq!(at(&mut m), ([220, 20, 20, 255], [220, 20, 20, 255]), "no such polygon layer: whole");
        // A tone masked by it (#5200) greys one side of its shapes, on the globe too.
        m.tiles[0].mask = None;
        for (globe, inside) in [(false, true), (false, false), (true, true), (true, false)] {
            m.set_projection(if globe { Projection::Globe } else { Projection::WebMercator });
            let mask = rustgis_map::effects::ToneMask { layer: "Area".into(), inside, feather: 0.0 };
            m.tiles[0].tone = Some(rustgis_map::effects::Tone { saturation: -100.0, mask: Some(mask), ..Default::default() });
            let grey = |c: [u8; 4]| c[0] == c[1] && c[1] == c[2];
            let (west, east) = at(&mut m);
            assert_eq!((grey(west), grey(east)), (inside, !inside), "globe {globe}: {west:?} {east:?}");
            let other = if inside { east } else { west };
            assert!(other[0] > 200, "red as it was: {other:?}");
        }
    }

    /// A tile layer in a tone of its own (#5200) is grey, over another left as it was: on pixels,
    /// on the globe, and in the window's scene, where it is a picture over the other's live tiles.
    #[test]
    fn a_greyed_tile_layer_leaves_the_others_alone() {
        use crate::gpu_scene::DrawCmd;
        serve();
        let mut m = Map::new("Map");
        m.graticule = false;
        m.tiles.push(TileLayer::new("Red", TileKind::Raster, "https://tiles.test/red/{z}/{x}/{y}.png"));
        m.tiles.push(TileLayer::new("Green", TileKind::Raster, "https://tiles.test/green/{z}/{x}/{y}.png"));
        let grey = rustgis_map::effects::Tone { saturation: -100.0, ..Default::default() };
        m.tiles[1].tone = Some(grey.clone());
        assert_eq!(pixel(&mut m), [220, 20, 20, 255], "the layer beneath is toned, not this one");
        m.tiles[1].tone = None;
        m.tiles[0].tone = Some(grey);
        let l = (0.2126f32 * 220.0 + 0.7874 * 20.0).round() as u8;
        assert_eq!(pixel(&mut m), [l, l, l, 255]);
        m.tiles[0].opacity = 0.5;
        let p = pixel(&mut m);
        assert!(p[1] > p[0] + 20, "the green shows through as it was: {p:?}");
        m.tiles[0].opacity = 1.0;
        m.projection = Projection::Globe;
        let p = pixel(&mut m);
        assert!(p[0] == p[1] && p[1] == p[2] && p[3] == 255, "{p:?}");
        m.projection = Projection::WebMercator;
        let camera = Camera { center: lonlat_to_merc(Coord::new(10.0, 50.0)), res: 2000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 200.0, height: 100.0, pixels_per_point: 1.0, camera, sky: false };
        let Some(crate::RenderOutput::Gpu(scene)) = crate::render_backend(&mut m, &view, crate::Backend::GpuLive) else {
            panic!("gpu scene")
        };
        let live = |c: &&DrawCmd| matches!(c, DrawCmd::LiveTiles { .. });
        assert_eq!(scene.cmds.iter().filter(live).count(), 1, "the green one");
        let Some(DrawCmd::Image { pixmap, .. }) = scene.cmds.last() else { panic!("the toned one is a picture, on top") };
        assert_eq!(pixmap.pixel(100, 50).map(|p| [p.red(), p.green(), p.blue(), p.alpha()]), Some([l, l, l, 255]));
    }

    /// A tile layer that multiplies what is beneath it multiplies a toned one (#5200) on Web
    /// Mercator, on the globe and in another system, where tile layers drawn together blend in one
    /// mosaic: under a tone too slight to see, the picture is the one without it.
    #[test]
    fn a_blended_tile_layer_over_a_toned_one_keeps_its_blend() {
        serve();
        let mut m = Map::new("Map");
        m.graticule = false;
        let mut green = TileLayer::new("Green", TileKind::Raster, "https://tiles.test/green/{z}/{x}/{y}.png");
        green.blend = rustgis_map::effects::Blend::Multiply;
        m.tiles.push(green);
        m.tiles.push(TileLayer::new("Red", TileKind::Raster, "https://tiles.test/red/{z}/{x}/{y}.png"));
        let slight = rustgis_map::effects::Tone { saturation: -1.0, ..Default::default() };
        for projection in [Projection::WebMercator, Projection::Globe, Projection::Custom("EPSG:3035".into())] {
            m.set_projection(projection.clone());
            let near = |m: &mut Map, what: &str| {
                let last = m.tiles.len() - 1;
                m.tiles[last].tone = None;
                let plain = pixel(m);
                assert!(plain[0] < 60 && plain[1] < 60, "{what}, {projection:?}: green multiplied with red: {plain:?}");
                m.tiles[last].tone = Some(slight.clone());
                let p = pixel(m);
                assert!((0..3).all(|c| p[c].abs_diff(plain[c]) <= 3), "{what}, {projection:?}: {p:?}, not {plain:?}");
            };
            near(&mut m, "right over it");
            m.tiles.insert(1, TileLayer::new("Between", TileKind::Raster, "https://tiles.test/red/{z}/{x}/{y}.png"));
            near(&mut m, "over one between them");
            m.tiles.remove(1);
        }
    }

    /// With no memory to blend it a tile layer isn't drawn as if it were Normal: it is left out,
    /// and said (#3998).
    #[test]
    fn a_tile_layer_with_no_memory_to_blend_it_is_left_out_and_said() {
        use super::{Flat, Pixmap, Place, draw};
        use rustgis_map::effects::Blend;
        serve();
        let mut m = Map::new("Map");
        m.tiles.push(TileLayer::new("Red", TileKind::Raster, "https://tiles.test/red/{z}/{x}/{y}.png"));
        pixel(&mut m);
        let camera = Camera { center: lonlat_to_merc(Coord::new(10.0, 50.0)), res: 2000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 200.0, height: 100.0, pixels_per_point: 1.0, camera, sky: false };
        let drawn = |m: &Map, limit| {
            let mut pm = Pixmap::new(200, 100).unwrap();
            let before = crate::shadow::PIXMAP_LIMIT.replace(limit);
            let out = draw(&mut pm, m, &[0], &view, Place::Flat(&Flat::Mercator, ""), false, None);
            crate::shadow::PIXMAP_LIMIT.set(before);
            (pm.pixel(100, 50).unwrap().alpha(), out.errors)
        };
        for blend in [Blend::Color, Blend::Multiply] {
            m.tiles[0].blend = blend;
            assert_eq!(drawn(&m, None), (255, Vec::new()), "{blend:?}");
            assert_eq!(drawn(&m, Some(1)), (0, vec!["Red: there isn't enough memory to blend its picture".to_string()]), "{blend:?}");
        }
        m.tiles[0].blend = Blend::Normal;
        assert_eq!(drawn(&m, Some(1)), (255, Vec::new()));
    }

    /// So does one over a masked tile layer (#2530), which is drawn alone too.
    #[test]
    fn a_blended_tile_layer_over_a_masked_one_keeps_its_blend_on_the_globe() {
        use rustgis_data::{Dataset, Geometry, GeometryType};
        serve();
        let mut m = Map::new("Map");
        m.graticule = false;
        m.projection = Projection::Globe;
        // A mask over the whole view.
        let mut d = Dataset::new("Wide", GeometryType::Polygon, vec![]);
        let ring = [(-30.0, 20.0), (50.0, 20.0), (50.0, 75.0), (-30.0, 75.0), (-30.0, 20.0)].map(|(x, y)| Coord::new(x, y)).to_vec();
        d.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
        let wide = m.add_dataset(d);
        m.layer_mut(wide).unwrap().visible = false;
        let mut green = TileLayer::new("Green", TileKind::Raster, "https://tiles.test/green/{z}/{x}/{y}.png");
        green.blend = rustgis_map::effects::Blend::Multiply;
        m.tiles.push(green);
        m.tiles.push(TileLayer::new("Red", TileKind::Raster, "https://tiles.test/red/{z}/{x}/{y}.png"));
        let plain = pixel(&mut m);
        assert!(plain[0] < 60 && plain[1] < 60, "green multiplied with red: {plain:?}");
        m.tiles[1].mask = Some("Wide".into());
        let p = pixel(&mut m);
        assert!((0..3).all(|c| p[c].abs_diff(plain[c]) <= 3), "{p:?}, not {plain:?}");
    }

    /// A toned tile layer that is see-through altogether makes no picture for the window (#5200).
    #[test]
    fn a_toned_tile_layer_of_no_opacity_makes_no_picture() {
        serve();
        let mut m = Map::new("Map");
        m.graticule = false;
        m.basemap = rustgis_map::Basemap::Blank;
        let mut red = TileLayer::new("Red", TileKind::Raster, "https://tiles.test/red/{z}/{x}/{y}.png");
        red.opacity = 0.0;
        red.tone = Some(rustgis_map::effects::Tone { saturation: -100.0, ..Default::default() });
        m.tiles.push(red);
        let camera = Camera { center: lonlat_to_merc(Coord::new(10.0, 50.0)), res: 2000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 200.0, height: 100.0, pixels_per_point: 1.0, camera, sky: false };
        let Some(crate::RenderOutput::Gpu(scene)) = crate::render_backend(&mut m, &view, crate::Backend::GpuLive) else {
            panic!("gpu scene")
        };
        assert!(!scene.cmds.iter().any(|c| matches!(c, crate::gpu_scene::DrawCmd::Image { .. })));
    }

    /// A toned layer's labels, their halos and their icons take its tone, each icon's picture once.
    #[test]
    fn a_toned_layers_labels_take_the_tone() {
        use super::{Arc, PlacedIcon, PlacedLabel, Rgba, TileOutput};
        let mut picture = tiny_skia::Pixmap::new(2, 2).unwrap();
        picture.fill(tiny_skia::Color::from_rgba8(220, 20, 20, 255));
        let image = Arc::new(picture);
        let icon = PlacedIcon { image: Arc::clone(&image), x: 0.0, y: 0.0, w: 2.0, h: 2.0, angle: None, alpha: 1.0 };
        let label = PlacedLabel {
            color: Rgba([220, 20, 20, 128]),
            halo: Some(Rgba([220, 20, 20, 200])),
            icon: Some(icon),
            ..crate::tests::label("Hoek", 5.0, None, 0.0)
        };
        let mut out = TileOutput { labels: vec![(label.clone(), 0.0), (label, 1.0)], ..Default::default() };
        let grey = rustgis_map::effects::Tone { saturation: -100.0, ..Default::default() };
        out.tone(crate::post::Adjust::of(Some(&grey)).unwrap(), |_| 255);
        let icons: Vec<_> = out.labels.iter().filter_map(|(l, _)| l.icon.as_ref()).map(|i| Arc::clone(&i.image)).collect();
        assert!(Arc::ptr_eq(&icons[0], &icons[1]));
        assert_eq!(icons[0].pixel(1, 1).map(|p| (p.red(), p.green(), p.blue(), p.alpha())), Some((63, 63, 63, 255)));
        assert_eq!((out.labels[0].0.color, out.labels[0].0.halo), (Rgba([63, 63, 63, 128]), Some(Rgba([63, 63, 63, 200]))));
        assert_eq!(image.pixel(0, 0).map(|p| p.red()), Some(220), "the kept icon is as it was");
        // By the share at each one's anchor.
        let at = |x: f32| (PlacedLabel { x, ..crate::tests::label("Hoek", 5.0, None, 0.0) }, 0.0);
        let mut out = TileOutput { labels: vec![at(10.0), at(90.0)], ..Default::default() };
        out.labels.iter_mut().for_each(|(l, _)| l.color = Rgba([220, 20, 20, 255]));
        out.tone(crate::post::Adjust::of(Some(&grey)).unwrap(), |l| if l.x < 50.0 { 0 } else { 255 });
        assert_eq!(out.labels.iter().map(|(l, _)| l.color.0[0]).collect::<Vec<_>>(), [220, 63]);
    }

    /// A masked tile layer (#2530) leaves the other tile layers drawn together as without it: on
    /// the globe, one blended over another (Multiply) keeps its blend in their mosaic.
    #[test]
    fn a_masked_tile_layer_leaves_the_others_blending_together() {
        use rustgis_data::{Dataset, Geometry, GeometryType};
        serve();
        let mut m = Map::new("Map");
        m.graticule = false;
        m.projection = Projection::Globe;
        // A mask far from the view, so the masked layer draws nothing there.
        let mut d = Dataset::new("Far", GeometryType::Polygon, vec![]);
        let ring = vec![Coord::new(-100.0, 0.0), Coord::new(-90.0, 0.0), Coord::new(-90.0, 10.0), Coord::new(-100.0, 0.0)];
        d.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
        let far = m.add_dataset(d);
        m.layer_mut(far).unwrap().visible = false;
        let mut green = TileLayer::new("Green", TileKind::Raster, "https://wmts.test/green/{z}/{x}/{y}.png");
        green.blend = rustgis_map::effects::Blend::Multiply;
        m.tiles.push(green);
        m.tiles.push(TileLayer::new("Red", TileKind::Raster, "https://tiles.test/red/{z}/{x}/{y}.png"));
        let together = pixel(&mut m);
        assert!(together[0] < 60 && together[1] < 60, "green multiplied with red: {together:?}");
        let mut masked = TileLayer::new("Masked", TileKind::Raster, "https://tiles.test/red/{z}/{x}/{y}.png");
        masked.mask = Some("Far".into());
        m.tiles.insert(0, masked);
        assert_eq!(pixel(&mut m), together);
    }

    #[test]
    fn draws_raster_tiles_and_styles() {
        serve();
        let mut m = Map::new("Map");
        m.graticule = false;
        let mut t = TileLayer::new("Red", TileKind::Raster, "https://tiles.test/red/{z}/{x}/{y}.png");
        t.attribution = "© Test".into();
        m.tiles.push(t);
        assert_eq!(pixel(&mut m), [220, 20, 20, 255]);
        // Half transparent over the basemap.
        m.tiles[0].opacity = 0.5;
        let p = pixel(&mut m);
        assert!(p[0] > 200 && (100..180).contains(&p[1]), "{p:?}");
        // A style on top, and the globe.
        m.tiles.insert(0, TileLayer::new("Blue", TileKind::Style, "https://tiles.test/style.json"));
        assert_eq!(pixel(&mut m), [0x20, 0x50, 0xE0, 255]);
        m.projection = Projection::Globe;
        let p = pixel(&mut m);
        // Shaded a little on the globe.
        assert!(p[2] > 150 && p[0] < 90, "{p:?}");
        // A layer that can't load draws nothing and says why.
        m.projection = Projection::WebMercator;
        m.tiles = vec![TileLayer::new("Gone", TileKind::Style, "https://tiles.test/missing.json")];
        let camera = Camera { center: lonlat_to_merc(Coord::new(10.0, 50.0)), res: 2000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 200.0, height: 100.0, pixels_per_point: 1.0, camera, sky: false };
        let r = crate::render_complete(&mut m, &view).unwrap();
        assert!(!r.tiles_pending);
        assert_eq!(r.tile_errors.len(), 1, "{:?}", r.tile_errors);
    }

    /// Both full drawings and per-frame placement retain the counted missing-source notice.
    #[test]
    fn missing_source_diagnostics_reach_full_and_live_drawings() {
        serve();
        let mut map = Map::new("Map");
        map.tiles.push(TileLayer::new("Broken style", TileKind::Style, "https://tiles.test/missing-source-style.json"));
        let camera = Camera { center: lonlat_to_merc(Coord::new(10.0, 50.0)), res: 2000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 200.0, height: 100.0, pixels_per_point: 1.0, camera, sky: false };
        let full = crate::render_complete(&mut map, &view).unwrap();
        let live = super::live(&super::spec(&map.tiles[0]), 1.0, &view).unwrap();
        let note = live.error.unwrap();
        assert!(note.contains("3 style layer(s) skipped"), "{note}");
        for id in ["no-source", "no-definition", "no-reader"] {
            assert!(note.contains(id), "{note}");
        }
        assert_eq!(full.tile_errors, [format!("Broken style: {note}")]);
        assert!(!live.quads.is_empty(), "the valid raster layer still draws");
    }

    /// The GPU map's scene leaves a live layer's elevation tiles uncounted while some are still
    /// on their way: the kind is said once, so a count made then would stay (#5269).
    #[test]
    fn a_live_layers_scene_counts_no_elevation_gaps_while_tiles_are_on_their_way() {
        /// Dropping the callbacks ends their requests, so other tests don't wait them out.
        struct Release;
        impl Drop for Release {
            fn drop(&mut self) {
                let held = std::mem::take(&mut *PART.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
                drop(held);
            }
        }
        serve();
        let _release = Release;
        let half = rustgis_tiles::template::HALF_WORLD;
        let view = View {
            width: 1024.0,
            height: 1024.0,
            pixels_per_point: 1.0,
            camera: Camera { center: Coord::new(0.0, 0.0), res: 2.0 * half / 1024.0, bearing: 0.0, pitch: 0.0 },
            sky: false,
        };
        let mut m = Map::new("Map");
        m.graticule = false;
        m.tiles.push(TileLayer::new("Relief", TileKind::Style, "https://live-relief-gap.test/part-style.json"));
        let s = super::spec(&m.tiles[0]);
        let mut failed = 0;
        for _ in 0..100 {
            if let Some(live) = super::live(&s, 1.0, &view) {
                failed = live.elevation.raster.failed;
                assert!(live.pending, "half the tiles are never answered");
            }
            if failed == 2 {
                break;
            }
            // test-wait: the mock fetch completes on the tile cache's worker
            rustgis_tiles::cache::wait(std::time::Duration::from_millis(100));
        }
        assert_eq!(failed, 2);
        let _ = crate::take_approximations(&[]);
        let Some(crate::RenderOutput::Gpu(scene)) = crate::render_backend(&mut m, &view, crate::Backend::GpuLive) else {
            panic!("gpu scene")
        };
        assert!(scene.cmds.iter().any(|c| matches!(c, crate::gpu_scene::DrawCmd::LiveTiles { .. })));
        let said = crate::take_approximations(&[]);
        assert!(!said.iter().any(|(_, n)| n.text.contains("couldn't be read")), "{said:?}");
    }

    /// A live raster layer over a raster-dem source retains its failed elevation tile, without
    /// turning it into the ordinary error used for raster tile failures.
    #[test]
    fn raster_dem_gaps_reach_live_placement() {
        serve();
        let half = rustgis_tiles::template::HALF_WORLD;
        let view = View {
            width: 512.0,
            height: 512.0,
            pixels_per_point: 1.0,
            camera: Camera { center: Coord::new(0.0, 0.0), res: 2.0 * half / 512.0, bearing: 0.0, pitch: 0.0 },
            sky: false,
        };
        let layer = TileLayer::new("Relief", TileKind::Style, "https://live-relief-gap.test/style.json");
        let s = super::spec(&layer);
        let mut live = None;
        for _ in 0..100 {
            let next = super::live(&s, 1.0, &view);
            if next.as_ref().is_some_and(|placed| !placed.pending) {
                live = next;
                break;
            }
            // test-wait: the mock fetch completes on the tile cache's worker
            rustgis_tiles::cache::wait(std::time::Duration::from_millis(100));
        }
        let live = live.unwrap_or_else(|| panic!("the live elevation request stays pending or declined"));
        assert_eq!(
            live.elevation.raster,
            rustgis_tiles::ElevationGapCounts { no_data: 0, failed: 1, reason: Some("http status: 500".into()) }
        );
        assert_eq!(live.elevation.relief, rustgis_tiles::ElevationGapCounts::default());
        assert_eq!(live.error, None, "the failed elevation tile is reported as an elevation gap");
        assert!(live.quads.is_empty(), "the failed elevation tile has no picture to place");
    }

    /// A hillshade's elevation tiles in view that the server has no data for are said softly, as
    /// no data and not a loss; ones that fail are a `dropped.relief-tiles` loss; neither is a
    /// drawing error, and a source whose tiles all draw says nothing (#3282). In the frame the map
    /// view shows and in an export alike.
    #[test]
    fn elevation_tiles_that_drew_nothing_are_said() {
        use rustgis_data::loss::LossCode;
        serve();
        let camera = Camera { center: lonlat_to_merc(Coord::new(11.25, 50.0)), res: 2000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 200.0, height: 100.0, pixels_per_point: 1.0, camera, sky: false };
        for (case, said) in [
            ("gone", Some((None, "elevation tiles in view had no data, often over the sea, and are drawn flat"))),
            ("broken", Some((Some(LossCode::DroppedReliefTiles), "elevation tiles in view couldn't be read"))),
            ("fine", None),
        ] {
            let mut map = Map::new("Map");
            map.basemap = rustgis_map::Basemap::Blank;
            map.tiles.push(TileLayer::new("Relief", TileKind::Style, format!("https://relief.test/{case}/style.json")));
            let (r, frame) = crate::shadows_said(|| crate::render_complete(&mut map, &view));
            let r = r.unwrap();
            assert!(r.tile_errors.is_empty(), "{case}: {:?}", r.tile_errors);
            let (png, export) = crate::shadows_said(|| crate::render_png(&mut map, &view));
            assert!(png.is_ok(), "{case}");
            for (what, notices) in [("frame", &frame.notices), ("export", &export.notices)] {
                let relief: Vec<_> = notices.iter().filter(|n| n.text.contains("elevation tile")).collect();
                match said {
                    Some((code, text)) => {
                        let [n] = &relief[..] else { panic!("{case} {what}: {notices:?}") };
                        assert!(n.text.starts_with("Relief: ") && n.text.contains(text), "{case} {what}: {}", n.text);
                        assert_eq!(n.loss, code, "{case} {what}");
                    }
                    None => assert!(notices.is_empty(), "{case} {what}: {notices:?}"),
                }
            }
        }
    }

    /// A plain raster layer over a raster-dem source says that the missing tile leaves its
    /// picture out, rather than describing relief the layer does not draw (#5292).
    #[test]
    fn raster_dem_picture_gaps_are_said_as_raster_tiles() {
        serve();
        let camera =
            Camera { center: Coord::new(0.0, 0.0), res: 2.0 * rustgis_tiles::template::HALF_WORLD / 512.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 512.0, height: 512.0, pixels_per_point: 1.0, camera, sky: false };
        for (style, text, loss) in [
            (
                "style.json",
                "Picture: 1 raster tile in view couldn't be read, so that part of its picture is left out (first: http status: 500)",
                Some("dropped.raster-tiles"),
            ),
            ("gone-style.json", "Picture: 1 raster tile in view had no data, so that part of its picture is left out", None),
        ] {
            let mut map = Map::new("Map");
            map.basemap = rustgis_map::Basemap::Blank;
            map.tiles.push(TileLayer::new("Picture", TileKind::Style, format!("https://live-relief-gap.test/{style}")));
            let (rendered, said) = crate::shadows_said(|| crate::render_complete(&mut map, &view));
            assert!(rendered.is_some());
            let raster: Vec<_> = said.notices.iter().filter(|n| n.text.contains("raster tile")).collect();
            let [notice] = &raster[..] else { panic!("{style}: {:#?}", said.notices) };
            assert_eq!(notice.text, text, "{style}");
            assert_eq!(notice.loss.map(|code| code.spec().id), loss, "{style}");
        }
    }

    /// A failed raster-dem tile used by both a raster and a hillshade layer leaves both parts of
    /// the drawing out, so both losses are said even though the source tile is fetched once.
    #[test]
    fn raster_dem_shared_picture_and_relief_gaps_are_both_said() {
        serve();
        let camera =
            Camera { center: Coord::new(0.0, 0.0), res: 2.0 * rustgis_tiles::template::HALF_WORLD / 512.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 512.0, height: 512.0, pixels_per_point: 1.0, camera, sky: false };
        let mut map = Map::new("Map");
        map.basemap = rustgis_map::Basemap::Blank;
        map.tiles.push(TileLayer::new("Picture", TileKind::Style, "https://live-relief-gap.test/mixed-style.json"));
        let (rendered, said) = crate::shadows_said(|| crate::render_complete(&mut map, &view));
        assert!(rendered.is_some());
        let notices: Vec<_> = said.notices.iter().map(|notice| (notice.text.as_str(), notice.loss.map(|code| code.spec().id))).collect();
        assert_eq!(
            notices,
            [
                (
                    "Picture: 1 elevation tile in view couldn't be read, so the ground they cover is drawn flat, without hillshade or color relief (first: http status: 500)",
                    Some("dropped.relief-tiles")
                ),
                (
                    "Picture: 1 raster tile in view couldn't be read, so that part of its picture is left out (first: http status: 500)",
                    Some("dropped.raster-tiles")
                )
            ]
        );
    }

    /// A tile layer whose server has none of the tiles in view (a retired service) says so, in the
    /// drawing and in an export of it; one missing only some, as at its coverage's edge, doesn't.
    #[test]
    fn a_tile_layer_without_a_tile_in_view_says_so() {
        serve();
        // Centred where columns 33 and 34 of zoom 6 meet (67 and 68 of zoom 7): an odd and an
        // even column in view at either.
        let camera = Camera { center: lonlat_to_merc(Coord::new(11.25, 50.0)), res: 2000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 200.0, height: 100.0, pixels_per_point: 1.0, camera, sky: false };
        let mut map = Map::new("Map");
        map.basemap = rustgis_map::Basemap::Blank;
        map.tiles.push(TileLayer::new("Retired", TileKind::Raster, "https://tiles.test/gone/{z}/{x}/{y}.png"));
        let r = crate::render_complete(&mut map, &view).unwrap();
        let [error] = &r.tile_errors[..] else { panic!("{:?}", r.tile_errors) };
        assert!(error.starts_with("Retired: none of the tiles in view are on the server (HTTP 404): "), "{error}");
        let (png, said) = crate::shadows_said(|| crate::render_png(&mut map, &view));
        assert!(png.is_ok());
        assert_eq!(said.notices, [format!("a layer couldn't be drawn in full, so parts of it may be empty or coarse: {error}")]);
        // Under the key the map view says it under: between them, they say it once.
        let keys: Vec<String> = crate::tile_error_notices(&map, error).into_iter().map(|(key, _)| key).collect();
        assert_eq!(said.keys, keys);
        let (placed, _) = crate::shadows_said(|| crate::render_placed(&mut map, &view));
        assert_eq!(
            placed.unwrap().gaps,
            [format!("a layer couldn't be drawn in full, so parts of it may be empty or coarse: {error}")],
            "said once"
        );

        map.tiles = vec![TileLayer::new("Edge", TileKind::Raster, "https://tiles.test/edge/{z}/{x}/{y}.png")];
        let r = crate::render_complete(&mut map, &view).unwrap();
        assert!(r.tile_errors.is_empty(), "{:?}", r.tile_errors);
        let (_, said) = crate::shadows_said(|| crate::render_png(&mut map, &view));
        assert!(said.notices.is_empty(), "{:?}", said.notices);
        // Some of it drew: red where an even column's tile is, clear where an odd one's isn't.
        let reds = (0..200).filter(|x| r.pixmap.pixel(*x, 50).is_some_and(|p| p.red() > 200 && p.green() < 60)).count();
        assert!(reds > 0 && reds < 200, "{reds}");
    }

    /// A WMTS layer drawn in the map's own system says when its server has none of its tiles in
    /// view; one missing only some doesn't.
    #[test]
    fn a_wmts_layer_in_its_own_system_without_a_tile_in_view_says_so() {
        use rustgis_data::ogc::warp::{Grid, Matrix, Warp};
        serve();
        let matrix =
            Matrix { id: "m0".into(), left: 2_420_000.0, top: 1_350_000.0, cell: 5.0, tile_w: 256, tile_h: 256, cols: 5000, rows: 5000 };
        let says = |kind: &str| {
            let url = Warp { epsg: 2056, grid: Grid::Tiles(vec![matrix.clone()]), area: None, systems: Vec::new() }
                .address(&format!("https://wmts.test/{kind}/{{nm}}/{{ncol}}/{{nrow}}.png"));
            let mut map = Map::new("Map");
            map.basemap = rustgis_map::Basemap::Blank;
            map.graticule = false;
            map.tiles.push(TileLayer::new("WMTS", TileKind::Raster, url));
            map.set_projection(Projection::Custom("EPSG:2056".into()));
            let center = map.to_map(Coord::new(7.4474, 46.948)).unwrap();
            let view = View {
                width: 800.0,
                height: 100.0,
                pixels_per_point: 1.0,
                camera: Camera { center, res: 5.0, bearing: 0.0, pitch: 0.0 },
                sky: false,
            };
            let r = crate::render_complete(&mut map, &view).unwrap();
            let reds = (0..800).filter(|x| r.pixmap.pixel(*x, 50).is_some_and(|p| p.red() > 200 && p.green() < 60)).count();
            (r.tile_errors, reds)
        };
        let (said, reds) = says("gone");
        assert!(matches!(&said[..], [e] if e.starts_with("WMTS: none of the tiles in view are on the server (HTTP 404)")), "{said:?}");
        assert_eq!(reds, 0);
        let (said, reds) = says("edge");
        assert!(said.is_empty(), "{said:?}");
        assert!(reds > 0 && reds < 800, "some of its tiles are there: {reds}");
    }

    /// A WMTS layer warped to Web Mercator says when its server has none of its tiles in view
    /// (#3282): its map tiles were made empty, which counted as drawn. One missing only some
    /// doesn't say it.
    #[test]
    fn a_wmts_layer_warped_to_web_mercator_without_a_tile_in_view_says_so() {
        use rustgis_data::ogc::warp::{Grid, Matrix, Warp};
        serve();
        let matrix =
            Matrix { id: "m0".into(), left: 2_420_000.0, top: 1_350_000.0, cell: 5.0, tile_w: 256, tile_h: 256, cols: 5000, rows: 5000 };
        let says = |kind: &str, area: Option<[f64; 4]>, at: Coord| {
            let url = Warp { epsg: 2056, grid: Grid::Tiles(vec![matrix.clone()]), area, systems: Vec::new() }
                .address(&format!("https://wmts.test/{kind}/{{nm}}/{{ncol}}/{{nrow}}.png"));
            let mut map = Map::new("Map");
            map.basemap = rustgis_map::Basemap::Blank;
            map.graticule = false;
            map.tiles.push(TileLayer::new("WMTS", TileKind::Raster, url));
            let center = lonlat_to_merc(at);
            let view = View {
                width: 2000.0,
                height: 100.0,
                pixels_per_point: 1.0,
                camera: Camera { center, res: 5.0, bearing: 0.0, pitch: 0.0 },
                sky: false,
            };
            let r = crate::render_complete(&mut map, &view).unwrap();
            let drawn = (0..2000).filter(|x| r.pixmap.pixel(*x, 50).is_some_and(|p| p.red() > 200 && p.green() < 60)).count();
            (r.tile_errors, drawn)
        };
        let bern = Coord::new(7.4474, 46.948);
        let (said, drawn) = says("gone", None, bern);
        assert!(matches!(&said[..], [e] if e.starts_with("WMTS: none of the tiles in view are on the server (HTTP 404)")), "{said:?}");
        assert_eq!(drawn, 0);
        let (said, drawn) = says("edge", None, bern);
        assert!(said.is_empty(), "{said:?}");
        assert!(drawn > 0, "some of its tiles are there: {drawn}");
        // A view wholly outside the layer's area asks for nothing: no tile is missing, so it says nothing.
        let (said, drawn) = says("gone", Some([5.9, 45.8, 10.5, 47.8]), Coord::new(-100.0, 40.0));
        assert!(said.is_empty(), "{said:?}");
        assert_eq!(drawn, 0);
    }

    /// A tilted view, drawn in bands, says that a layer has no tile in view only when no band has
    /// one: a far band past a layer's coverage, drawn at a lower zoom, says nothing of the view.
    #[test]
    fn a_tilted_view_says_a_layer_has_no_tile_only_of_all_its_bands() {
        use crate::{Backend, RenderOutput};
        serve();
        let camera = Camera { center: lonlat_to_merc(Coord::new(11.25, 50.0)), res: 300.0, bearing: 0.0, pitch: 65.0 };
        let view = View { width: 300.0, height: 300.0, pixels_per_point: 1.0, camera, sky: false };
        assert!(camera.tilt_bands(view.width, view.height).len() > 1, "drawn in bands");
        let says = |kind: &str| {
            let mut map = Map::new("Map");
            map.basemap = rustgis_map::Basemap::Blank;
            map.graticule = false;
            map.tiles.push(TileLayer::new("Layer", TileKind::Raster, format!("https://tiles.test/{kind}/{{z}}/{{x}}/{{y}}.png")));
            let drawn = crate::render_complete(&mut map, &view).unwrap();
            let reds = drawn.pixmap.pixels().iter().filter(|p| p.red() > 200 && p.green() < 60).count();
            let cpu = drawn.tile_errors;
            // Asked of the GPU, a tilted map with a tile layer is drawn on the CPU too.
            let Some(RenderOutput::Cpu(asked)) = crate::render_backend(&mut map, &view, Backend::Gpu) else { panic!("a CPU frame") };
            (cpu, asked.tile_errors, reds)
        };
        let none = |e: &Vec<String>| matches!(&e[..], [e] if e.starts_with("Layer: none of the tiles in view"));
        let (cpu, gpu, reds) = says("gone");
        assert!(none(&cpu) && none(&gpu) && reds == 0, "{cpu:?} {gpu:?} {reds}");
        let (cpu, gpu, reds) = says("deep");
        assert!(cpu.is_empty() && gpu.is_empty() && reds > 0, "{cpu:?} {gpu:?} {reds}");
    }

    /// A style of several sources names the one without a tile in view: the others drew theirs.
    #[test]
    fn a_style_names_its_source_without_a_tile_in_view() {
        serve();
        let camera = Camera { center: lonlat_to_merc(Coord::new(11.25, 50.0)), res: 2000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 200.0, height: 100.0, pixels_per_point: 1.0, camera, sky: false };
        let mut map = Map::new("Map");
        map.basemap = rustgis_map::Basemap::Blank;
        map.tiles.push(TileLayer::new("Style", TileKind::Style, "https://tiles.test/gone-style/red"));
        let r = crate::render_complete(&mut map, &view).unwrap();
        let said = "Style: its source \"retired\": none of the tiles in view are on the server (HTTP 404)";
        assert!(matches!(&r.tile_errors[..], [e] if e.starts_with(said)), "{:?}", r.tile_errors);
        assert!(r.pixmap.pixel(100, 50).is_some_and(|p| p.red() > 200 && p.green() < 60), "the other source drew");
        let live = place_said(&map.tiles[0], &view);
        assert_eq!(live.as_deref(), r.tile_errors[0].strip_prefix("Style: "), "placed for the GPU, the same");
        // Both of them: each said by itself.
        map.tiles = vec![TileLayer::new("Style", TileKind::Style, "https://tiles.test/gone-style/gone")];
        let said = crate::render_complete(&mut map, &view).unwrap().tile_errors;
        let of = |id: &str| said.iter().filter(|e| e.starts_with(&format!("Style: its source \"{id}\": none of the tiles"))).count();
        assert_eq!((said.len(), of("there"), of("retired")), (2, 1, 1), "{said:?}");
    }

    /// What a raster tile layer placed for the GPU says.
    fn place_said(t: &TileLayer, view: &View) -> Option<String> {
        // It fetches past the view: asked again once those are here.
        super::live(&super::spec(t), 1.0, view)?;
        rustgis_tiles::cache::wait(std::time::Duration::from_secs(60));
        super::live(&super::spec(t), 1.0, view).and_then(|l| l.error)
    }

    /// What a PNG export of `tiles` (name, address) says.
    fn export_says(tiles: &[(&str, &str)]) -> Vec<rustgis_data::loss::Note> {
        serve();
        let camera = Camera { center: lonlat_to_merc(Coord::new(11.25, 50.0)), res: 2000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 200.0, height: 100.0, pixels_per_point: 1.0, camera, sky: false };
        let mut map = Map::new("Map");
        map.basemap = rustgis_map::Basemap::Blank;
        map.tiles = tiles.iter().map(|(name, url)| TileLayer::new(*name, TileKind::Raster, *url)).collect();
        crate::shadows_said(|| crate::render_png(&mut map, &view)).1.notices
    }

    /// Two layers of one name that fail differently are both said.
    #[test]
    fn same_named_layers_failing_differently_are_both_said() {
        let said = export_says(&[
            ("Twin", "https://tiles.test/gone/{z}/{x}/{y}.png"),
            ("Twin", "https://tiles.test/unknown-twin/{z}/{x}/{y}.png"),
        ]);
        assert!(said.iter().any(|n| n.contains("Twin: none of the tiles in view")), "{said:?}");
        assert!(said.iter().any(|n| n.contains("tiles left out: 404")), "{said:?}");
    }

    /// A view across the antimeridian on the globe draws the tiles on both sides of it: the
    /// mosaic once ran from the westernmost point sampled east of 180° to the easternmost west
    /// of it, and left out the strip between 180° and the nearest sample (#223).
    #[test]
    fn the_globe_draws_tiles_across_the_antimeridian() {
        serve();
        let mut m = Map::new("Map");
        m.graticule = false;
        m.projection = Projection::Globe;
        m.tiles.push(TileLayer::new("Red", TileKind::Raster, "https://tiles.test/red/{z}/{x}/{y}.png"));
        for lon in [175.0, 179.5, -178.0] {
            let camera = Camera { center: lonlat_to_merc(Coord::new(lon, 0.0)), res: 20_000.0, bearing: 0.0, pitch: 0.0 };
            let view = View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
            let pm = tiny_skia::Pixmap::decode_png(&crate::render_png(&mut m, &view).unwrap()).unwrap();
            // The middle of the view, well inside the globe's edge (5° is 28 pixels here).
            for y in (60..140).step_by(10) {
                for x in 40..160 {
                    let p = pm.pixel(x, y).unwrap();
                    assert!(p.red() > 120 && p.green() < 80 && p.blue() < 80, "centred on {lon}: ({x}, {y}) is {p:?}");
                }
            }
        }
    }

    /// With a pole in sight the globe's mosaic is the whole world wide, too many tiles at the
    /// zoom of the view's centre: the coarser zoom that fits is drawn, where the tiles farthest
    /// from the mosaic's centre (the far meridian, the polar rows) were left out (#223).
    #[test]
    fn the_globe_draws_tiles_around_a_pole() {
        serve();
        let mut m = Map::new("Map");
        m.graticule = false;
        m.projection = Projection::Globe;
        m.tiles.push(TileLayer::new("Red", TileKind::Raster, "https://tiles.test/red/{z}/{x}/{y}.png"));
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 80.0)), res: 40_000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 600.0, height: 600.0, pixels_per_point: 2.0, camera, sky: false };
        let pm = tiny_skia::Pixmap::decode_png(&crate::render_png(&mut m, &view).unwrap()).unwrap();
        // The pole and the meridian beyond it, up the middle of the view.
        for y in (20..700).step_by(20) {
            for x in (560..640).step_by(4) {
                let p = pm.pixel(x, y).unwrap();
                assert!(p.red() > 120 && p.green() < 80 && p.blue() < 80, "({x}, {y}) is {p:?}");
            }
        }
        // Around the south pole, and a small globe whose grid of points misses the pole near
        // its edge.
        for (lon, lat, res, pole) in [(-110.0, -55.0, 40_000.0, -89.9), (120.0, 20.0, 150_000.0, 89.9), (120.0, 20.0, 150_000.0, 86.0)] {
            let camera = Camera { center: lonlat_to_merc(Coord::new(lon, lat)), res, bearing: 0.0, pitch: 0.0 };
            let view = View { width: 600.0, height: 600.0, pixels_per_point: 2.0, camera, sky: false };
            let pm = tiny_skia::Pixmap::decode_png(&crate::render_png(&mut m, &view).unwrap()).unwrap();
            let g = rustgis_map::globe::Globe::new(&camera, 600.0, 600.0);
            let (x, y) = g.forward(Coord::new(lon, pole)).unwrap();
            let p = pm.pixel((x * 2.0) as u32, (y * 2.0) as u32).unwrap();
            assert!(p.red() > 120 && p.green() < 80 && p.blue() < 80, "({lon}, {lat}): {pole}° is {p:?}");
        }
    }

    /// On the GPU a raster tile layer is its tiles, placed on the map, rather than a picture of
    /// the view: the tiles then move with the camera and the map stays sharp while it moves (#568).
    #[test]
    fn the_gpu_places_raster_tiles_on_the_map() {
        use crate::gpu_scene::DrawCmd;
        use crate::{Backend, RenderOutput};
        serve();
        let mut m = Map::new("Map");
        m.graticule = false;
        m.basemap = rustgis_map::Basemap::Blank;
        m.tiles.push(TileLayer::new("Red", TileKind::Raster, "https://tiles.test/red/{z}/{x}/{y}.png"));
        let camera = Camera { center: lonlat_to_merc(Coord::new(10.0, 50.0)), res: 2000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 200.0, height: 100.0, pixels_per_point: 1.0, camera, sky: false };
        // Fetched first, out to the margin (as a camera that just moved there has): past the
        // view only the tiles in the cache are placed.
        crate::render_complete(&mut m, &View { width: 400.0, height: 200.0, ..view }).unwrap();
        let Some(RenderOutput::Gpu(scene)) = crate::render_backend(&mut m, &view, Backend::Gpu) else { panic!("a gpu scene") };
        assert!(!scene.cmds.iter().any(|c| matches!(c, DrawCmd::Image { .. })), "no picture of the view");
        let tiles: Vec<_> = scene
            .cmds
            .iter()
            .filter_map(|c| match c {
                DrawCmd::Tiles { origin, tiles } => Some((origin, tiles)),
                _ => None,
            })
            .collect();
        assert_eq!(tiles.len(), 1);
        let (origin, quads) = tiles[0];
        for q in quads.iter() {
            let p = q.pixmap().and_then(|pm| pm.pixel(10, 10)).unwrap();
            assert_eq!([p.red(), p.green(), p.blue()], [220, 20, 20]);
            assert!(q.uv.iter().all(|v| (0.0..=1.0).contains(v)) && q.uv[0] < q.uv[2] && q.uv[1] < q.uv[3], "{:?}", q.uv);
            assert!(q.opacity == 1.0);
        }
        // The view and the margin a moving camera reaches are covered by tiles.
        let held = crate::cull_extent(&view, crate::GPU_CULL_MARGIN);
        let covered = |x: f64, y: f64| {
            quads.iter().any(|q| {
                let r = q.rect.map(f64::from);
                x >= origin[0] + r[0] && x <= origin[0] + r[2] && y >= origin[1] + r[1] && y <= origin[1] + r[3]
            })
        };
        for (fx, fy) in [(0.0, 0.0), (0.5, 0.5), (1.0, 1.0), (0.0, 1.0), (1.0, 0.0)] {
            let (x, y) = (held.min_x + fx * held.width(), held.min_y + fy * held.height());
            assert!(covered(x, y), "({fx}, {fy}) of the held extent");
        }
        // See-through, at the layer's opacity.
        m.tiles[0].opacity = 0.5;
        let Some(RenderOutput::Gpu(scene)) = crate::render_backend(&mut m, &view, Backend::Gpu) else { panic!("a gpu scene") };
        assert!(scene.cmds.iter().all(|c| match c {
            DrawCmd::Tiles { tiles, .. } => tiles.iter().all(|q| (q.opacity - 0.5).abs() < 1e-6),
            DrawCmd::Image { .. } => false,
            _ => true,
        }));
        // Blended, the frame is the CPU's; a style that draws more than raster tiles is a picture.
        m.tiles[0].opacity = 1.0;
        m.tiles[0].blend = rustgis_map::effects::Blend::Multiply;
        assert!(matches!(crate::render_backend(&mut m, &view, Backend::Gpu), Some(RenderOutput::Cpu(_))));
        m.tiles[0].blend = rustgis_map::effects::Blend::Normal;
        m.tiles.insert(0, TileLayer::new("Blue", TileKind::Style, "https://tiles.test/style.json"));
        crate::render_complete(&mut m, &view).unwrap();
        let Some(RenderOutput::Gpu(scene)) = crate::render_backend(&mut m, &view, Backend::Gpu) else { panic!("a gpu scene") };
        let kinds: Vec<bool> = scene.cmds.iter().map(|c| matches!(c, DrawCmd::Tiles { .. })).collect();
        // The red tiles under the style's picture, in order.
        assert_eq!(kinds, [true, false], "{kinds:?}");
    }

    /// A tile on its way is stood in for by its children already in the cache, which are sharper,
    /// and by its parent only where they are missing: zooming in, the tiles of the zoom passed
    /// through are missing while those of the zoom it ends at are often here (#568).
    #[test]
    fn children_in_the_cache_stand_in_over_the_parent() {
        use crate::gpu_scene::DrawCmd;
        use crate::{Backend, RenderOutput};
        serve();
        let mut m = Map::new("Map");
        m.graticule = false;
        m.basemap = rustgis_map::Basemap::Blank;
        m.tiles.push(TileLayer::new("Split", TileKind::Raster, "https://tiles.test/split/{z}/{x}/{y}.png"));
        // Zoom 12's own resolution, nudged off the tile grid.
        let res = 2.0 * std::f64::consts::PI * rustgis_geom::MERCATOR_R / 256.0 / 4096.0;
        let center = lonlat_to_merc(Coord::new(2.3417, 48.8571));
        let view = |res: f64| View {
            width: 200.0,
            height: 100.0,
            pixels_per_point: 1.0,
            camera: Camera { center, res, bearing: 0.0, pitch: 0.0 },
            sky: false,
        };
        // The parents and the children, fetched.
        crate::render_png(&mut m, &View { width: 400.0, height: 200.0, ..view(res * 2.0) }).unwrap();
        crate::render_png(&mut m, &View { width: 800.0, height: 400.0, ..view(res / 2.0) }).unwrap();
        let v = view(res);
        let r = crate::render(&mut m, &v).unwrap();
        let p = r.pixmap.pixel(100, 50).unwrap();
        let Some(RenderOutput::Gpu(scene)) = crate::render_backend(&mut m, &v, Backend::Gpu) else { panic!("a gpu scene") };
        let Some(DrawCmd::Tiles { origin, tiles }) = scene.cmds.iter().find(|c| matches!(c, DrawCmd::Tiles { .. })) else {
            panic!("tiles")
        };
        let over_centre: Vec<_> = tiles
            .iter()
            .filter(|q| {
                let (x, y) = (center.x - origin[0], center.y - origin[1]);
                f64::from(q.rect[0]) <= x && x <= f64::from(q.rect[2]) && f64::from(q.rect[1]) <= y && y <= f64::from(q.rect[3])
            })
            .map(|q| q.pixmap().and_then(|pm| pm.pixel(5, 5)).map(|c| c.blue()))
            .collect();
        let pending = r.tiles_pending;
        // Answered now: other tests' renders wait for every fetch under way.
        for done in std::mem::take(&mut *PARKED.lock().unwrap()) {
            done(Err("404".into()));
        }
        assert!(pending, "zoom 12 is on its way");
        assert_eq!([p.red(), p.green(), p.blue()], [20, 20, 220], "the children over the parent");
        assert_eq!(over_centre, [Some(220)], "a child, and not the parent under it");
    }

    #[test]
    fn blends_tile_layers_with_those_beneath() {
        serve();
        let mut m = Map::new("Map");
        m.graticule = false;
        m.tiles.push(TileLayer::new("Red", TileKind::Raster, "https://tiles.test/red/{z}/{x}/{y}.png"));
        let mut blue = TileLayer::new("Blue", TileKind::Style, "https://tiles.test/style.json");
        blue.blend = rustgis_map::effects::Blend::Multiply;
        m.tiles.insert(0, blue);
        // Multiplied: red × blue, not the blue on top.
        let p = pixel(&mut m);
        assert!(p[0] < 40 && p[1] < 15 && p[2] < 30 && p[3] == 255, "{p:?}");
        // Screened: lighter than either.
        m.tiles[0].blend = rustgis_map::effects::Blend::Screen;
        let p = pixel(&mut m);
        assert!(p[0] > 220 && p[1] > 80 && p[2] > 0xE0, "{p:?}");
        // Added: the red alone and the blue alone, summed.
        m.tiles[0].blend = rustgis_map::effects::Blend::Normal;
        let blue = pixel(&mut m);
        let over = m.tiles.remove(0);
        let red = pixel(&mut m);
        m.tiles.insert(0, over);
        m.tiles[0].blend = rustgis_map::effects::Blend::Add;
        let p = pixel(&mut m);
        assert!((0..3).all(|c| p[c].abs_diff(red[c].saturating_add(blue[c])) <= 1) && p != blue, "{red:?} + {blue:?}: {p:?}");
        // And in the mosaic warped onto another projection (the globe shades it a little).
        m.tiles[0].blend = rustgis_map::effects::Blend::Multiply;
        m.projection = Projection::Globe;
        let p = pixel(&mut m);
        assert!(p[0] < 60 && p[1] < 40 && p[2] < 60, "{p:?}");
    }

    /// With no other tile layer beneath it, one blends with the basemap (#2521): added to a white
    /// one it leaves it white, on the globe and in another projection too, where it is warped.
    #[test]
    fn a_blended_tile_layer_alone_blends_with_the_basemap() {
        serve();
        for projection in [Projection::WebMercator, Projection::Globe, Projection::Custom("EPSG:3035".into())] {
            let mut m = Map::new("Map");
            (m.graticule, m.basemap) = (false, rustgis_map::Basemap::Blank);
            m.set_projection(projection.clone());
            let paper = pixel(&mut m);
            m.tiles.push(TileLayer::new("Blue", TileKind::Style, "https://tiles.test/style.json"));
            let blue = pixel(&mut m);
            assert!(blue[0] < 100, "{projection:?}: {blue:?}");
            m.tiles[0].blend = rustgis_map::effects::Blend::Add;
            let p = pixel(&mut m);
            assert!((0..4).all(|c| p[c] >= paper[c]), "{projection:?}: {p:?} on {paper:?}");
        }
    }

    /// A layout page drawn while a map frame's tiles are still on their way says so, for the
    /// browser's layout view to draw it again as they land (#1534); drawn once they have, it
    /// doesn't. The browser doesn't wait for tiles: here the wait is cancelled, which skips it too.
    #[test]
    fn a_layout_page_drawn_short_of_its_frames_tiles_says_so() {
        use rustgis_map::layout::{ElementKind, FrameShape, INDICATOR_COLOR, INDICATOR_WIDTH, Layout};
        use std::sync::atomic::Ordering;
        struct Cancelled;
        impl rustgis_data::progress::Probe for Cancelled {
            fn cancelled(&self) -> bool {
                true
            }
            fn begin(&self, _: u64) {}
            fn advance(&self, _: u64) {}
        }
        serve();
        let mut m = Map::new("Map");
        m.graticule = false;
        m.basemap = rustgis_map::Basemap::Blank;
        m.tiles.push(TileLayer::new("Held", TileKind::Raster, "https://tiles.test/held/{z}/{x}/{y}.png"));
        let mut page = Layout::new("page", 100.0, 80.0);
        page.add(
            "map",
            (5.0, 5.0, 90.0, 70.0),
            ElementKind::MapFrame {
                map: "Map".into(),
                center: Coord::new(4.6, 4.7),
                scale: 500_000.0,
                shape: FrameShape::Rectangle,
                grid: None,
                grids: Vec::new(),
                sections: Vec::new(),
                extent_of: None,
                extent_color: INDICATOR_COLOR,
                extent_width: INDICATOR_WIDTH,
                extent_fill: None,
                more_extents: Vec::new(),
                extent_numbers: false,
                hide_graticule: false,
                theme: None,
                border_color: rustgis_map::layout::FRAME_BORDER_COLOR,
                border_width: rustgis_map::layout::FRAME_BORDER_WIDTH,
                bearing: 0.0,
                pitch: 0.0,
            },
        );
        let info = crate::layout::PageInfo::default();
        let mut maps = [m];
        HOLD.store(true, Ordering::SeqCst);
        let short = {
            let _wait = rustgis_data::progress::install(Some(std::sync::Arc::new(Cancelled)));
            crate::layout::render_pending(&page, &mut maps, 72.0, &info).map(|(_, pending)| pending.frames)
        };
        // Answered now, and those asked for later at once: the next drawing waits for them.
        HOLD.store(false, Ordering::SeqCst);
        let start = std::time::Instant::now();
        while HELD.lock().unwrap().is_empty() && start.elapsed() < std::time::Duration::from_secs(10) {
            std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: legacy polling for the held tile request
        }
        for done in std::mem::take(&mut *HELD.lock().unwrap()) {
            done(Ok(tiny_skia::Pixmap::new(256, 256).unwrap().encode_png().unwrap()));
        }
        assert_eq!(short, Ok(true), "drawn before its tiles landed");
        let whole = crate::layout::render_pending(&page, &mut maps, 72.0, &info).map(|(_, pending)| pending.frames);
        assert_eq!(whole, Ok(false), "drawn once they have");
    }

    #[test]
    fn live_records_failure_when_only_margin_tile_is_ready() {
        serve();
        let half = rustgis_tiles::template::HALF_WORLD;
        // View is 128×128 logical points inside tile 1/0/0, placed near its eastern border so the
        // 25% `LIVE_FETCH_MARGIN` reaches into tile 1/1/0 (which answers 200 OK) while the only
        // on-screen tile (1/0/0) answers HTTP 400.
        let res = 2.0 * half / 512.0;
        let center = Coord::new(-72.0 * res, 128.0 * res);
        let view = View {
            width: 128.0,
            height: 128.0,
            pixels_per_point: 1.0,
            camera: Camera { center, res, bearing: 0.0, pitch: 0.0 },
            sky: false,
        };
        let layer = TileLayer::new("Margin", TileKind::Raster, "https://tiles.test/margin-ok/{z}/{x}/{y}.png");
        let s = super::spec(&layer);
        let _ = super::live(&s, 1.0, &view);
        rustgis_tiles::cache::wait(std::time::Duration::from_secs(10));
        let out = super::live(&s, 1.0, &view).unwrap();
        assert!(!out.quads.is_empty(), "margin-only Ready tile should still be placed for panning");
        assert_eq!(
            super::fetch_error(&layer).as_deref(),
            Some("every tile in view failed: http status: 400 (1 tile)"),
            "margin-only Ready tile must not hide all-failed on-screen tiles"
        );
    }

    #[test]
    fn tile_metadata_uses_the_layers_kept_guard() {
        use rustgis_data::open_guard::{Guard, Kept, with_guard};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        for (name, kind, prime_sources) in [
            ("style.json", TileKind::Style, false),
            ("pictures.mbtiles", TileKind::MbTiles, false),
            ("sources.mbtiles", TileKind::MbTiles, true),
            ("pictures.pmtiles", TileKind::PmTiles, false),
            ("sources.pmtiles", TileKind::PmTiles, true),
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, b"{}").unwrap();
            let guard = Guard::new(vec![root.clone()], std::slice::from_ref(&path), "guarded metadata");
            let mut t = TileLayer::new(name, kind, path.to_string_lossy());
            t.open_guard = with_guard(Some(guard), Kept::now);
            if prime_sources {
                super::source_layers(&t);
            }
            let end = std::time::Instant::now() + std::time::Duration::from_secs(30); // test-wait: bound the background file read
            loop {
                let result = if kind == TileKind::Style {
                    super::style_view(&t).map(|v| v.is_some())
                } else {
                    super::draws_pictures(&t).map(|v| v.is_some())
                };
                if result != Ok(false) {
                    assert!(matches!(&result, Err(e) if e.contains("guarded metadata")), "{name}: {result:?}");
                    break;
                }
                assert!(std::time::Instant::now() < end);
                std::thread::yield_now();
            }
        }
    }

    /// #4607: a style draws labels of its own only when it has a shown symbol layer: one of
    /// pictures alone (a satellite basemap's) draws none, nor does one that can't be read. Vector
    /// tiles do, raster tiles don't.
    #[test]
    fn a_style_of_pictures_alone_draws_no_labels() {
        let dir = tempfile::tempdir().unwrap();
        let style = |name: &str, layers: serde_json::Value| {
            let path = dir.path().join(name);
            let doc = serde_json::json!({
                "version": 8,
                "sources": {
                    "photo": {"type": "raster", "tiles": ["https://photo.test/{z}/{x}/{y}.jpg"], "tileSize": 256},
                    "streets": {"type": "vector", "tiles": ["https://streets.test/{z}/{x}/{y}.pbf"]}
                },
                "layers": layers,
            });
            std::fs::write(&path, doc.to_string()).unwrap();
            TileLayer::new(name, TileKind::Style, path.to_string_lossy())
        };
        let resolved = |t: &TileLayer| {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(30); // test-wait: a bound on the style file's read, not a timer
            while matches!(super::style_view(t), Ok(None)) {
                assert!(std::time::Instant::now() < end, "the style was never read");
                std::thread::yield_now();
            }
            super::draws_labels(t)
        };
        let photo = style("photo.json", serde_json::json!([{"id": "photo", "type": "raster", "source": "photo"}]));
        assert!(!resolved(&photo), "a style of pictures alone");
        let names = style(
            "names.json",
            serde_json::json!([
                {"id": "photo", "type": "raster", "source": "photo"},
                {"id": "names", "type": "symbol", "source": "streets", "source-layer": "place", "layout": {"text-field": "{name}"}}
            ]),
        );
        assert!(resolved(&names), "a style with a symbol layer");
        let hidden = style(
            "hidden.json",
            serde_json::json!([
                {"id": "names", "type": "symbol", "source": "streets", "source-layer": "place", "layout": {"text-field": "{name}", "visibility": "none"}}
            ]),
        );
        assert!(!resolved(&hidden), "a style whose symbol layer is hidden");
        let broken = dir.path().join("broken.json");
        std::fs::write(&broken, "not a style").unwrap();
        assert!(!resolved(&TileLayer::new("Broken", TileKind::Style, broken.to_string_lossy())), "a style that can't be read");
        assert!(super::draws_labels(&TileLayer::new("Places", TileKind::Vector, "https://tiles.test/{z}/{x}/{y}.pbf")));
        assert!(!super::draws_labels(&TileLayer::new("Photo", TileKind::Raster, "https://tiles.test/{z}/{x}/{y}.png")));
    }

    /// Vector tiles are judged by the style they are drawn with (#4607): the built-in one has
    /// place names, but layers named by a service are drawn in colours alone, and the layer's own
    /// style layers draw labels only with a symbol layer.
    #[test]
    fn vector_tiles_drawn_in_shapes_alone_draw_no_labels() {
        let vector = |name: &str, layers: &[&str], own: &str| {
            let mut t = TileLayer::new(name, TileKind::Vector, format!("https://{name}.test/{{z}}/{{x}}/{{y}}.pbf"));
            t.layers = layers.iter().map(|l| l.to_string()).collect();
            t.style_layers = own.into();
            // A template needs no document fetched: its style is made at once.
            assert!(
                matches!(rustgis_tiles::source::resolve(&super::spec(&t)), rustgis_tiles::source::Resolve::Ready(_)),
                "{name}'s style is made at once"
            );
            super::draws_labels(&t)
        };
        assert!(vector("basemap", &[], ""), "the built-in style's place names");
        assert!(!vector("parcels", &["parcels"], ""), "named layers, each in a colour of its own");
        let fill = r##"[{"id":"p","type":"fill","source-layer":"parcels","paint":{"fill-color":"#888"}}]"##;
        assert!(!vector("owned", &["parcels"], fill), "own style layers without a symbol layer");
        let names = r#"[{"id":"n","type":"symbol","source-layer":"parcels","layout":{"text-field":"{id}"}}]"#;
        assert!(vector("named", &["parcels"], names), "own style layers with a symbol layer");
    }

    /// #5115 (9c): a symbol layer whose source the style lacks, whose source isn't a vector
    /// source, or that has no `source-layer` draws no labels.
    #[test]
    fn symbol_layers_without_a_drawable_source_draw_no_labels() {
        let dir = tempfile::tempdir().unwrap();
        let style = |name: &str, layers: serde_json::Value| {
            let path = dir.path().join(name);
            let doc = serde_json::json!({
                "version": 8,
                "sources": {
                    "photo": {"type": "raster", "tiles": ["https://photo.test/{z}/{x}/{y}.jpg"], "tileSize": 256},
                    "streets": {"type": "vector", "tiles": ["https://streets.test/{z}/{x}/{y}.pbf"]}
                },
                "layers": layers,
            });
            std::fs::write(&path, doc.to_string()).unwrap();
            TileLayer::new(name, TileKind::Style, path.to_string_lossy())
        };
        let resolved = |t: &TileLayer| {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(30); // test-wait: a bound on the style file's read, not a timer
            while matches!(super::style_view(t), Ok(None)) {
                assert!(std::time::Instant::now() < end, "the style was never read");
                std::thread::yield_now();
            }
            assert!(matches!(super::style_view(t), Ok(Some(_))), "the style must be read before its labels are judged");
            super::draws_labels(t)
        };
        let missing_source = style(
            "missing-source.json",
            serde_json::json!([
                {"id": "names", "type": "symbol", "source": "nope", "source-layer": "place", "layout": {"text-field": "{name}"}}
            ]),
        );
        assert!(!resolved(&missing_source), "a symbol layer whose source the style lacks draws no labels");
        let raster_source = style(
            "raster-source.json",
            serde_json::json!([
                {"id": "names", "type": "symbol", "source": "photo", "source-layer": "place", "layout": {"text-field": "{name}"}}
            ]),
        );
        assert!(!resolved(&raster_source), "a symbol layer on a raster source draws no labels");
        let no_source_layer = style(
            "no-source-layer.json",
            serde_json::json!([
                {"id": "names", "type": "symbol", "source": "streets", "layout": {"text-field": "{name}"}}
            ]),
        );
        assert!(!resolved(&no_source_layer), "a vector symbol layer without source-layer draws no labels");
        let valid = style(
            "valid.json",
            serde_json::json!([
                {"id": "names", "type": "symbol", "source": "streets", "source-layer": "place", "layout": {"text-field": "{name}"}}
            ]),
        );
        assert!(resolved(&valid), "a vector symbol layer with a source and source-layer draws labels");

        let mut own_no_sl = TileLayer::new("OwnNoSl", TileKind::Vector, "https://own-nosl.test/{z}/{x}/{y}.pbf");
        own_no_sl.layers = vec!["parcels".into()];
        own_no_sl.style_layers = r#"[{"id":"n","type":"symbol","layout":{"text-field":"{id}"}}]"#.into();
        assert!(matches!(rustgis_tiles::source::resolve(&super::spec(&own_no_sl)), rustgis_tiles::source::Resolve::Ready(_)));
        assert!(!super::draws_labels(&own_no_sl), "an own symbol layer without source-layer draws no labels");
    }

    /// A flat Web Mercator map with Lock on over one tile layer, seen from over the middle of tile
    /// 1/1/0.
    fn lock_over(tile: TileLayer) -> (Map, View) {
        serve();
        let mut map = Map::new("Map");
        map.basemap = rustgis_map::Basemap::Blank;
        map.projection = Projection::WebMercator;
        map.tiles = vec![tile];
        map.label_display.locked = true;
        let quarter = 20_037_508.342_789 / 2.0;
        let camera = Camera { center: Coord::new(quarter, quarter), res: quarter / 256.0, bearing: 0.0, pitch: 0.0 };
        map.camera = camera;
        (map, View { width: 512.0, height: 512.0, pixels_per_point: 1.0, camera, sky: false })
    }

    fn places(address: &str) -> TileLayer {
        TileLayer::new("Places", TileKind::Vector, format!("https://tiles.test/{address}/{{z}}/{{x}}/{{y}}.pbf"))
    }

    /// The `dropped.locked-tile-label` notices and the label texts of the map drawn whole.
    fn drawn_whole(map: &mut Map, view: &View) -> (Vec<String>, Vec<String>) {
        let (r, said) = crate::shadows_said(|| crate::render_complete(map, view).unwrap());
        let code = rustgis_data::loss::LossCode::DroppedLockedTileLabel;
        let notices = said.notices.into_iter().filter(|n| n.loss == Some(code)).map(|n| n.text).collect();
        (notices, r.labels.into_iter().map(|l| l.text).collect())
    }

    /// #5115: a picture drawn with a held lock says which tile layers' labels it leaves out.
    #[test]
    fn a_picture_with_a_held_lock_names_the_tile_labels_it_leaves_out() {
        let (mut map, view) = lock_over(places("place/held"));
        map.label_lock = Some(Vec::new());
        let (notices, labels) = drawn_whole(&mut map, &view);
        assert!(labels.is_empty(), "{labels:?}");
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(notices[0].contains("(1): Places."), "{notices:?}");
        let gaps = crate::render_placed(&mut map, &view).unwrap().gaps;
        assert_eq!(gaps.iter().filter(|n| n.loss == Some(rustgis_data::loss::LossCode::DroppedLockedTileLabel)).count(), 1);
        // A tilt too small to be one is drawn flat.
        let mut camera = view.camera;
        camera.pitch = 5e-7;
        assert_eq!(super::labelled_tile_layers(&map, &camera).len(), 1);
        camera.pitch = 30.0;
        assert!(super::labelled_tile_layers(&map, &camera).is_empty());
    }

    /// #5115: none without a lock to hide them, or over a tile layer that draws no labels.
    #[test]
    fn a_picture_hiding_no_tile_labels_says_nothing_of_them() {
        let (mut map, view) = lock_over(places("place/unlocked"));
        map.label_display.locked = false;
        let (notices, labels) = drawn_whole(&mut map, &view);
        assert!(labels.iter().any(|l| l == "Tileville"), "{labels:?}");
        assert!(notices.is_empty(), "{notices:?}");
        let (mut map, view) = lock_over(TileLayer::new("Photo", TileKind::Raster, "https://tiles.test/red/{z}/{x}/{y}.png"));
        map.label_lock = Some(Vec::new());
        assert!(drawn_whole(&mut map, &view).0.is_empty());
    }

    /// #5115: the first picture, its tiles come after its first pass, draws their labels and takes
    /// the lock from the last pass.
    #[test]
    fn a_first_picture_whose_tiles_come_late_draws_their_labels() {
        let (mut map, view) = lock_over(places("place-late/first"));
        let (notices, labels) = drawn_whole(&mut map, &view);
        assert!(labels.iter().any(|l| l == "Tileville"), "{labels:?}");
        assert!(notices.is_empty(), "{notices:?}");
        assert!(map.label_lock.is_some());
    }

    /// #5906: an anonymous tile layer keeps its stored URL plain while `spec` marks web fetches
    /// anonymous across tile kinds and leaves local archive paths untouched.
    #[test]
    fn anonymous_tile_layer_spec_wraps_web_urls_only() {
        let mut cog = TileLayer::new("Cube", TileKind::Cog, "https://b.s3.af-south-1.amazonaws.com/a.tif#cube=1");
        assert_eq!(super::spec(&cog).url, cog.url);
        cog.anonymous = true;
        assert_eq!(super::spec(&cog).url, "rustgis-anonymous:https://b.s3.af-south-1.amazonaws.com/a.tif#cube=1");

        let mut pmtiles = TileLayer::new("WebArchive", TileKind::PmTiles, "https://example.org/a.pmtiles");
        pmtiles.anonymous = true;
        let pm_spec = super::spec(&pmtiles);
        assert_eq!(pm_spec.url, "rustgis-anonymous:https://example.org/a.pmtiles");
        assert!(!rustgis_tiles::pmtiles::is_local(&pm_spec.url));

        let mut style = TileLayer::new("WebStyle", TileKind::Style, "https://example.org/style.json");
        style.anonymous = true;
        let st_spec = super::spec(&style);
        assert_eq!(st_spec.url, "rustgis-anonymous:https://example.org/style.json");
        assert!(!rustgis_tiles::source::is_local_style(&st_spec.url));

        let mut raster = TileLayer::new("WebRaster", TileKind::Raster, "https://example.org/{z}/{x}/{y}.png");
        raster.anonymous = true;
        assert_eq!(super::spec(&raster).url, "rustgis-anonymous:https://example.org/{z}/{x}/{y}.png");

        let mut local = TileLayer::new("Local", TileKind::PmTiles, "/data/a.pmtiles");
        local.anonymous = true;
        assert_eq!(super::spec(&local).url, "/data/a.pmtiles");
    }
}
