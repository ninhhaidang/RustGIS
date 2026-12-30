//! The moving tilted map. While a tilted map pans, zooms, turns or tilts, its ground drawn flat
//! once in bands (`render::render_tilt_drape`) is laid over the tilted ground as textured meshes,
//! so a frame only moves vertices, as the globe's drape does; the sky above the horizon is a
//! gradient. Extruded layers stand up over it in perspective as MapLibre's fill extrusions do:
//! tessellated once, then projected, lit and ordered far to near for each view; while the map
//! pans, zooms or tilts that is done off the UI thread, the last mesh placed meanwhile (on the GPU
//! where there is one, see `tilt_place`, and `Extruded`). Point markers stand
//! upright over it, facing the viewer, as in the settled frame. The exact frame is drawn again
//! once the map settles. When the map moves past the drape, tiles arrive or the map changes, the
//! next one is drawn off the UI thread from a copy of the map (it shares the features and caches)
//! while the last one stays on screen: drawn on the UI thread, a busy map (a tiled overlay, many
//! buildings) stopped the gesture for a few hundred milliseconds each time, and a city's first
//! drape for seconds. In the browser there are no threads: it is drawn at once.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use egui::epaint::Vertex;
use egui::{Color32, Mesh, Painter, Rect, Shape, TextureFilter, TextureHandle, TextureOptions, pos2};
use rustgis_engine::geom::{Coord, Extent};
use rustgis_engine::map::camera::{Band, FAR};
use rustgis_engine::map::{Camera, Map};
use rustgis_engine::render::{self, ExtrudedShape, UprightMarker, View};

use crate::globe_drape::DrapeKey;
use crate::theme::c32;

/// How far past its band each picture reaches on every side, as a fraction of its size: the map
/// can move this far before the drape is drawn again.
const MARGIN: f64 = render::TILT_DRAPE_MARGIN;
/// Zooming in past this factor of the drape's scale draws it again, sharper.
const MAX_ZOOM_IN: f64 = 2.0;
/// Seconds between drawing the drape again for tiles that have arrived meanwhile.
const TILE_REFRESH: f64 = 0.5;
/// How long a view stays unchanged before it has come to rest. It is told by the clock alone: a
/// drag that holds still this long, its button still down, has come to rest too, while a frame
/// with the same camera sooner (a tile landing as the pointer moves on) hasn't.
#[cfg(not(target_arch = "wasm32"))]
const REST: std::time::Duration = std::time::Duration::from_millis(100);
/// Mesh cells along each side of a band: fine enough that the texture's straight-line
/// interpolation across a cell doesn't show the perspective.
const CELLS: usize = 16;
/// Mesh cells along each side of a band over terrain: the moving drape's, as
/// `render::terrain::CELLS`, kept coarse because the mesh is laid out every frame (the settled
/// frame's is finer, `render::terrain::settled_grid`).
const TERRAIN_CELLS: usize = render::terrain::CELLS;

struct Drape {
    key: DrapeKey,
    ppp: f32,
    /// The camera's resolution when it was drawn.
    res: f64,
    tiles: u64,
    built: f64,
    /// Each band and its picture.
    bands: Vec<(Band, TextureHandle)>,
    /// Over terrain: each band's grid of ground heights (map units), its cells a side.
    relief: Option<(usize, Vec<Vec<f64>>)>,
    /// The extruded features, tessellated; shared with a worker building their mesh.
    shapes: Arc<Vec<ExtrudedShape>>,
    /// The point markers standing upright.
    markers: Vec<UprightMarker>,
    /// Which drape this is (counted up as each is shown): a mesh of its shapes says so.
    serial: u64,
    /// The bytes its extrusion mesh may take while kept (see [`TiltDrape::keeps`]).
    mesh_limit: usize,
}

/// The extruded features' mesh, kept between frames: built from one drape's shapes for one
/// camera, place on screen and fog. A frame for that view paints it as it is. One for the same
/// drape panned, zoomed or tilted (the same bearing and size) places its vertices again for the
/// new camera while the next mesh is built off the UI thread, as projecting, ordering and meshing
/// every feature held the window for a second or more on a city's buildings. Turning or resizing
/// builds the mesh in the frame, as before: placed, the walls' light and the shadows would turn
/// with the map. A mesh is placed only over the drape it was
/// built from: another drape of the same map change may hold other features (zoomed past a
/// layer's scale limit), so a drape drawn off the UI thread comes with its own
/// (`Drawn::extruded`). One past its drape's planned limit isn't kept at all.
struct Extruded {
    of: MeshOf,
    mesh: Arc<Mesh>,
    /// Each vertex's ground point (ground px at `of.cam`) and height above it (logical px at
    /// `of.cam`'s resolution), to place it again; shared with the frame's GPU placing.
    #[cfg_attr(target_arch = "wasm32", expect(dead_code, reason = "only the desktop places a kept mesh for another camera"))]
    ground: Arc<Vec<[f32; 2]>>,
    #[cfg_attr(target_arch = "wasm32", expect(dead_code, reason = "only the desktop places a kept mesh for another camera"))]
    up: Arc<Vec<f32>>,
    /// Which mesh this is while kept (counted up from 1 as each is kept): the GPU holds one at a time.
    id: u64,
    /// How far `mesh`'s vertices still have to move to stand where `of.rect` is: moved in place
    /// by a frame that paints it as it is once nothing else holds it. While a worker sends it to
    /// the GPU (which places it from `ground` and `up`), moving them would copy the whole mesh, so
    /// such a frame paints it where it stands.
    shift: egui::Vec2,
}

/// What an extrusion mesh was built for: the drape (`Drape::serial`) whose shapes it holds, that
/// drape's map change, the camera, the place on screen and the fog.
#[derive(Clone, Copy)]
struct MeshOf {
    serial: u64,
    key: DrapeKey,
    cam: Camera,
    rect: Rect,
    fog: rustgis_engine::map::Rgba,
}

impl PartialEq for MeshOf {
    fn eq(&self, o: &Self) -> bool {
        self.serial == o.serial && self.key == o.key && self.cam == o.cam && self.rect == o.rect && self.fog == o.fog
    }
}

/// The extrusion mesh being built off the UI thread: for which view, its stop flag, and where it
/// comes back (nothing when stopped). Dropped, its worker stops and what it sent goes with it.
#[cfg(not(target_arch = "wasm32"))]
struct MeshJob {
    of: MeshOf,
    stop: Stop,
    rx: std::sync::mpsc::Receiver<Option<Extruded>>,
}

/// The one extrusion mesh a process builds off the UI thread at a time, a mesh job's or a drape
/// worker's: a build starts once the last has ended, one stopped included. The map view hands it
/// from project to project ([`TiltDrape::for_another_project`]), so the old project's build ends
/// before the new one's starts.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Default)]
struct MeshSlot(Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>);

#[cfg(not(target_arch = "wasm32"))]
impl MeshSlot {
    fn lock(&self) -> std::sync::MutexGuard<'_, bool> {
        self.0.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Whether a build holds it.
    fn busy(&self) -> bool {
        *self.lock()
    }

    /// The slot, when no build holds it.
    fn try_hold(&self) -> Option<MeshHeld> {
        let mut busy = self.lock();
        if *busy {
            return None;
        }
        *busy = true;
        Some(MeshHeld(self.clone()))
    }

    /// The slot, once the build holding it ends; `None` once `stop` is set first.
    fn hold(&self, stop: &AtomicBool) -> Option<MeshHeld> {
        let mut busy = self.lock();
        while *busy {
            if stop.load(Ordering::Relaxed) {
                return None;
            }
            // A stop isn't signalled here: looked at a few times a second.
            busy = match self.0.1.wait_timeout(busy, std::time::Duration::from_millis(20)) {
                Ok((b, _)) => b,
                Err(e) => e.into_inner().0,
            };
        }
        *busy = true;
        Some(MeshHeld(self.clone()))
    }
}

/// A build's hold on the [`MeshSlot`], given back when dropped (the build ended, or panicked).
#[cfg(not(target_arch = "wasm32"))]
struct MeshHeld(MeshSlot);

#[cfg(not(target_arch = "wasm32"))]
impl Drop for MeshHeld {
    fn drop(&mut self) {
        *self.0.lock() = false;
        self.0.0.1.notify_all();
    }
}

/// A worker's stop flag, set when it is let go: a worker whose work nobody will take (its job
/// let go, or the map view with it, as when another project opens) stops at its next look.
#[cfg(not(target_arch = "wasm32"))]
struct Stop(Arc<AtomicBool>);

#[cfg(not(target_arch = "wasm32"))]
impl Stop {
    /// A flag not yet set, and the worker's side of it.
    fn new() -> (Self, Arc<AtomicBool>) {
        let flag = Arc::new(AtomicBool::new(false));
        (Stop(Arc::clone(&flag)), flag)
    }

    fn set(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for Stop {
    fn drop(&mut self) {
        self.set();
    }
}

/// A drape drawn, its pictures not yet textures.
struct Drawn {
    key: DrapeKey,
    ppp: f32,
    /// The view's camera it was drawn for.
    camera: Camera,
    tiles: u64,
    built: f64,
    patches: Vec<render::TiltPatch>,
    relief: Option<(usize, Vec<Vec<f64>>)>,
    shapes: Vec<ExtrudedShape>,
    markers: Vec<UprightMarker>,
    archives: render::ArchiveRevision,
    /// The mesh of its extruded features for the view it was drawn for (at the origin, in that
    /// fog), built with it off the UI thread.
    extruded: Option<(Rect, rustgis_engine::map::Rgba, Placeable)>,
}

/// What the last moving tilted frame that left something out left out, as more than egui's
/// buffers take: the 3D layers painted by egui (not placed on the GPU), and point markers past the
/// first that fit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LeftOut {
    /// The 3D shapes left out, all of that frame's.
    pub shapes: usize,
    /// The point markers in view left out, and how many were in view.
    pub markers: (usize, usize),
}

/// What the tilted map's shapes may still hand egui in a frame. egui puts the vertices of every
/// mesh in a frame in one buffer and their indices in another, grown when too small to twice
/// their size, or what the frame needs if more (egui-wgpu's `Renderer::update_buffers`). One
/// past the device's `max_buffer_size` is refused, and egui panics. A frame needing at most half
/// of it never grows one past it, so the tilted map takes up to half of each, less a sixteenth
/// kept for the rest of the window: its text, panes and the map's overlays come to a few
/// megabytes (the vertex handles, the largest, stop at 4,000), and a sixteenth of the stock
/// 256 MiB (also WebGL2's) is 16 MiB, about 800,000 vertices. The drape's bands are counted
/// against it but always drawn: a terrain band is 1,681 vertices, about 33 KB.
struct Room {
    vertex_bytes: u64,
    index_bytes: u64,
}

impl Room {
    fn of(limit: Option<u64>) -> Room {
        let room = limit.map_or(u64::MAX, |l| l / 2 - l / 16);
        Room { vertex_bytes: room, index_bytes: room }
    }

    /// `mesh`'s bytes in egui's vertex and index buffers.
    fn bytes(mesh: &Mesh) -> (u64, u64) {
        let count = |n: usize, each: usize| u64::try_from(n).unwrap_or(u64::MAX).saturating_mul(each as u64);
        (count(mesh.vertices.len(), std::mem::size_of::<Vertex>()), count(mesh.indices.len(), 4))
    }

    fn fits(&self, mesh: &Mesh) -> bool {
        let (v, i) = Room::bytes(mesh);
        v <= self.vertex_bytes && i <= self.index_bytes
    }

    fn spend(&mut self, mesh: &Mesh) {
        let (v, i) = Room::bytes(mesh);
        self.vertex_bytes = self.vertex_bytes.saturating_sub(v);
        self.index_bytes = self.index_bytes.saturating_sub(i);
    }
}

/// The drape of the moving tilted map, kept between frames while the map doesn't change.
#[derive(Default)]
pub(crate) struct TiltDrape {
    drape: Option<Drape>,
    /// The next drape, being drawn from a copy of the map handed back with it, the map change it
    /// is for, and the stop flag of the mesh it builds after.
    #[cfg(not(target_arch = "wasm32"))]
    job: Option<(DrapeKey, std::sync::mpsc::Receiver<(Drawn, Map)>, Stop)>,
    /// A job let go (its map change is past, or the map no longer tilts) whose worker is stopping:
    /// no other starts until it ends, so one worker draws at a time.
    #[cfg(not(target_arch = "wasm32"))]
    let_go: Option<std::sync::mpsc::Receiver<(Drawn, Map)>>,
    /// The map change whose drape couldn't be drawn off the UI thread (it panicked): the last one
    /// is drawn on the UI thread until the map changes.
    #[cfg(not(target_arch = "wasm32"))]
    failed: Option<DrapeKey>,
    /// The map change whose drape couldn't be drawn on the UI thread either: the last drape
    /// stays until the map changes.
    #[cfg(not(target_arch = "wasm32"))]
    broken: Option<DrapeKey>,
    /// The map change and view a worker found nothing to drape in: `warm` doesn't draw them
    /// again (each would wake the next frame) until one of them changes.
    #[cfg(not(target_arch = "wasm32"))]
    empty: Option<(DrapeKey, Camera)>,
    /// Where its workers hand over what their drapes approximated, for the map view to say
    /// (Never silent); a new drape (another project's) has its own.
    pub relay: render::ApproximationRelay,
    /// Drapes shown so far (see `Drape::serial`).
    serials: u64,
    /// The extruded features' last mesh.
    extruded: Option<Extruded>,
    /// Meshes kept so far (see `Extruded::id`).
    kept: u64,
    /// Places the kept mesh on the GPU, with egui's wgpu render state ([`TiltDrape::set_gpu`]).
    #[cfg(not(target_arch = "wasm32"))]
    placer: Option<Arc<crate::tilt_place::Placer>>,
    /// The last frame painted the kept mesh placed for another view while the next is built: the
    /// map view shows it is busy.
    standing_in: bool,
    /// The next one, being built.
    #[cfg(not(target_arch = "wasm32"))]
    mesh_job: Option<MeshJob>,
    /// The view the last frame's extruded features were for, and when a frame was first for it:
    /// one unchanged for [`REST`] has come to rest.
    #[cfg(not(target_arch = "wasm32"))]
    last_view: Option<(MeshOf, web_time::Instant)>,
    /// Tests: advance the view's clock independently of the worker and the test runner.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    frame_time: Option<web_time::Instant>,
    /// Taken by each build off the UI thread: one at a time in the process.
    #[cfg(not(target_arch = "wasm32"))]
    slot: MeshSlot,
    /// The drape whose mesh went past its planned limit: built in each frame, as before, and not
    /// kept.
    too_big: Option<u64>,
    /// The size of one buffer on egui's graphics device (its `max_buffer_size`), which bounds what
    /// a frame may hand egui (see [`Room`]); `None` for no bound (no wgpu renderer, as in tests).
    egui_limit: Option<u64>,
    /// What the last frames left out to stay within `egui_limit`, for the map view to say.
    left_out: LeftOut,
    /// Tests: the planned limit in place of the memory's.
    #[cfg(test)]
    mesh_limit: Option<usize>,
    /// The drape whose mesh a worker couldn't build (it panicked or wasn't started): built on the
    /// UI thread instead.
    #[cfg(not(target_arch = "wasm32"))]
    mesh_failed: Option<u64>,
    /// The drape whose mesh couldn't be built on the UI thread either (it panicked): it stands
    /// without its extruded features until the drape changes, rather than panic every frame.
    mesh_broken: Option<u64>,
    /// Tests: no worker can be started for a mesh.
    #[cfg(test)]
    no_threads: bool,
    /// Tests: each extrusion mesh built in the frame or with a drape counts itself here and panics.
    #[cfg(test)]
    mesh_panics: Option<Arc<std::sync::atomic::AtomicUsize>>,
}

impl TiltDrape {
    /// The drape for another project, with its own relay. Its builds off the UI thread take turns
    /// with this one's: dropped, this one's stops at its next look and ends before the new
    /// project's starts.
    pub fn for_another_project(&self) -> Self {
        TiltDrape {
            #[cfg(not(target_arch = "wasm32"))]
            slot: self.slot.clone(),
            ..Default::default()
        }
    }

    /// Lets go of the textures (the map no longer tilts), and of the drape being drawn.
    pub fn clear(&mut self) {
        self.drape = None;
        self.let_mesh_go();
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.let_job_go();
            // A let-go worker already done needn't hold its map copy until the map tilts again.
            self.let_go_running();
        }
    }

    /// Lets go of the extrusion mesh, and stops the one being built: the drape is gone or another.
    fn let_mesh_go(&mut self) {
        self.extruded = None;
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(p) = &self.placer {
            p.release();
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.stop_mesh_job();
    }

    /// Whether `mesh` may be kept over the drape: what keeping it costs while the map moves (it,
    /// a placed copy each frame and the next one being built, each about its size, with each
    /// vertex's ground point and height) within the drape's planned limit.
    fn keeps(&self, mesh: &Mesh) -> bool {
        let vertex = std::mem::size_of::<Vertex>() + std::mem::size_of::<[f32; 2]>() + std::mem::size_of::<f32>();
        let bytes = mesh.vertices.len().saturating_mul(vertex).saturating_add(mesh.indices.len().saturating_mul(4));
        #[cfg(test)]
        if let Some(limit) = self.mesh_limit {
            return bytes.saturating_mul(3) <= limit;
        }
        self.drape.as_ref().is_some_and(|d| bytes.saturating_mul(3) <= d.mesh_limit)
    }

    /// Keeps `e` as the drape's mesh, unless it is past the drape's planned limit: then none is
    /// kept, and each frame builds its own (`too_big`).
    fn keep(&mut self, mut e: Extruded) {
        // The mesh on the GPU stands in for this one while it is sent, if it can be placed for
        // this one's view (the same drape and fog, not turned); otherwise it goes now. An empty
        // one is never sent, so nothing stands in for it.
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(p) = &self.placer
            && (e.mesh.indices.is_empty()
                || !self
                    .extruded
                    .as_ref()
                    .is_some_and(|last| last.of.serial == e.of.serial && last.of.fog == e.of.fog && moved_not_turned(&last.of, &e.of)))
        {
            p.release();
        }
        if self.keeps(&e.mesh) {
            self.kept += 1;
            e.id = self.kept;
            self.extruded = Some(e);
        } else {
            self.too_big = Some(e.of.serial);
            self.let_mesh_go();
        }
    }

    /// Lets go of the drape being drawn and sets its stop flag, so its worker stops at the
    /// renderer's next check (see the `let_go` field) and builds no mesh after.
    #[cfg(not(target_arch = "wasm32"))]
    fn let_job_go(&mut self) {
        if let Some((_, rx, _stop)) = self.job.take() {
            self.let_go = Some(rx);
        }
    }

    /// Whether the worker of a job let go is still drawing.
    #[cfg(not(target_arch = "wasm32"))]
    fn let_go_running(&mut self) -> bool {
        let running = self.let_go.as_ref().is_some_and(|rx| matches!(rx.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)));
        if !running {
            self.let_go = None;
        }
        running
    }

    /// Whether there is a drape to paint.
    pub fn drawn(&self) -> bool {
        self.drape.is_some()
    }

    /// Whether the last paint showed the extruded features placed from the last view's mesh while
    /// the next is built (or waits for the build before it to end).
    pub fn standing_in(&self) -> bool {
        self.standing_in
    }

    /// egui's wgpu render state, for placing the kept mesh on the GPU: its pipeline is made once.
    /// Without one (another renderer, or none, as in tests) the mesh is placed on the CPU. With it
    /// comes the flag its uploads' workers set when they find the card out of memory, held by the
    /// map view, so it outlives this placer and this drape.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn set_gpu(&mut self, gpu: Option<(&egui_wgpu::RenderState, &Arc<AtomicBool>)>) {
        match gpu {
            Some((rs, ran_out)) if self.placer.is_none() => {
                self.placer = Some(Arc::new(crate::tilt_place::Placer::new(rs).reporting_ran_out_to(Arc::clone(ran_out))));
            }
            Some(_) => {}
            None => self.placer = None,
        }
    }

    /// Tests: what places the kept mesh on the GPU, if anything does.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(crate) fn placer(&self) -> Option<Arc<crate::tilt_place::Placer>> {
        self.placer.clone()
    }

    /// Whether a drape is being drawn off the UI thread, or one let go is still stopping before it
    /// can start: with none of this map change shown, the caller shows its last frame meanwhile
    /// rather than draw the view on the UI thread. Reaps a finished let-go worker so callers that
    /// do not invoke `prepare_with` or `warm` do not observe a stale pending state.
    pub fn pending(&mut self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        return self.job.is_some() || self.let_go_running();
        #[cfg(target_arch = "wasm32")]
        return false;
    }

    /// Tests: holds the process's slot for builds off the UI thread, so a drape being drawn with
    /// extruded features waits to build its mesh (and lands) until it is let go.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(crate) fn hold_mesh_slot(&self) -> Option<impl Drop + use<>> {
        self.slot.try_hold()
    }

    /// Whether the next drape is being drawn.
    #[cfg_attr(target_arch = "wasm32", expect(dead_code, reason = "only the desktop draws the next drape in the background"))]
    pub fn busy(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        return self.job.is_some();
        #[cfg(target_arch = "wasm32")]
        return false;
    }

    /// The drape drawn off the UI thread, once it is ready; the caches its copy of the map
    /// filled go to `map`.
    #[cfg(not(target_arch = "wasm32"))]
    fn take(&mut self, map: &mut Map) -> Option<Drawn> {
        let (key, rx, _) = self.job.as_ref()?;
        let key = *key;
        match rx.try_recv() {
            Ok((drawn, copy)) => {
                self.job = None;
                map.adopt_caches(&copy);
                Some(drawn)
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            // The worker ended without an answer: it panicked, for the map change it was started
            // for.
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.job = None;
                self.failed = Some(key);
                None
            }
        }
    }

    /// Starts drawing the drape of `map` (a copy) for `view` on a worker, waking `ctx` when it
    /// is done. False when no thread could be started.
    #[cfg(not(target_arch = "wasm32"))]
    fn start(&mut self, ctx: &egui::Context, mut map: Map, view: View, max_side: u32, key: DrapeKey, tiles: u64, time: f64) -> bool {
        // Its caller has read what the view shows into the map itself.
        map.leave_reads();
        // What the drape approximates goes to the relay of the project it is started for.
        let relay = self.relay.clone();
        // The next drape comes with its own mesh: one being built for this one is stopped, and
        // none starts until it lands (see `extrusions`).
        self.stop_mesh_job();
        let slot = self.slot.clone();
        #[cfg(test)]
        let panics = self.mesh_panics.clone();
        self.start_with(ctx, key, move |stop| {
            let mut drawn = draw(&mut map, &view, max_side, key, tiles, time, &relay);
            // Its extruded features' mesh, for the view it is drawn for: the last drape's may
            // hold other features, so it isn't placed over this one. Built once the process's
            // last build off the UI thread has ended. A panic in it, caught, leaves the drape
            // without a mesh: the frame builds one (see `extrusions`).
            if !drawn.shapes.is_empty()
                && let Some(_held) = slot.hold(stop)
            {
                let rect = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(view.width as f32, view.height as f32));
                let (_, fog) = render::tilt_sky(&map);
                let built = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    #[cfg(test)]
                    tests::mesh_panics(panics.as_ref());
                    extrusion_mesh(&drawn.shapes, rect, &view.camera, fog, stop, true)
                }));
                drawn.extruded = built.ok().flatten().map(|r| (rect, fog, r));
            }
            (drawn, map)
        })
    }

    /// Starts `work` drawing the next drape (see [`TiltDrape::start`]); it is given the job's stop
    /// flag.
    #[cfg(not(target_arch = "wasm32"))]
    fn start_with(&mut self, ctx: &egui::Context, key: DrapeKey, work: impl FnOnce(&AtomicBool) -> (Drawn, Map) + Send + 'static) -> bool {
        let (tx, rx) = std::sync::mpsc::channel();
        let (stop, flag) = Stop::new();
        let ctx = ctx.clone();
        let detail = render::rustgis_tiles::template::detail(ctx.pixels_per_point());
        let work = move || {
            render::rustgis_tiles::template::with_optional_detail(Some(detail), move || {
                // A job let go (its map change is past, or the map no longer tilts) is stopped: the
                // renderer looks between the bands and their layers (`render::cancel`).
                let _stop = render::cancel::install(Arc::clone(&flag));
                work(&flag)
            })
        };
        let work = std::panic::AssertUnwindSafe(work);
        let diagnostics = rustgis_engine::data::diagnostics::Capture::current();
        let spawned = std::thread::Builder::new().name("rustgis-tilt-drape".into()).spawn(move || {
            let _diagnostics = diagnostics.enter();
            // Without an answer (a panic) `take` finds the channel closed. It is closed before the
            // frame is woken, so the woken frame finds the job over, not still running.
            if let Ok(done) = std::panic::catch_unwind(work) {
                let _ = tx.send(done);
            }
            drop(tx);
            ctx.request_repaint();
        });
        if spawned.is_ok() {
            self.job = Some((key, rx, stop));
        }
        spawned.is_ok()
    }

    /// Makes `drawn` the drape, its pictures textures (reusing the last drape's).
    fn show(&mut self, ctx: &egui::Context, drawn: Drawn, map: &Map) {
        if !drawn.archives.current([map]) {
            return;
        }
        // Something to drape: `warm` keeps it up to date again.
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.empty = None;
        }
        self.let_mesh_go();
        let options = TextureOptions { mipmap_mode: Some(TextureFilter::Linear), ..TextureOptions::LINEAR };
        let mut old = self.drape.take().map(|d| d.bands).unwrap_or_default().into_iter().map(|b| b.1);
        let bands: Vec<(Band, TextureHandle)> = drawn
            .patches
            .into_iter()
            .enumerate()
            .map(|(i, p)| {
                let img =
                    egui::ColorImage::from_rgba_premultiplied([p.pixmap.width() as usize, p.pixmap.height() as usize], p.pixmap.data());
                let tex = match old.next() {
                    Some(mut t) => {
                        t.set(img, options);
                        t
                    }
                    None => ctx.load_texture(format!("tilt_drape_{i}"), img, options),
                };
                (p.band, tex)
            })
            .collect();
        let Drawn { key, ppp, camera, tiles, built, relief, shapes, markers, extruded, .. } = drawn;
        self.serials += 1;
        let serial = self.serials;
        // Planned once a drape: it reads what the computer has free.
        let mesh_limit = rustgis_engine::data::memory::planned(MESH_FLOOR, usize::MAX, 1);
        let shapes = Arc::new(shapes);
        self.drape = Some(Drape { key, ppp, res: camera.res, tiles, built, bands, relief, shapes, markers, serial, mesh_limit });
        if let Some((rect, fog, r)) = extruded {
            let of = MeshOf { serial, key, cam: camera, rect, fog };
            self.keep(Extruded {
                of,
                mesh: Arc::new(r.mesh),
                ground: Arc::new(r.ground),
                up: Arc::new(r.up),
                id: 0,
                shift: egui::Vec2::ZERO,
            });
        }
    }

    /// Shows the drape a worker finished for this map change (`key`, at `drape_ppp`), and lets
    /// go of a job for an earlier one (an edit while it ran): its drape would be thrown away.
    #[cfg(not(target_arch = "wasm32"))]
    fn adopt(&mut self, ctx: &egui::Context, map: &mut Map, key: DrapeKey, drape_ppp: f32) {
        // A drape let go that has come back (its map copy, perhaps its mesh) isn't kept.
        self.let_go_running();
        // One begun before the drape shown was drawn (by `prepare`, on the UI thread) is older.
        if let Some(drawn) = self.take(map)
            && drawn.key == key
            && drawn.ppp == drape_ppp
            && drawn.archives.current([&*map])
            && self.drape.as_ref().is_none_or(|d| d.built <= drawn.built)
        {
            if drawn.patches.is_empty() {
                // Nothing to drape where the view was when it started; it may have moved on to
                // ground since, so the drape is drawn here for where it is now.
                self.drape = None;
                self.let_mesh_go();
                self.empty = Some((key, drawn.camera));
            } else {
                self.show(ctx, drawn, map);
            }
        }
        if self.job.as_ref().is_some_and(|(k, _, _)| *k != key) {
            self.let_job_go();
        }
    }

    /// Whether the drape shows this map change as it is now over the `w × h` view of `cam`:
    /// drawn at about its zoom, covering it, and with the tiles come since (or drawn just now).
    fn fresh(&self, cam: &Camera, key: DrapeKey, drape_ppp: f32, tiles: u64, w: f64, h: f64, time: f64) -> bool {
        self.drape.as_ref().is_some_and(|d| {
            d.key == key
                && d.ppp == drape_ppp
                && cam.res * MAX_ZOOM_IN >= d.res
                && (d.tiles == tiles || time - d.built < TILE_REFRESH)
                && covers(cam, w, h, &d.bands)
        })
    }

    /// While the map rests, draws its drape again off the UI thread when it is out of date (tiles
    /// came, the view moved past it) or there is none, so the next gesture starts on a drape of
    /// the map as it is: one drawn when the gesture starts shows what the map showed then (on a
    /// map just opened, nothing). In the browser, with no threads, the gesture draws it.
    pub fn warm(&mut self, ctx: &egui::Context, map: &mut Map, key: DrapeKey, tiles: u64, w: f64, h: f64, ppp: f32, time: f64) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let drape_ppp = ppp.min(1.0);
            self.adopt(ctx, map, key, drape_ppp);
            if self.busy()
                || self.let_go_running()
                || self.failed == Some(key)
                || self.empty == Some((key, map.camera))
                || self.fresh(&map.camera, key, drape_ppp, tiles, w, h, time)
            {
                return;
            }
            let max_side = ctx.input(|i| i.max_texture_side).clamp(256, 4096) as u32;
            let view = View { width: w, height: h, pixels_per_point: f64::from(drape_ppp), camera: map.camera, sky: true };
            render::sync_tilted_view(map, &view);
            // No worker: the next gesture draws it on the UI thread, as `prepare` does.
            if !self.start(ctx, map.clone(), view, max_side, key, tiles, time) {
                self.failed = Some(key);
            }
        }
        #[cfg(target_arch = "wasm32")]
        let _ = (ctx, map, key, tiles, w, h, ppp, time);
    }

    /// [`TiltDrape::prepare_with`], the first drape of a map change drawn at once.
    #[cfg(test)]
    pub fn prepare(&mut self, ctx: &egui::Context, map: &mut Map, key: DrapeKey, tiles: u64, w: f64, h: f64, ppp: f32, time: f64) -> bool {
        self.prepare_with(ctx, map, key, tiles, w, h, ppp, time, false)
    }

    /// Makes sure the drape covers the tilted `w × h` view of `map`, drawing it again when the
    /// view has moved or zoomed past it or the map changed. One following the view is drawn off
    /// the UI thread, the last staying on screen meanwhile. So, with `first_off_frame`, is the
    /// first of a map change (the first tilt, a zoom command, an edit), with its extrusion mesh:
    /// drawn here, a city's buildings held the window for seconds. The last drape, of the change
    /// before, shows until it lands; with none (the first tilt), false and [`TiltDrape::pending`]
    /// meanwhile, while the caller shows its last frame. A newer map change, or the map no longer
    /// tilting, stops it. Without `first_off_frame`, and in the browser (no threads), it is drawn
    /// at once. False when there is nothing to drape.
    pub fn prepare_with(
        &mut self,
        ctx: &egui::Context,
        map: &mut Map,
        key: DrapeKey,
        tiles: u64,
        w: f64,
        h: f64,
        ppp: f32,
        time: f64,
        first_off_frame: bool,
    ) -> bool {
        let cam = map.camera;
        // A screen's worth of detail at most: the settled frame is sharp.
        let drape_ppp = ppp.min(1.0);
        #[cfg(not(target_arch = "wasm32"))]
        self.adopt(ctx, map, key, drape_ppp);
        if self.fresh(&cam, key, drape_ppp, tiles, w, h, time) {
            return true;
        }
        let max_side = ctx.input(|i| i.max_texture_side).clamp(256, 4096) as u32;
        let view = View { width: w, height: h, pixels_per_point: f64::from(drape_ppp), camera: cam, sky: true };
        // The view moved on, or tiles came: the last drape shows until the next is drawn. One
        // that couldn't be drawn off the UI thread is drawn here. So is the first of a map change,
        // unless it is to be drawn off the UI thread too: then the last drape, of the change
        // before, shows meanwhile (every command is a change, a zoom too), or none.
        #[cfg(not(target_arch = "wasm32"))]
        if self.failed != Some(key) && (first_off_frame || self.drape.as_ref().is_some_and(|d| d.key == key && d.ppp == drape_ppp)) {
            if self.busy() || self.let_go_running() {
                return self.drape.is_some();
            }
            // Nothing to drape where the view is: not drawn again until it moves (each would wake
            // the next frame).
            if self.drape.is_none() && self.empty == Some((key, cam)) {
                return false;
            }
            // Read what the view shows into the map itself, as the settled frame does.
            render::sync_tilted_view(map, &view);
            if self.start(ctx, map.clone(), view, max_side, key, tiles, time) {
                return self.drape.is_some();
            }
        }
        #[cfg(target_arch = "wasm32")]
        let _ = first_off_frame;
        #[cfg(not(target_arch = "wasm32"))]
        let drawn = if self.failed == Some(key) {
            if self.broken == Some(key) {
                return self.drape.is_some();
            }
            // On a copy, the panic caught: one from the map's own data comes again here. As for the
            // worker's, the reads are the map's to take in.
            render::sync_tilted_view(map, &view);
            let mut copy = map.clone();
            copy.leave_reads();
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| draw(&mut copy, &view, max_side, key, tiles, time, &self.relay)))
            {
                Ok(drawn) => {
                    map.adopt_caches(&copy);
                    drawn
                }
                Err(_) => {
                    self.broken = Some(key);
                    return self.drape.is_some();
                }
            }
        } else {
            draw(map, &view, max_side, key, tiles, time, &self.relay)
        };
        #[cfg(target_arch = "wasm32")]
        let drawn = draw(map, &view, max_side, key, tiles, time, &self.relay);
        if drawn.patches.is_empty() {
            self.drape = None;
            self.let_mesh_go();
            return false;
        }
        self.show(ctx, drawn, map);
        true
    }

    /// Paints the tilted map in `rect`: the sky, and the drape's bands, farthest first.
    pub fn paint(&mut self, ctx: &egui::Context, painter: &Painter, rect: Rect, map: &Map) {
        let (w, h) = (rect.width() as f64, rect.height() as f64);
        let cam = map.camera;
        let (sky, fog) = render::tilt_sky(map);
        painter.rect_filled(rect, 0.0, c32(fog));
        if let Some(y) = cam.sky_y(h) {
            let y = rect.min.y + (y as f32).min(rect.height());
            let mut m = Mesh::default();
            let (top, bottom) = (c32(sky), c32(fog));
            for (p, c) in [(rect.left_top(), top), (rect.right_top(), top), (pos2(rect.max.x, y), bottom), (pos2(rect.min.x, y), bottom)] {
                m.colored_vertex(p, c);
            }
            m.add_triangle(0, 1, 2);
            m.add_triangle(0, 2, 3);
            painter.add(Shape::mesh(m));
        }
        // (The sky's four vertices aren't counted.)
        let mut room = Room::of(self.egui_limit);
        for mesh in self.meshes(rect, &cam, w, h) {
            room.spend(&mesh);
            painter.add(Shape::mesh(mesh));
        }
        if let Some(shape) = self.extrusion_shape(ctx, rect, &cam, fog) {
            // Placed on the GPU, a paint callback takes none of egui's buffers. Painted by egui
            // past what its buffers take, it is left out of the moving frame; the settled frame,
            // a picture, has it.
            match &shape {
                Shape::Mesh(mesh) if !room.fits(mesh) => {
                    self.left_out.shapes = self.drape.as_ref().map_or(0, |d| d.shapes.len());
                }
                _ => {
                    if let Shape::Mesh(mesh) = &shape {
                        room.spend(mesh);
                    }
                    painter.add(shape);
                }
            }
        }
        let (markers, left, of) = self.markers(rect, &cam, fog, &room);
        if left > 0 {
            self.left_out.markers = (left, of);
        }
        if let Some(mesh) = markers {
            painter.add(Shape::mesh(mesh));
        }
    }

    /// egui's graphics device's `max_buffer_size`, which bounds what each frame hands egui
    /// ([`Room`]); `None` for no bound.
    pub(crate) fn set_egui_limit(&mut self, limit: Option<u64>) {
        self.egui_limit = limit;
    }

    /// What frames left out since this was last asked, to stay within what egui's buffers take.
    pub(crate) fn take_left_out(&mut self) -> LeftOut {
        std::mem::take(&mut self.left_out)
    }

    /// The point markers standing upright on the drape, as one mesh in their order: each one's
    /// selection halo, fill and outline, sized and fogged by its distance as in the settled frame.
    /// Those past what `room` takes are left out, the first in their order kept: with the mesh,
    /// how many in view were left out, of how many.
    fn markers(&self, rect: Rect, cam: &Camera, fog: rustgis_engine::map::Rgba, room: &Room) -> (Option<Mesh>, usize, usize) {
        let Some(d) = self.drape.as_ref() else { return (None, 0, 0) };
        let (w, h) = (rect.width() as f64, rect.height() as f64);
        let mut mesh = Mesh::default();
        let (mut left, mut of) = (0, 0);
        for m in &d.markers {
            let (vertices, indices) = (mesh.vertices.len(), mesh.indices.len());
            let Some((x, y, k, t)) = m.place(cam, w, h) else { continue };
            let s = m.look(k, fog, t);
            let (x, y) = (rect.min.x + x as f32, rect.min.y + y as f32);
            let r = s.size.max(1.0) / 2.0;
            let reach = r * 1.2 + s.stroke_width.max(0.0) + 4.0;
            if x < rect.min.x - reach || y < rect.min.y - reach || x > rect.max.x + reach || y > rect.max.y + reach {
                continue;
            }
            of += 1;
            if left > 0 {
                left += 1;
                continue;
            }
            let outline = render::marker_outline(s.marker, x, y, r);
            if m.selected {
                ring(&mut mesh, (x, y), &outline, 1.75, c32(render::SELECTION));
            }
            fan(
                &mut mesh,
                std::iter::once(pos2(x, y))
                    .chain(outline.iter().map(|p| pos2(p.0, p.1)))
                    .chain(outline.first().map(|p| pos2(p.0, p.1)))
                    .map(Some),
                c32(s.fill),
            );
            if s.stroke_width > 0.0 && s.stroke.a() > 0 {
                ring(&mut mesh, (x, y), &outline, s.stroke_width / 2.0, c32(s.stroke));
            }
            if !room.fits(&mesh) {
                mesh.vertices.truncate(vertices);
                mesh.indices.truncate(indices);
                left = 1;
            }
        }
        ((!mesh.indices.is_empty()).then_some(mesh), left, of)
    }

    /// [`TiltDrape::extrusion_shape`] as a mesh: placed on the CPU, with no GPU to place it.
    #[cfg(test)]
    fn extrusions(&mut self, ctx: &egui::Context, rect: Rect, cam: &Camera, fog: rustgis_engine::map::Rgba) -> Option<Arc<Mesh>> {
        match self.extrusion_shape(ctx, rect, cam, fog)? {
            Shape::Mesh(m) => Some(m),
            _ => None,
        }
    }

    /// The extruded features standing on the drape in perspective, as one mesh (see
    /// [`extrusion_mesh`]): the one kept for this view, or, when the map only moved without
    /// turning (panned, zoomed or tilted), the last one of this drape placed for it while the next
    /// is built off the UI thread. Placed, it holds what the last build held: a feature that was
    /// past the view's reach or behind the eye then is missing until the next lands, and after a
    /// tilt the walls facing the eye and the fog are the last view's. With egui's wgpu render
    /// state it is drawn from the GPU (`tilt_place`), the kept mesh for its own view too, the one
    /// sent before it standing in until a worker has sent it; without, or past the device's
    /// buffer size, it is placed here. Built here: the browser's, the first mesh of a drape drawn
    /// on the UI thread, one for a view turned or resized (placed, the walls' light and the
    /// shadows would turn with it), one past the drape's planned limit (not kept) and one a
    /// worker couldn't build.
    fn extrusion_shape(&mut self, ctx: &egui::Context, rect: Rect, cam: &Camera, fog: rustgis_engine::map::Rgba) -> Option<Shape> {
        self.standing_in = false;
        let d = self.drape.as_ref()?;
        let of = MeshOf { serial: d.serial, key: d.key, cam: *cam, rect, fog };
        let shapes = Arc::clone(&d.shapes);
        #[cfg(not(target_arch = "wasm32"))]
        let still = {
            let now = web_time::Instant::now();
            #[cfg(test)]
            let now = self.frame_time.unwrap_or(now);
            match self.last_view {
                Some((last, since)) if last == of => now.duration_since(since),
                _ => {
                    self.last_view = Some((of, now));
                    std::time::Duration::ZERO
                }
            }
        };
        #[cfg(not(target_arch = "wasm32"))]
        self.take_mesh(&of);
        // The same view at another place on the screen (a drape's own mesh is built at the
        // origin): its vertices moved there once, now if nothing else holds the mesh, or else by
        // the frame that paints it as it is (see `Extruded::shift`).
        if let Some(e) =
            self.extruded.as_mut().filter(|e| e.of.rect.min != rect.min && e.of.rect.size() == rect.size() && MeshOf { rect, ..e.of } == of)
        {
            let by = e.shift + (rect.min - e.of.rect.min);
            match Arc::get_mut(&mut e.mesh) {
                Some(mesh) => {
                    mesh.translate(by);
                    e.shift = egui::Vec2::ZERO;
                }
                None => e.shift = by,
            }
            e.of.rect = rect;
        }
        // Back on the kept mesh's view: a build for another view stops once the view has rested,
        // as below.
        #[cfg(not(target_arch = "wasm32"))]
        if self.extruded.as_ref().is_some_and(|e| e.of == of) {
            self.stop_left_build_at_rest(ctx, &of, still);
        }
        if let Some(e) = self.extruded.as_ref().filter(|e| e.of == of) {
            if e.mesh.indices.is_empty() {
                return None;
            }
            // On the GPU it isn't sent again each frame, as egui sends its own meshes; until it
            // is there, the mesh sent before it stands in.
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(placed) = self.placed_on_gpu(ctx, rect, cam) {
                self.standing_in = matches!(placed, crate::tilt_place::Placed::StandingIn(_));
                return Some(placed.into_shape());
            }
            let e = self.extruded.as_mut()?;
            // Moved on the screen while its first upload's worker holds it (nothing on the GPU yet
            // to place it): painted where it stands for those frames (about a tenth of a second)
            // rather than copied on the UI thread, the whole mesh, about 220 MB on a city's
            // buildings. Once nothing else holds it, it is moved in place.
            if e.shift != egui::Vec2::ZERO
                && let Some(mesh) = Arc::get_mut(&mut e.mesh)
            {
                mesh.translate(e.shift);
                e.shift = egui::Vec2::ZERO;
            }
            return Some(Shape::Mesh(Arc::clone(&e.mesh)));
        }
        #[cfg(not(target_arch = "wasm32"))]
        if self.mesh_failed != Some(of.serial)
            && self.extruded.as_ref().is_some_and(|e| e.of.serial == of.serial && e.of.fog == of.fog && moved_not_turned(&e.of, &of))
        {
            // One build off the UI thread at a time; a drape being drawn comes with its own. One
            // that can't be started leaves the mesh to this frame. One running for a view since
            // left goes on while the map moves: what it builds is placed as this one is, and
            // stopping each for the next would build none until the map rests. Once the view has
            // come to rest (unchanged for `REST`, looked at again then) it is stopped, and the
            // next is built for this view: what it would build only stands in, and this view's
            // would be built after it, as at the end of each wheel zoom, which built for the view
            // after its first step.
            self.stop_left_build_at_rest(ctx, &of, still);
            if self.mesh_job.is_some() || self.busy() || self.slot.busy() || self.start_mesh(ctx, Arc::clone(&shapes), of) {
                self.standing_in = true;
                if let Some(placed) = self.placed_on_gpu(ctx, rect, cam) {
                    return Some(placed.into_shape());
                }
                let placed = place(self.extruded.as_ref()?, rect, cam);
                return (!placed.indices.is_empty()).then(|| Shape::Mesh(Arc::new(placed)));
            }
            self.mesh_failed = Some(of.serial);
        }
        #[cfg(target_arch = "wasm32")]
        let _ = ctx;
        if self.mesh_broken == Some(of.serial) {
            return None;
        }
        // Built here, it is this view's: one being built for another isn't wanted.
        #[cfg(not(target_arch = "wasm32"))]
        self.stop_mesh_job();
        // A panic here, caught, isn't met again each frame (as the drape's `broken`). Past the
        // drape's planned limit the mesh isn't kept, so it is built without what placing it takes.
        let placing = self.too_big != Some(of.serial);
        let built = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            #[cfg(test)]
            tests::mesh_panics(self.mesh_panics.as_ref());
            extrusion_mesh(&shapes, rect, cam, fog, &AtomicBool::new(false), placing)
        }));
        let Ok(built) = built else {
            self.mesh_broken = Some(of.serial);
            return None;
        };
        let r = built?;
        let mesh = Arc::new(r.mesh);
        if placing {
            self.keep(Extruded {
                of,
                mesh: Arc::clone(&mesh),
                ground: Arc::new(r.ground),
                up: Arc::new(r.up),
                id: 0,
                shift: egui::Vec2::ZERO,
            });
        }
        (!mesh.indices.is_empty()).then_some(Shape::Mesh(mesh))
    }

    /// Stops the mesh being built for a view other than `of` once the view has been `of` for
    /// [`REST`] (`still`); until then asks for the frame that looks again.
    #[cfg(not(target_arch = "wasm32"))]
    fn stop_left_build_at_rest(&mut self, ctx: &egui::Context, of: &MeshOf, still: std::time::Duration) {
        if self.mesh_job.as_ref().is_some_and(|j| j.of != *of) {
            match REST.checked_sub(still).filter(|left| !left.is_zero()) {
                None => self.stop_mesh_job(),
                Some(left) => ctx.request_repaint_after(left),
            }
        }
    }

    /// The kept mesh placed on the GPU for `cam` in `rect`: the kept mesh itself, or the one sent
    /// before it standing in while it is sent (see `tilt_place`). `None` for the CPU to place it.
    #[cfg(not(target_arch = "wasm32"))]
    fn placed_on_gpu(&self, ctx: &egui::Context, rect: Rect, cam: &Camera) -> Option<crate::tilt_place::Placed> {
        let last = self.extruded.as_ref()?;
        let kept = crate::tilt_place::ToPlace { id: last.id, mesh: &last.mesh, ground: &last.ground, up: &last.up, cam: last.of.cam };
        self.placer.as_ref()?.shape(ctx, kept, rect, cam)
    }

    /// Takes the mesh a worker built, when it is of the drape and fog `of` asks for and no mesh
    /// for `of`'s very view is kept (the view came back to it meanwhile); stops one of another
    /// drape or fog, whose mesh would be thrown away.
    #[cfg(not(target_arch = "wasm32"))]
    fn take_mesh(&mut self, of: &MeshOf) {
        let Some(job) = &self.mesh_job else { return };
        if job.of.serial != of.serial || job.of.fog != of.fog {
            self.stop_mesh_job();
            return;
        }
        match job.rx.try_recv() {
            Ok(built) => {
                self.mesh_job = None;
                if let Some(built) = built.filter(|_| self.extruded.as_ref().is_none_or(|e| e.of != *of)) {
                    self.keep(built);
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            // It panicked: this drape's mesh is built on the UI thread.
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.mesh_job = None;
                self.mesh_failed = Some(of.serial);
            }
        }
    }

    /// Stops the mesh being built and lets go of it, with any mesh it has sent: its worker ends
    /// at its next look, and no other build starts until it has (see [`MeshSlot`]).
    #[cfg(not(target_arch = "wasm32"))]
    fn stop_mesh_job(&mut self) {
        // Dropped with it: the result's receiver, and whatever was sent to it.
        if let Some(job) = self.mesh_job.take() {
            job.stop.set();
        }
    }

    /// Starts building the mesh of `shapes` (those of the drape `of` names) for its view on a
    /// worker, waking `ctx` when it is done. False when no thread could be started; true too when
    /// another build took the process's slot first (a later frame starts it).
    #[cfg(not(target_arch = "wasm32"))]
    fn start_mesh(&mut self, ctx: &egui::Context, shapes: Arc<Vec<ExtrudedShape>>, of: MeshOf) -> bool {
        self.start_mesh_with(ctx, of, move |stop| {
            extrusion_mesh(&shapes, of.rect, &of.cam, of.fog, stop, true).map(|r| Extruded {
                of,
                mesh: Arc::new(r.mesh),
                ground: Arc::new(r.ground),
                up: Arc::new(r.up),
                id: 0,
                shift: egui::Vec2::ZERO,
            })
        })
    }

    /// Starts `work` building the mesh for `of` (see [`TiltDrape::start_mesh`]); it is given the
    /// job's stop flag.
    #[cfg(not(target_arch = "wasm32"))]
    fn start_mesh_with(
        &mut self,
        ctx: &egui::Context,
        of: MeshOf,
        work: impl FnOnce(&AtomicBool) -> Option<Extruded> + Send + 'static,
    ) -> bool {
        #[cfg(test)]
        if self.no_threads {
            return false;
        }
        let Some(held) = self.slot.try_hold() else { return true };
        let (tx, rx) = std::sync::mpsc::channel();
        let (stop, flag) = Stop::new();
        let ctx = ctx.clone();
        let spawned = std::thread::Builder::new().name("rustgis-tilt-extrusions".into()).spawn(move || {
            // Without an answer (a panic) `take_mesh` finds the channel closed, before the frame
            // it wakes looks.
            let built = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&flag)));
            // Given back before the frame wakes, so it can start the next.
            drop(held);
            if let Ok(built) = built {
                let _ = tx.send(built);
            }
            drop(tx);
            ctx.request_repaint();
        });
        if spawned.is_ok() {
            self.mesh_job = Some(MeshJob { of, stop, rx });
        }
        spawned.is_ok()
    }

    /// The drape's meshes for `cam` in `rect`, farthest band first. A band with nothing in front
    /// of the camera has no mesh: egui-wgpu can't draw an empty one. Over terrain each vertex is
    /// raised to the ground's height, each band keeps to its own stretch of ground, and its
    /// cells are ordered far to near, so nearer slopes hide what lies behind them.
    fn meshes(&self, rect: Rect, cam: &Camera, w: f64, h: f64) -> Vec<Mesh> {
        let Some(d) = &self.drape else { return Vec::new() };
        let last = d.bands.len().saturating_sub(1);
        d.bands
            .iter()
            .enumerate()
            .rev()
            .filter_map(|(bi, (b, tex))| {
                let relief = d.relief.as_ref().and_then(|(n, hs)| Some((*n, hs.get(bi)?)));
                let cells = relief.map_or(CELLS, |(n, _)| n);
                let n = cells + 1;
                let mut mesh = Mesh::with_texture(tex.id());
                let mut depth = Vec::with_capacity(n * n);
                for j in 0..n {
                    for i in 0..n {
                        let (u, v) = (i as f64 / cells as f64, j as f64 / cells as f64);
                        let m = b.camera.to_map(u * b.width, v * b.height, b.width, b.height);
                        // Past the view's reach is sky, as in the settled frame.
                        let k = cam.depth_scale(m, h).filter(|k| *k >= 1.0 / FAR);
                        let up = relief.and_then(|(_, hs)| hs.get(j * n + i)).map_or(0.0, |hm| hm / cam.res.max(1e-9));
                        let (gu, gv) = cam.ground_px(m);
                        let s = cam.project_raised(gu, gv, up, w, h).filter(|s| k.is_some() && s.0.is_finite() && s.1.is_finite());
                        depth.push(s.and(k).map(|k| 1.0 / k));
                        let (x, y) = s.unwrap_or((0.0, 0.0));
                        mesh.vertices.push(Vertex {
                            pos: pos2(rect.min.x + x as f32, rect.min.y + y as f32),
                            uv: pos2(u as f32, v as f32),
                            color: Color32::WHITE,
                        });
                    }
                }
                // Over terrain, its own ground: the nearest band reaches the bottom of the view,
                // the farthest the sky; a little over at the seams.
                let (d0, d1) = if relief.is_some() {
                    let (d0, d1) = (if bi == 0 { 0.0 } else { b.depth.0 }, if bi == last { f64::INFINITY } else { b.depth.1 });
                    let margin = ((d1.min(FAR) - d0) * 0.02).max(0.0);
                    (d0 - margin, d1 + margin)
                } else {
                    (f64::NEG_INFINITY, f64::INFINITY)
                };
                let mut quads: Vec<(f64, [u32; 4])> = Vec::new();
                for j in 0..cells {
                    for i in 0..cells {
                        let k = j * n + i;
                        let quad = [k, k + 1, k + n, k + n + 1];
                        let ds: Option<Vec<f64>> = quad.iter().map(|&q| depth.get(q).copied().flatten()).collect();
                        let Some(ds) = ds else { continue };
                        let mean = ds.iter().sum::<f64>() / 4.0;
                        if mean >= d0 && mean <= d1 {
                            quads.push((mean, quad.map(|q| q as u32)));
                        }
                    }
                }
                if relief.is_some() {
                    quads.sort_by(|a, b| b.0.total_cmp(&a.0));
                }
                for (_, [a, b, c, e]) in quads {
                    mesh.add_triangle(a, b, e);
                    mesh.add_triangle(a, e, c);
                }
                (!mesh.indices.is_empty()).then_some(mesh)
            })
            .collect()
    }
}

/// How many features an extrusion mesh is built for between looks at its stop flag.
const STOP_EVERY: usize = 512;

/// The bytes a kept extrusion mesh plans for at least (in the browser, all it may take): see
/// [`TiltDrape::keeps`].
const MESH_FLOOR: usize = 64 << 20;

/// A mesh with each vertex's ground point (ground px) and height above it (logical px at the
/// camera's resolution), as [`Extruded`] keeps it; only the mesh when it isn't `placing`.
#[derive(Default)]
struct Placeable {
    mesh: Mesh,
    ground: Vec<[f32; 2]>,
    up: Vec<f32>,
    placing: bool,
}

impl Placeable {
    /// Adds a vertex seen `at` on screen, standing `up` px above `ground`.
    fn vertex(&mut self, at: egui::Pos2, ground: (f64, f64), up: f64, color: Color32) {
        self.mesh.colored_vertex(at, color);
        if self.placing {
            self.ground.push([ground.0 as f32, ground.1 as f32]);
            self.up.push(up as f32);
        }
    }

    /// Adds a convex polygon of ground points `up` px above the ground, seen on screen through
    /// `at`, as a fan of triangles in one colour; nothing when a point can't be seen or there are
    /// fewer than three (as [`fan`]).
    fn fan(&mut self, pts: &[(f64, f64)], up: f64, color: Color32, at: impl Fn(f64, f64, f64) -> Option<egui::Pos2>) {
        let seen: Option<Vec<egui::Pos2>> = pts.iter().map(|p| at(p.0, p.1, up).filter(|s| s.x.is_finite() && s.y.is_finite())).collect();
        let Some(seen) = seen.filter(|s| s.len() >= 3) else { return };
        let k = self.mesh.vertices.len() as u32;
        for (s, g) in seen.iter().zip(pts) {
            self.vertex(*s, *g, up, color);
        }
        for i in 1..seen.len() as u32 - 1 {
            self.mesh.add_triangle(k, k + i, k + i + 1);
        }
    }
}

/// The extruded `shapes` standing on the drape in perspective for `cam` in `rect`, as one mesh:
/// features far to near, each one's walls (facing the eye, lit by their facing and darker toward
/// their foot, far first) then its roof; fading into `fog` with distance. Heights are each
/// feature's own, in the camera's units at its place. Each vertex's ground point and height come
/// with it, to place it again, when `placing` (a mesh not kept needs neither). `None` once `stop` is set: it looks
/// every [`STOP_EVERY`] features, not within one, so a feature with a very large outline is built whole before the
/// next look. The depth sort is one step without a look at `stop`.
fn extrusion_mesh(
    shapes: &[ExtrudedShape],
    rect: Rect,
    cam: &Camera,
    fog: rustgis_engine::map::Rgba,
    stop: &AtomicBool,
    placing: bool,
) -> Option<Placeable> {
    let stopped = |i: usize| i.is_multiple_of(STOP_EVERY) && stop.load(Ordering::Relaxed);
    let (w, h) = (rect.width() as f64, rect.height() as f64);
    let pos = |p: (f64, f64)| pos2(rect.min.x + p.0 as f32, rect.min.y + p.1 as f32);
    let at = |u: f64, v: f64, up: f64| cam.project_raised(u, v, up, w, h).map(pos);
    let ground = |s: &ExtrudedShape, p: &[f32; 2]| cam.ground_px(Coord::new(s.origin.x + f64::from(p[0]), s.origin.y + f64::from(p[1])));
    // Far (up the screen) first. A feature is drawn while any of its outline is in front of
    // the eye and within the view's reach (past it is sky); its middle places it and fogs it.
    let mut order: Vec<(f64, f64, usize)> = Vec::new();
    for (i, s) in shapes.iter().enumerate() {
        if stopped(i) {
            return None;
        }
        if s.rings.iter().flatten().any(|c| cam.depth_scale(*c, h).is_some_and(|k| k * FAR >= 1.0)) {
            let depth = cam.depth_scale(s.center, h).map_or(1.0, |k| 1.0 / k.max(1e-9));
            order.push((cam.ground_px(s.center).1, depth, i));
        }
    }
    order.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    type Rings = Vec<Vec<(f64, f64)>>;
    let to_ground = |rings: &[Vec<Coord>]| -> Rings { rings.iter().map(|r| r.iter().map(|c| cam.ground_px(*c)).collect()).collect() };
    let mut placed: Vec<(&ExtrudedShape, f64, f64, f64, Rings, Rings)> = Vec::with_capacity(order.len());
    for (n, &(_, depth, i)) in order.iter().enumerate() {
        if stopped(n) {
            return None;
        }
        let Some(s) = shapes.get(i) else { continue };
        let foot = render::base_within(s.base_height / cam.res.max(1e-9), 1e7);
        let up = (s.height / cam.res.max(1e-9)).clamp(0.0, 1e7 - foot);
        placed.push((s, depth, foot, up, to_ground(&s.rings), to_ground(&s.holes)));
    }
    let mut out = Placeable { placing, ..Default::default() };
    // Shadows on the ground first, under every feature.
    for (n, (s, _, foot, up, rings, holes)) in placed.iter().filter(|x| x.0.shadows).enumerate() {
        if stopped(n) {
            return None;
        }
        let shade = Color32::from_black_alpha((60 * u16::from(s.fill.a()) / 255) as u8);
        // Raised, a hole's walls cast too: the footprint moved by the base, which no longer sits
        // under the roof, is the top one's and every edge's sweep between them.
        let swept: &[Vec<(f64, f64)>] = if *foot > 0.0 { holes } else { &[] };
        for side in
            render::tilted_shadow_sides(cam, h, rings, *foot, *up).into_iter().chain(render::tilted_shadow_sides(cam, h, swept, *foot, *up))
        {
            out.fan(&side, 0.0, shade, at);
        }
        // The footprint moved away from the light: the roof's triangles on the ground.
        let (du, dv) = render::shadow_shift(*foot + *up);
        for [a, b, c] in s.roof_indices.as_chunks::<3>().0 {
            let tri: Option<Vec<(f64, f64)>> =
                [a, b, c].iter().map(|&&k| s.roof.get(k as usize).map(|p| ground(s, p)).map(|(u, v)| (u + du, v + dv))).collect();
            let Some(tri) = tri else { continue };
            out.fan(&render::clip_near(&tri, cam.near_v(0.0, h)), 0.0, shade, at);
        }
    }
    for (n, (s, depth, foot, up, rings, holes)) in placed.iter().enumerate() {
        if stopped(n) {
            return None;
        }
        let t = ((depth - FAR * 0.5) / (FAR * 0.5)).clamp(0.0, 1.0);
        // Fog fades the colour, not the layer's transparency (the alpha stays).
        let base = s.fill.lerp(fog, t * t * (3.0 - 2.0 * t)).with_alpha(s.fill.a());
        let roof = *foot + *up;
        for wall in render::tilted_walls(cam, w, h, rings, holes, *foot, *up, s.face_culling, s.lighting) {
            let (top_colour, foot_colour) = (c32(base.shade(wall.top)), c32(base.shade(wall.foot)));
            let ([fa, fb, tb, ta], [a, b]) = (wall.quad, wall.ends);
            let k = out.mesh.vertices.len() as u32;
            for (p, g, up, c) in
                [(fa, a, *foot, foot_colour), (fb, b, *foot, foot_colour), (tb, b, roof, top_colour), (ta, a, roof, top_colour)]
            {
                out.vertex(pos(p), g, up, c);
            }
            out.mesh.add_triangle(k, k + 1, k + 2);
            out.mesh.add_triangle(k, k + 2, k + 3);
        }
        // The roof's triangles, each cut where it reaches behind the eye.
        let color = c32(base);
        let v_max = cam.near_v(roof, h);
        for [a, b, c] in s.roof_indices.as_chunks::<3>().0 {
            let tri: Option<Vec<(f64, f64)>> = [a, b, c].iter().map(|&&k| s.roof.get(k as usize).map(|p| ground(s, p))).collect();
            let Some(tri) = tri else { continue };
            out.fan(&render::clip_near(&tri, v_max), roof, color, at);
        }
    }
    Some(out)
}

/// Whether the view `to` is the view `from` moved without turning: panned, zoomed or tilted, the
/// same bearing and size on screen. Only then is a kept mesh placed (see [`place`]): the walls'
/// light and the way shadows fall are fixed to the view's bearing, so they don't change with
/// these, but they would turn with the map.
#[cfg(not(target_arch = "wasm32"))]
fn moved_not_turned(from: &MeshOf, to: &MeshOf) -> bool {
    from.rect.size() == to.rect.size() && Camera { center: to.cam.center, res: to.cam.res, pitch: to.cam.pitch, ..from.cam } == to.cam
}

/// `last`'s mesh placed for `cam` in `rect` on the CPU, the view it was built for moved without
/// turning ([`moved_not_turned`]): each vertex's ground point, kept with the mesh, moved to
/// `cam`'s frame and seen again in perspective at its height (`tilt_place::Placement`, which the
/// GPU applies as a matrix). The order of features and walls, the walls facing away, the fog and
/// the cuts near the eye stay as they were built, until the mesh for this view lands; a triangle
/// with a point now behind the eye is left out (the GPU cuts it there instead). A mesh whose
/// ground points don't match its vertices (it shouldn't happen) places as nothing.
#[cfg(not(target_arch = "wasm32"))]
fn place(last: &Extruded, rect: Rect, cam: &Camera) -> Mesh {
    let n = last.mesh.vertices.len();
    if last.ground.len() != n || last.up.len() != n {
        return Mesh::default();
    }
    let at = crate::tilt_place::Placement::of(&last.of.cam, rect, cam);
    let mut ok = vec![true; n];
    let mut mesh = Mesh::default();
    mesh.vertices = last
        .mesh
        .vertices
        .iter()
        .zip(last.ground.iter())
        .zip(last.up.iter())
        .zip(ok.iter_mut())
        .map(|(((vx, g), &up), ok)| {
            let s = at.screen(*g, up);
            *ok = s.is_some();
            let (sx, sy) = s.unwrap_or((0.0, 0.0));
            Vertex { pos: pos2(rect.min.x + sx as f32, rect.min.y + sy as f32), uv: vx.uv, color: vx.color }
        })
        .collect();
    mesh.indices = if ok.iter().all(|k| *k) {
        last.mesh.indices.clone()
    } else {
        last.mesh
            .indices
            .as_chunks::<3>()
            .0
            .iter()
            .filter(|t| t.iter().all(|&i| ok.get(i as usize).copied().unwrap_or(false)))
            .flatten()
            .copied()
            .collect()
    };
    mesh
}

/// Draws the drape of `map` for `view`: its bands flat, at most `max_side` pixels a side, the
/// extruded features and point markers standing on it, and over terrain the ground's height
/// under each band's grid. What its bands approximated is handed over to `relay`, the one of the
/// project it was started for.
fn draw(map: &mut Map, view: &View, max_side: u32, key: DrapeKey, tiles: u64, time: f64, relay: &render::ApproximationRelay) -> Drawn {
    let cam = view.camera;
    let ppp = view.pixels_per_point as f32;
    let archives = render::archive_revisions([&*map]);
    let patches = render::render_tilt_drape(map, view, MARGIN, max_side);
    // What its bands approximated, for the map view to say (Never silent): drawn on a worker.
    relay.hand_over();
    // One stopped part-way (let go: nobody shows it) goes no further.
    if patches.is_empty() || render::cancel::requested() {
        return Drawn {
            key,
            ppp,
            camera: cam,
            tiles,
            built: time,
            patches,
            relief: None,
            shapes: Vec::new(),
            markers: Vec::new(),
            archives,
            extruded: None,
        };
    }
    // A turned flat map's band is a square over the circle round the view: what stands on it is
    // taken over all of it, as the view turns there.
    let (reach, margin) = match render::turned_band(view) {
        Some(b) => (View { width: b.width, height: b.height, camera: b.camera, ..*view }, 0.0),
        None => (*view, MARGIN),
    };
    // A masked layer's mask that couldn't be read: no drape, rather than one without that layer's
    // features, so the view's own frame draws it and says why.
    let Some(shapes) = render::extruded_shapes_on_drape(map, &reach, margin, max_side) else {
        return Drawn {
            key,
            ppp,
            camera: cam,
            tiles,
            built: time,
            patches: Vec::new(),
            relief: None,
            shapes: Vec::new(),
            markers: Vec::new(),
            archives,
            extruded: None,
        };
    };
    let markers = render::upright_markers(map, &reach, MARGIN);
    // The ground's height under each vertex, read once.
    let relief = render::terrain::Ground::of(map, &cam).map(|g| {
        let n = TERRAIN_CELLS;
        let heights = patches
            .iter()
            .map(|p| {
                let b = &p.band;
                (0..=n)
                    .flat_map(|j| (0..=n).map(move |i| (i, j)))
                    .map(|(i, j)| {
                        let m = b.camera.to_map(b.width * i as f64 / n as f64, b.height * j as f64 / n as f64, b.width, b.height);
                        g.height(m).map_or(0.0, |h| h / g.per_unit(m))
                    })
                    .collect()
            })
            .collect();
        (n, heights)
    });
    Drawn { key, ppp, camera: cam, tiles, built: time, patches, relief, shapes, markers, archives, extruded: None }
}

/// Adds a convex polygon (screen points, `None` where one couldn't be placed) to `mesh` as a fan
/// of triangles in one colour; nothing when a point is missing or there are fewer than three.
fn fan(mesh: &mut Mesh, pts: impl Iterator<Item = Option<egui::Pos2>>, color: Color32) {
    let pts: Option<Vec<egui::Pos2>> = pts.map(|p| p.filter(|p| p.x.is_finite() && p.y.is_finite())).collect();
    let Some(pts) = pts.filter(|p| p.len() >= 3) else { return };
    let k = mesh.vertices.len() as u32;
    for p in &pts {
        mesh.colored_vertex(*p, color);
    }
    for i in 1..pts.len() as u32 - 1 {
        mesh.add_triangle(k, k + i, k + i + 1);
    }
}

/// Adds a band `half` points either side of `outline` (a polygon seen whole from `centre`) to
/// `mesh` in one colour, its points moved along the line from the centre: a marker's outline.
fn ring(mesh: &mut Mesh, centre: (f32, f32), outline: &[(f32, f32)], half: f32, color: Color32) {
    let n = outline.len() as u32;
    if n < 3 {
        return;
    }
    let k = mesh.vertices.len() as u32;
    for &(px, py) in outline {
        let (dx, dy) = (px - centre.0, py - centre.1);
        let len = dx.hypot(dy).max(1e-6);
        let (ux, uy) = (dx / len, dy / len);
        mesh.colored_vertex(pos2(px - ux * half, py - uy * half), color);
        mesh.colored_vertex(pos2(px + ux * half, py + uy * half), color);
    }
    for i in 0..n {
        let j = (i + 1) % n;
        let (a, b, c, e) = (k + 2 * i, k + 2 * i + 1, k + 2 * j, k + 2 * j + 1);
        mesh.add_triangle(a, b, e);
        mesh.add_triangle(a, e, c);
    }
}

/// Whether the bands cover the ground a tilted `w × h` view of `cam` shows (sampled on a grid;
/// the sky needs no cover).
fn covers(cam: &Camera, w: f64, h: f64, bands: &[(Band, TextureHandle)]) -> bool {
    let extents: Vec<Extent> = bands.iter().map(|(b, _)| b.camera.extent(b.width, b.height)).collect();
    let n = 6;
    (0..=n).all(|j| {
        (0..=n).all(|i| {
            let (x, y) = (w * f64::from(i) / f64::from(n), h * f64::from(j) / f64::from(n));
            match cam.try_to_map(x, y, w, h) {
                Some(m) => extents.iter().any(|e| e.contains(Coord::new(m.x, m.y))),
                None => true,
            }
        })
    })
}

#[cfg(test)]
mod tests {
    use rustgis_engine::geom::lonlat_to_merc;

    use super::*;

    fn tilted(pitch: f64) -> Map {
        let mut m = Map::new("m");
        m.camera = Camera { center: lonlat_to_merc(Coord::new(10.0, 48.0)), res: 2_000.0, bearing: 20.0, pitch };
        m
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_worker_keeps_captured_detail_when_sharp_tiles_change() {
        if crate::isolate_account_test("tilt_drape::tests::a_worker_keeps_captured_detail_when_sharp_tiles_change") {
            return;
        }
        use render::rustgis_tiles::template;
        template::set_sharp(true);
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(2.0);
        let mut output = ctx.run_ui(input, |_| {});
        output.textures_delta.clear();
        assert_eq!(ctx.pixels_per_point(), 2.0);
        let map = tilted(45.0);
        let camera = map.camera;
        let mut d = TiltDrape::default();
        let (tx, rx) = std::sync::mpsc::channel();
        template::with_display_scale(2.0, || {
            let key = DrapeKey::new(0, 0);
            assert_eq!(template::detail(1.0), 2.0);
            template::set_sharp(false);
            assert!(d.start_with(&ctx, key, move |_| {
                tx.send(template::detail(1.0)).unwrap();
                (nothing(key, camera), map)
            }));
        });
        let (_, job, _stop) = d.job.take().unwrap();
        let _done = job.recv_timeout(std::time::Duration::from_secs(30)).unwrap();
        template::set_sharp(true);
        assert_eq!(rx.recv().unwrap(), 2.0, "the worker must retain its captured source detail");
    }

    #[test]
    fn changing_display_detail_rebuilds_the_drape() {
        #[cfg(not(target_arch = "wasm32"))]
        if crate::isolate_account_test("tilt_drape::tests::changing_display_detail_rebuilds_the_drape") {
            return;
        }
        render::rustgis_tiles::template::set_sharp(true);
        let ctx = egui::Context::default();
        let mut m = tilted(45.0);
        let mut d = TiltDrape::default();
        for (display, time) in [(1.0, 0.0), (2.0, 1.0), (1.0, 2.0)] {
            render::rustgis_tiles::template::with_display_scale(display, || {
                let key = DrapeKey::new(0, 0);
                assert!(d.prepare(&ctx, &mut m, key, 0, 200.0, 150.0, display, time));
                assert_eq!(d.drape.as_ref().map(|d| d.built), Some(time), "a new source detail redraws the drape");
            });
        }
    }

    fn fog() -> rustgis_engine::map::Rgba {
        rustgis_engine::map::Rgba::rgb(200, 210, 220)
    }

    #[test]
    fn extrusions_stand_up_on_the_drape() {
        use rustgis_engine::data::{Dataset, Geometry, GeometryType};
        let ctx = egui::Context::default();
        let key = DrapeKey::new(0, 0);
        let mut m = tilted(55.0);
        let mut ds = Dataset::new("blocks", GeometryType::Polygon, vec![]);
        let ring =
            vec![Coord::new(9.0, 47.0), Coord::new(11.0, 47.0), Coord::new(11.0, 49.0), Coord::new(9.0, 49.0), Coord::new(9.0, 47.0)];
        ds.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
        let id = m.add_dataset(ds);
        if let Some(l) = m.layer_mut(id) {
            l.extrusion = Some(rustgis_engine::map::effects::Extrusion {
                field: None,
                height: 100_000.0,
                factor: 1.0,
                face_culling: true,
                lighting: true,
                shadows: false,
                ..Default::default()
            });
        }
        let mut d = TiltDrape::default();
        assert!(d.prepare(&ctx, &mut m, key, 0, 800.0, 600.0, 1.0, 0.0));
        let rect = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let mesh = d.extrusions(&ctx, rect, &m.camera, fog()).expect("the block stands up");
        assert!(mesh.is_valid() && mesh.indices.len() > 6);
        // A long block whose first point is behind the eye still stands up where it reaches into
        // view (it was kept or dropped by that point alone, and vanished while moving).
        if let Some(l) = m.layer_mut(id) {
            let long = vec![
                Coord::new(10.0, 20.0),
                Coord::new(11.0, 20.0),
                Coord::new(11.0, 48.5),
                Coord::new(10.0, 48.5),
                Coord::new(10.0, 20.0),
            ];
            l.dataset.features.truncate_rows(0);
            l.dataset.push(Some(Geometry::Polygon(vec![vec![long]])), vec![]);
            l.touch_geometry();
        }
        let behind = rustgis_engine::geom::lonlat_to_merc(Coord::new(10.0, 20.0));
        assert!(m.camera.try_to_screen(behind, 800.0, 600.0).is_none(), "the first point is behind the eye");
        let mut d2 = TiltDrape::default();
        assert!(d2.prepare(&ctx, &mut m, DrapeKey::new(1, 0), 0, 800.0, 600.0, 1.0, 0.0));
        assert!(d2.extrusions(&ctx, rect, &m.camera, fog()).is_some_and(|mesh| mesh.is_valid() && !mesh.indices.is_empty()));
        // Its roof stands above its foot on screen.
        let foot = m.camera.to_screen(rustgis_engine::geom::lonlat_to_merc(Coord::new(10.0, 47.0)), 800.0, 600.0).1 as f32;
        let top = mesh.vertices.iter().map(|v| v.pos.y).fold(f32::MAX, f32::min);
        assert!(top < foot - 20.0, "{top} vs {foot}");
    }

    #[test]
    fn extrusions_stand_on_their_base_on_the_drape() {
        use rustgis_engine::data::{Dataset, Geometry, GeometryType};
        let ctx = egui::Context::default();
        let top_of = |base: f64| {
            let mut m = tilted(55.0);
            let mut ds = Dataset::new("blocks", GeometryType::Polygon, vec![]);
            let ring =
                vec![Coord::new(9.0, 47.0), Coord::new(11.0, 47.0), Coord::new(11.0, 49.0), Coord::new(9.0, 49.0), Coord::new(9.0, 47.0)];
            ds.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
            let id = m.add_dataset(ds);
            if let Some(l) = m.layer_mut(id) {
                l.extrusion = Some(rustgis_engine::map::effects::Extrusion { height: 100_000.0, base, ..Default::default() });
            }
            let mut d = TiltDrape::default();
            assert!(d.prepare(&ctx, &mut m, DrapeKey::new(0, 0), 0, 800.0, 600.0, 1.0, 0.0));
            let rect = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
            let mesh = d.extrusions(&ctx, rect, &m.camera, fog()).expect("the block stands up");
            assert!(mesh.is_valid());
            mesh.vertices.iter().map(|v| v.pos.y).fold(f32::MAX, f32::min)
        };
        let (grounded, raised) = (top_of(0.0), top_of(100_000.0));
        assert!(raised < grounded - 20.0, "roof at {raised} on a base, {grounded} without");
    }

    #[test]
    fn a_raised_block_with_a_hole_casts_its_holes_walls_too() {
        use rustgis_engine::data::{Dataset, Geometry, GeometryType};
        let ctx = egui::Context::default();
        let size = |base: f64, with_hole: bool| {
            let mut m = tilted(55.0);
            let mut ds = Dataset::new("blocks", GeometryType::Polygon, vec![]);
            let sq = |a: f64| {
                vec![
                    Coord::new(10.0 - a, 48.0 - a),
                    Coord::new(10.0 + a, 48.0 - a),
                    Coord::new(10.0 + a, 48.0 + a),
                    Coord::new(10.0 - a, 48.0 + a),
                ]
            };
            let (mut outer, mut hole) = (sq(1.0), sq(0.3));
            outer.push(outer[0]);
            hole.push(hole[0]);
            let rings = if with_hole { vec![outer, hole] } else { vec![outer] };
            ds.push(Some(Geometry::Polygon(vec![rings])), vec![]);
            let id = m.add_dataset(ds);
            if let Some(l) = m.layer_mut(id) {
                l.extrusion =
                    Some(rustgis_engine::map::effects::Extrusion { height: 100_000.0, base, shadows: true, ..Default::default() });
            }
            let mut d = TiltDrape::default();
            assert!(d.prepare(&ctx, &mut m, DrapeKey::new(0, 0), 0, 800.0, 600.0, 1.0, 0.0));
            let rect = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
            let mesh = d.extrusions(&ctx, rect, &m.camera, fog()).expect("the block stands up");
            mesh.vertices.len()
        };
        // Raised, the hole's 4 walls cast their sweep (a quad each, or more where cut near the eye);
        // a solid block casts as much raised as on the ground.
        assert!(size(100_000.0, true) >= size(0.0, true) + 16, "{} vs {}", size(100_000.0, true), size(0.0, true));
        assert_eq!(size(100_000.0, false), size(0.0, false));
    }

    #[test]
    fn point_markers_stand_upright_on_the_drape() {
        use rustgis_engine::data::{Dataset, Geometry, GeometryType};
        let ctx = egui::Context::default();
        let mut m = tilted(70.0);
        let mut ds = Dataset::new("pts", GeometryType::Point, vec![]);
        ds.push(Some(Geometry::Point(Coord::new(10.0, 48.0))), vec![]);
        let id = m.add_dataset(ds);
        if let Some(l) = m.layer_mut(id) {
            l.selection = vec![0];
        }
        let mut d = TiltDrape::default();
        assert!(d.prepare(&ctx, &mut m, DrapeKey::new(0, 0), 0, 800.0, 600.0, 1.0, 0.0));
        let rect = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let mesh = d.markers(rect, &m.camera, fog(), &Room::of(None)).0.expect("the marker stands up");
        assert!(mesh.is_valid());
        // At the centre, as tall as it is wide: facing the viewer, not lying on the ground.
        let (mut lo, mut hi) = (pos2(f32::MAX, f32::MAX), pos2(f32::MIN, f32::MIN));
        for v in &mesh.vertices {
            (lo.x, lo.y, hi.x, hi.y) = (lo.x.min(v.pos.x), lo.y.min(v.pos.y), hi.x.max(v.pos.x), hi.y.max(v.pos.y));
        }
        let (w, h) = (hi.x - lo.x, hi.y - lo.y);
        assert!(w > 6.0 && (w - h).abs() < 0.5, "{w} × {h}");
        assert!(((lo.x + hi.x) / 2.0 - 400.0).abs() < 1.0 && ((lo.y + hi.y) / 2.0 - 300.0).abs() < 1.0);
        // Behind the camera, it isn't drawn.
        m.camera.center = rustgis_engine::geom::lonlat_to_merc(Coord::new(10.0, 70.0));
        assert!(d.markers(rect, &m.camera, fog(), &Room::of(None)).0.is_none());
    }

    #[test]
    fn the_drape_stands_on_its_terrain() {
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let ctx = egui::Context::default();
        // A 4000 m hill around (10°, 48°), where the view looks.
        let n = 32usize;
        let heights: Vec<f32> = (0..n * n)
            .map(|i| {
                let (x, y) = ((i % n) as f32 / n as f32 - 0.5, (i / n) as f32 / n as f32 - 0.5);
                4000.0 * (-(x * x + y * y) * 20.0).exp()
            })
            .collect();
        let gt = GeoTransform { origin_x: 9.0, origin_y: 49.0, pixel_width: 2.0 / n as f64, pixel_height: -2.0 / n as f64 };
        let dem = Raster::new("dem", n as u32, n as u32, vec![heights], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let drape = |terrain: bool| {
            let mut m = tilted(60.0);
            m.camera.res = 300.0;
            let id = m.add_raster("dem", rustgis_engine::map::RasterLayer::from_path(dem.clone(), "dem.tif"));
            if let Some(l) = m.layer_mut(id) {
                l.visible = false;
            }
            if terrain {
                m.view.terrain = Some(rustgis_engine::map::view::Terrain {
                    source: rustgis_engine::map::view::TerrainSource::Layer("dem".into()),
                    exaggeration: 3.0,
                    block: None,
                    water: None,
                });
            }
            let mut d = TiltDrape::default();
            assert!(d.prepare(&ctx, &mut m, DrapeKey::new(0, 0), 0, 800.0, 600.0, 1.0, 0.0));
            let rect = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
            let meshes = d.meshes(rect, &m.camera, 800.0, 600.0);
            assert!(!meshes.is_empty() && meshes.iter().all(|mesh| mesh.is_valid()));
            d
        };
        // Flat, no relief; on the hill's terrain, the ground's heights under the grid, up to the
        // hill's: 12 km exaggerated, about 17,900 map units where a unit spans 0.67 m (48°).
        assert!(drape(false).drape.as_ref().is_some_and(|d| d.relief.is_none()));
        let d = drape(true);
        let (_, heights) = d.drape.as_ref().and_then(|d| d.relief.as_ref()).expect("relief");
        let most = heights.iter().flatten().copied().fold(0.0, f64::max);
        assert!(most > 12_000.0 && most < 18_000.0, "{most}");
    }

    #[test]
    fn the_drape_covers_the_view_and_is_kept_while_it_does() {
        let ctx = egui::Context::default();
        let key = DrapeKey::new(0, 0);
        let mut m = tilted(60.0);
        let mut d = TiltDrape::default();
        assert!(d.prepare(&ctx, &mut m, key, 0, 800.0, 600.0, 1.0, 0.0));
        let built = d.drape.as_ref().map(|d| d.built);
        assert!(d.drape.as_ref().is_some_and(|d| d.bands.len() >= 2), "near and far bands");
        // A small pan stays inside the margin: nothing is drawn.
        m.camera.pan_px(30.0, 20.0);
        assert!(d.prepare(&ctx, &mut m, key, 0, 800.0, 600.0, 1.0, 0.1));
        assert_eq!(d.drape.as_ref().map(|d| d.built), built);
        // No extruded layer, no extrusion mesh.
        assert!(d.extrusions(&ctx, Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(800.0, 600.0)), &m.camera, fog()).is_none());
        // Every band in front of the camera gives a valid mesh.
        let rect = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let meshes = d.meshes(rect, &m.camera, 800.0, 600.0);
        assert!(!meshes.is_empty() && meshes.iter().all(|mesh| !mesh.indices.is_empty() && mesh.is_valid()));
        // Zooming in past the drape's detail draws it again, off the UI thread: the last one
        // shows meanwhile.
        m.camera.res /= 3.0;
        assert!(d.prepare(&ctx, &mut m, key, 0, 800.0, 600.0, 1.0, 0.2));
        assert!(d.busy() && d.drape.as_ref().map(|d| d.built) == built, "the last drape stays while the next is drawn");
        wait(&mut d, &ctx, &mut m, key, 0.2);
        assert_ne!(d.drape.as_ref().map(|d| d.built), built);
        // So does panning far away.
        let built = d.drape.as_ref().map(|d| d.built);
        m.camera.pan_px(5_000.0, 0.0);
        assert!(d.prepare(&ctx, &mut m, key, 0, 800.0, 600.0, 1.0, 0.3));
        wait(&mut d, &ctx, &mut m, key, 0.3);
        assert_ne!(d.drape.as_ref().map(|d| d.built), built);
        assert!(covers(&m.camera, 800.0, 600.0, d.drape.as_ref().map(|d| &d.bands[..]).unwrap_or_default()));
        // A change to the map draws its drape at once.
        let built = d.drape.as_ref().map(|d| d.built);
        let changed = DrapeKey::new(1, 0);
        assert!(d.prepare(&ctx, &mut m, changed, 0, 800.0, 600.0, 1.0, 0.4));
        assert!(d.drape.as_ref().is_some_and(|d| d.key == changed && Some(d.built) != built));
    }

    /// A flat map turning is laid over by one north-up band round the view: turned all the way
    /// round, the view stays on it, and nothing is drawn again.
    #[test]
    fn a_turning_flat_map_keeps_its_drape() {
        let ctx = egui::Context::default();
        let key = DrapeKey::new(0, 0);
        let mut m = tilted(0.0);
        let mut d = TiltDrape::default();
        assert!(d.prepare(&ctx, &mut m, key, 0, 800.0, 600.0, 1.0, 0.0));
        let built = d.drape.as_ref().map(|d| d.built);
        let band = d.drape.as_ref().and_then(|d| d.bands.first()).map(|(b, _)| *b).unwrap();
        assert_eq!(d.drape.as_ref().map(|d| d.bands.len()), Some(1));
        assert_eq!(band.camera.bearing, 0.0, "drawn facing north");
        let rect = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        for step in 0..72 {
            m.camera.bearing = f64::from(step) * 5.0 + 0.5;
            assert!(d.prepare(&ctx, &mut m, key, 0, 800.0, 600.0, 1.0, 0.01 * f64::from(step)));
            assert_eq!(d.drape.as_ref().map(|d| d.built), built, "{}°", m.camera.bearing);
            assert!(covers(&m.camera, 800.0, 600.0, d.drape.as_ref().map(|d| &d.bands[..]).unwrap_or_default()));
            let meshes = d.meshes(rect, &m.camera, 800.0, 600.0);
            assert!(meshes.len() == 1 && meshes.iter().all(|mesh| !mesh.indices.is_empty() && mesh.is_valid()));
            // The band's middle is under the view's.
            let mid = meshes[0].vertices[meshes[0].vertices.len() / 2].pos;
            assert!((mid.x - 400.0).abs() < 1.0 && (mid.y - 300.0).abs() < 1.0, "{mid:?}");
        }
    }

    /// A marker beyond a wide view's top, which turning it a quarter brings in, stands on the
    /// turning map's drape.
    #[test]
    fn a_turning_flat_map_keeps_the_markers_it_turns_to() {
        use rustgis_engine::data::{Dataset, Geometry, GeometryType};
        let ctx = egui::Context::default();
        let key = DrapeKey::new(0, 0);
        let (w, h) = (1600.0, 400.0);
        let mut m = tilted(0.0);
        m.camera.bearing = 0.5;
        let north = rustgis_engine::geom::merc_to_lonlat(Coord::new(m.camera.center.x, m.camera.center.y + 700.0 * m.camera.res));
        let mut ds = Dataset::new("pts", GeometryType::Point, vec![]);
        ds.push(Some(Geometry::Point(north)), vec![]);
        let id = m.add_dataset(ds);
        if let Some(l) = m.layer_mut(id) {
            l.selection = vec![0];
        }
        let mut d = TiltDrape::default();
        assert!(d.prepare(&ctx, &mut m, key, 0, w, h, 1.0, 0.0));
        let built = d.drape.as_ref().map(|d| d.built);
        let rect = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(w as f32, h as f32));
        m.camera.bearing = 90.0;
        assert!(d.prepare(&ctx, &mut m, key, 0, w, h, 1.0, 0.1));
        assert_eq!(d.drape.as_ref().map(|d| d.built), built, "turned on the same drape");
        let mesh = d.markers(rect, &m.camera, fog(), &Room::of(None)).0.expect("the marker turned into the view stands on it");
        assert!(mesh.is_valid() && !mesh.indices.is_empty());
    }

    #[test]
    fn a_drape_that_cant_be_drawn_off_the_ui_thread_is_drawn_on_it() {
        let ctx = egui::Context::default();
        let key = DrapeKey::new(0, 0);
        let mut m = tilted(60.0);
        let mut d = TiltDrape::default();
        assert!(d.prepare(&ctx, &mut m, key, 0, 800.0, 600.0, 1.0, 0.0));
        assert!(d.start_with(&ctx, key, |_| panic!("the renderer failed")));
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while d.busy() {
            assert!(d.prepare(&ctx, &mut m, key, 0, 800.0, 600.0, 1.0, 0.1));
            assert!(std::time::Instant::now() < end, "the worker never ended");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: legacy polling for drape worker completion
        }
        assert!(d.failed == Some(key));
        // A job for an earlier map change isn't waited for: the next prepare lets it go.
        let other = DrapeKey::new(7, 0);
        let (release, held) = std::sync::mpsc::channel::<()>();
        assert!(d.start_with(&ctx, other, move |_| {
            let _ = held.recv();
            panic!("stale")
        }));
        assert!(d.prepare(&ctx, &mut m, key, 0, 800.0, 600.0, 1.0, 0.15));
        assert!(!d.job.as_ref().is_some_and(|(k, _, _)| *k == other), "the stale job is let go");
        // Its worker still draws: none other starts beside it, the last drape stays meanwhile.
        d.failed = None;
        m.camera.pan_px(5_000.0, 0.0);
        assert!(d.prepare(&ctx, &mut m, key, 0, 800.0, 600.0, 1.0, 0.16));
        assert!(d.job.is_none() && d.let_go.is_some(), "one worker at a time");
        drop(release);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while d.let_go_running() {
            assert!(std::time::Instant::now() < end, "the let-go worker never ended");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: legacy polling for the let-go worker
        }
        d.failed = Some(key);
        // Panning far away draws the next drape at once, covering the view.
        m.camera.pan_px(5_000.0, 0.0);
        assert!(d.prepare(&ctx, &mut m, key, 0, 800.0, 600.0, 1.0, 0.2));
        assert!(!d.busy());
        assert!(covers(&m.camera, 800.0, 600.0, d.drape.as_ref().map(|d| &d.bands[..]).unwrap_or_default()));
    }

    /// A drape drawn here, on a copy, after its worker failed leaves a streamed read that landed to
    /// the map.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_drape_drawn_after_its_worker_failed_leaves_the_reads_to_the_map() {
        let key = DrapeKey::new(0, 0);
        let mut m = crate::tilt_settle::tests::with_a_landed_read(tilted(60.0));
        let mut d = TiltDrape { failed: Some(key), ..Default::default() };
        assert!(d.prepare(&egui::Context::default(), &mut m, key, 0, 800.0, 600.0, 1.0, 0.0));
        assert!(!m.layers[0].source.as_ref().unwrap().is_pending(), "lost to the copy");
        assert_eq!(m.layers[0].dataset.features.len(), 1);
    }

    /// The frame a worker's panic wakes finds the job over (its map change marked failed): the
    /// worker closes the channel before it wakes the frame, so no wake-up is lost. (The callback
    /// holds the worker until the test has looked.)
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_frame_a_panic_wakes_finds_the_job_over() {
        let ctx = egui::Context::default();
        let (woken, wake) = std::sync::mpsc::channel::<()>();
        let (open, gate) = std::sync::mpsc::channel::<()>();
        let (woken, gate) = (std::sync::Mutex::new(woken), std::sync::Mutex::new(gate));
        ctx.set_request_repaint_callback(move |_| {
            if let Ok(w) = woken.lock() {
                let _ = w.send(());
            }
            if let Ok(g) = gate.lock() {
                let _ = g.recv_timeout(std::time::Duration::from_secs(30));
            }
        });
        let key = DrapeKey::new(0, 0);
        let mut m = tilted(60.0);
        let mut d = TiltDrape::default();
        assert!(d.start_with(&ctx, key, |_| panic!("the renderer failed")));
        assert!(wake.recv_timeout(std::time::Duration::from_secs(30)).is_ok(), "never woken");
        assert!(d.take(&mut m).is_none());
        assert!(!d.busy() && d.failed == Some(key), "the woken frame found the job still running");
        drop(open);
    }

    /// A drape that can't be drawn on the UI thread either keeps the last one: the panic doesn't
    /// take the app down, and it isn't tried again until the map changes.
    #[test]
    fn a_drape_that_cant_be_drawn_at_all_keeps_the_last() {
        let ctx = egui::Context::default();
        let key = DrapeKey::new(0, 0);
        let mut m = tilted(60.0);
        let mut d = TiltDrape::default();
        assert!(d.prepare(&ctx, &mut m, key, 0, 800.0, 600.0, 1.0, 0.0));
        d.failed = Some(key);
        d.broken = Some(key);
        m.camera.pan_px(5_000.0, 0.0);
        assert!(d.prepare(&ctx, &mut m, key, 0, 800.0, 600.0, 1.0, 0.1), "the last drape stays");
        assert!(!d.busy());
        let next = DrapeKey::new(1, 0);
        assert!(d.prepare(&ctx, &mut m, next, 0, 800.0, 600.0, 1.0, 0.2));
        assert!(covers(&m.camera, 800.0, 600.0, d.drape.as_ref().map(|d| &d.bands[..]).unwrap_or_default()), "a change draws again");
    }

    /// An empty drape drawn off the UI thread is for where the view was: the one for where it is
    /// is drawn at once.
    #[test]
    fn an_empty_drape_from_the_worker_is_drawn_again_for_the_view() {
        let ctx = egui::Context::default();
        let key = DrapeKey::new(0, 0);
        let mut m = tilted(60.0);
        let mut d = TiltDrape::default();
        assert!(d.prepare(&ctx, &mut m, key, 0, 800.0, 600.0, 1.0, 0.0));
        let (copy, cam) = (m.clone(), m.camera);
        assert!(d.start_with(&ctx, key, move |_| (nothing(key, cam), copy)));
        wait(&mut d, &ctx, &mut m, key, 0.1);
        assert!(d.failed.is_none());
        assert!(covers(&m.camera, 800.0, 600.0, d.drape.as_ref().map(|d| &d.bands[..]).unwrap_or_default()));
    }

    /// A resting map whose worker found nothing to drape isn't drawn again, frame after frame,
    /// until the view moves.
    #[test]
    fn a_resting_map_with_nothing_to_drape_isnt_drawn_again() {
        let ctx = egui::Context::default();
        let key = DrapeKey::new(0, 0);
        let mut m = tilted(60.0);
        let mut d = TiltDrape::default();
        let (copy, cam) = (m.clone(), m.camera);
        assert!(d.start_with(&ctx, key, move |_| (nothing(key, cam), copy)));
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while d.busy() {
            assert!(std::time::Instant::now() < end, "the worker never ended");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: legacy polling for the resting drape
            d.warm(&ctx, &mut m, key, 0, 800.0, 600.0, 1.0, 0.1);
        }
        assert!(d.drape.is_none());
        d.warm(&ctx, &mut m, key, 0, 800.0, 600.0, 1.0, 0.2);
        assert!(!d.busy(), "the same view isn't drawn again");
        m.camera.pan_px(5_000.0, 0.0);
        d.warm(&ctx, &mut m, key, 0, 800.0, 600.0, 1.0, 0.3);
        assert!(d.busy(), "a view moved on is");
        wait(&mut d, &ctx, &mut m, key, 0.4);
    }

    /// A window larger than a texture: the band, drawn coarser to fit, still covers the view at
    /// every bearing (its pixels rounded down, it isn't let fall short). At 0.75 pixels a point
    /// its 2048 pixels are 2730.7 points' worth, rounded down to 2730: at 3.5 times coarser, over
    /// two points of ground, past the band's spare.
    #[test]
    fn a_large_turning_view_stays_on_its_coarser_drape() {
        let ctx = egui::Context::default();
        let key = DrapeKey::new(0, 0);
        let (w, h, ppp) = (8000.0, 5000.0, 0.75);
        let mut m = tilted(0.0);
        m.camera.bearing = 0.5;
        let mut d = TiltDrape::default();
        assert!(d.prepare(&ctx, &mut m, key, 0, w, h, ppp, 0.0));
        let built = d.drape.as_ref().map(|d| d.built);
        for step in 0..=360 {
            m.camera.bearing = f64::from(step) * 0.25 + 0.5;
            assert!(d.prepare(&ctx, &mut m, key, 0, w, h, ppp, 0.01));
            assert_eq!(d.drape.as_ref().map(|d| d.built), built, "{}°", m.camera.bearing);
            assert!(covers(&m.camera, w, h, d.drape.as_ref().map(|d| &d.bands[..]).unwrap_or_default()), "{}°", m.camera.bearing);
        }
    }

    /// A worker's drape begun before the drape shown was drawn (on the UI thread) isn't shown over
    /// it.
    #[test]
    fn an_older_drape_from_the_worker_doesnt_replace_a_newer_one() {
        let ctx = egui::Context::default();
        let key = DrapeKey::new(0, 0);
        let mut m = tilted(60.0);
        let mut d = TiltDrape::default();
        assert!(d.prepare(&ctx, &mut m, key, 0, 800.0, 600.0, 1.0, 1.0));
        assert_eq!(d.drape.as_ref().map(|d| d.built), Some(1.0));
        let mut copy = m.clone();
        let view = View { width: 800.0, height: 600.0, pixels_per_point: 1.0, camera: m.camera, sky: true };
        assert!(d.start_with(&ctx, key, move |_| (draw(&mut copy, &view, 1024, key, 0, 0.0, &Default::default()), copy)));
        wait(&mut d, &ctx, &mut m, key, 1.1);
        assert_eq!(d.drape.as_ref().map(|d| d.built), Some(1.0), "the newer drape stays");
    }

    /// An empty drape for a view the map has since left doesn't hold up the view it is at: the
    /// resting map is draped there.
    #[test]
    fn an_empty_drape_for_a_view_left_since_doesnt_hold_up_the_next() {
        let ctx = egui::Context::default();
        let key = DrapeKey::new(0, 0);
        let mut m = tilted(60.0);
        let mut d = TiltDrape::default();
        let (copy, cam) = (m.clone(), m.camera);
        assert!(d.start_with(&ctx, key, move |_| (nothing(key, cam), copy)));
        m.camera.pan_px(5_000.0, 0.0);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while d.drape.is_none() {
            assert!(std::time::Instant::now() < end, "the view moved to was never draped");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: legacy polling for the new-view drape
            d.warm(&ctx, &mut m, key, 0, 800.0, 600.0, 1.0, 0.1);
        }
    }

    /// A drape with nothing in it, as a worker hands back for a view over no ground.
    fn nothing(key: DrapeKey, camera: Camera) -> Drawn {
        Drawn {
            key,
            ppp: 1.0,
            camera,
            tiles: 0,
            built: 0.0,
            patches: Vec::new(),
            relief: None,
            shapes: Vec::new(),
            markers: Vec::new(),
            archives: Default::default(),
            extruded: None,
        }
    }

    /// A tilted map of a few raised blocks casting shadows, and its drape.
    fn blocks(ctx: &egui::Context) -> (Map, TiltDrape) {
        blocks_in(ctx, TiltDrape::default())
    }

    /// A device whose buffers take 256 KiB, far less than egui needs for the extruded grid or
    /// the markers below, as a phone's or a large city's frame can need more than the card's.
    #[cfg(not(target_arch = "wasm32"))]
    fn small_render_state() -> Option<egui_wgpu::RenderState> {
        let mut setup = egui_wgpu::WgpuSetupCreateNew::without_display_handle();
        let defaults = Arc::clone(&setup.device_descriptor);
        setup.device_descriptor = Arc::new(move |adapter| {
            let mut d = defaults(adapter);
            d.required_limits.max_buffer_size = 1 << 18;
            d.required_limits.max_storage_buffer_binding_size = d.required_limits.max_storage_buffer_binding_size.min(1 << 18);
            d
        });
        let setup = egui_wgpu::WgpuSetup::CreateNew(setup);
        let instance = pollster::block_on(setup.new_instance());
        pollster::block_on(egui_wgpu::RenderState::create(
            &egui_wgpu::WgpuConfiguration { wgpu_setup: setup, ..Default::default() },
            &instance,
            None,
            egui_wgpu::RendererOptions::PREDICTABLE,
        ))
        .inspect_err(|e| eprintln!("skipped: no GPU adapter ({e:?})"))
        .ok()
    }

    /// A 40 × 40 grid of extruded blocks, or points, around the centre of [`tilted`]'s view.
    fn grid(ctx: &egui::Context, d: &mut TiltDrape, points: bool) -> Map {
        use rustgis_engine::data::{Dataset, Geometry, GeometryType};
        let mut m = tilted(55.0);
        let mut ds = Dataset::new("grid", if points { GeometryType::Point } else { GeometryType::Polygon }, vec![]);
        for i in 0..40 {
            for j in 0..40 {
                let (x, y) = (9.0 + f64::from(i) * 0.05, 47.5 + f64::from(j) * 0.025);
                let g = if points {
                    Geometry::Point(Coord::new(x, y))
                } else {
                    let (a, b) = (x + 0.02, y + 0.01);
                    let ring = vec![Coord::new(x, y), Coord::new(a, y), Coord::new(a, b), Coord::new(x, b), Coord::new(x, y)];
                    Geometry::Polygon(vec![vec![ring]])
                };
                ds.push(Some(g), vec![]);
            }
        }
        let id = m.add_dataset(ds);
        if let Some(l) = m.layer_mut(id)
            && !points
        {
            l.extrusion = Some(rustgis_engine::map::effects::Extrusion { height: 20_000.0, ..Default::default() });
        }
        assert!(d.prepare(ctx, &mut m, DrapeKey::new(0, 0), 0, 800.0, 600.0, 1.0, 0.0));
        m
    }

    /// One frame of the moving tilted map, painted and handed to egui's renderer on `rs`'s device
    /// as the app hands it: the bytes of vertices and indices egui puts in its buffers.
    #[cfg(not(target_arch = "wasm32"))]
    fn handed_to_egui(rs: &egui_wgpu::RenderState, ctx: &egui::Context, d: &mut TiltDrape, m: &Map) -> (u64, u64) {
        let rect = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        d.set_egui_limit(Some(rs.device.limits().max_buffer_size));
        let input = egui::RawInput { screen_rect: Some(rect), ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| d.paint(ui.ctx(), ui.painter(), rect, m));
        out.textures_delta.clear(); // only the buffers are looked at
        let jobs = ctx.tessellate(std::mem::take(&mut out.shapes), out.pixels_per_point);
        let (mut vertices, mut indices) = (0, 0);
        for job in &jobs {
            if let egui::epaint::Primitive::Mesh(mesh) = &job.primitive {
                let (v, i) = Room::bytes(mesh);
                (vertices, indices) = (vertices + v, indices + i);
            }
        }
        let mut encoder = rs.device.create_command_encoder(&Default::default());
        let screen = egui_wgpu::ScreenDescriptor { size_in_pixels: [800, 600], pixels_per_point: 1.0 };
        rs.renderer.write().update_buffers(&rs.device, &rs.queue, &mut encoder, &jobs, &screen);
        (vertices, indices)
    }

    /// The moving tilted map hands egui no more than its buffers on the graphics card take, on
    /// each path where egui paints the 3D layers' mesh: no placer (the GPU turned off, or out of
    /// memory, which lets the placer go), a placer that declines the mesh (past its device's
    /// buffers), and while the first upload is on its way. What is left out is said, and the
    /// frame still draws (egui panicked here before).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_moving_tilted_frame_hands_egui_no_more_than_its_buffers_take() {
        let Some(small) = small_render_state() else { return };
        let Some(big) = headless_render_state() else { return };
        let half = small.device.limits().max_buffer_size / 2;
        let ran_out = Arc::default();
        for path in ["no placer", "declined", "upload pending"] {
            let ctx = egui::Context::default();
            let mut d = TiltDrape::default();
            let m = grid(&ctx, &mut d, false);
            match path {
                "no placer" => d.set_gpu(None),
                "declined" => d.set_gpu(Some((&small, &ran_out))),
                _ => {
                    d.set_gpu(Some((&big, &ran_out)));
                    d.placer.as_ref().expect("made").hold_uploads(true);
                }
            }
            let rect = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
            let mesh = d.extrusions(&ctx, rect, &m.camera, render::tilt_sky(&m).1).expect("the blocks stand up");
            assert!(Room::bytes(&mesh).0 > 2 * half, "{path}: more than the device's buffers take");
            drop(mesh);
            // Twice: the first frame builds the mesh, the next paints it kept (and on its way).
            for _ in 0..2 {
                let (vertices, indices) = handed_to_egui(&small, &ctx, &mut d, &m);
                assert!(vertices <= half && indices <= half, "{path}: {vertices} and {indices} bytes past {half}");
            }
            let left = d.take_left_out();
            assert!(left.shapes > 0 && left.shapes <= 1600 && left.markers == (0, 0), "{path}: said {left:?}");
            if let Some(p) = &d.placer {
                p.hold_uploads(false);
            }
        }
        // Point markers past what fits: the first ones drawn, the rest said.
        let ctx = egui::Context::default();
        let mut d = TiltDrape::default();
        let m = grid(&ctx, &mut d, true);
        let (vertices, indices) = handed_to_egui(&small, &ctx, &mut d, &m);
        assert!(vertices > 0 && vertices <= half && indices <= half, "markers: {vertices} and {indices} bytes past {half}");
        let LeftOut { shapes, markers: (left, of) } = d.take_left_out();
        assert!(shapes == 0 && 0 < left && left < of && of <= 1600, "markers: {left} of {of} left out");
        // A device with room for all of it: nothing left out.
        handed_to_egui(&big, &ctx, &mut d, &m);
        assert_eq!(d.take_left_out(), LeftOut::default());
    }

    /// [`blocks`], draped by `d`.
    fn blocks_in(ctx: &egui::Context, mut d: TiltDrape) -> (Map, TiltDrape) {
        use rustgis_engine::data::{Dataset, Geometry, GeometryType};
        let mut m = tilted(55.0);
        let mut ds = Dataset::new("blocks", GeometryType::Polygon, vec![]);
        for (x, y) in [(9.0, 47.5), (10.0, 48.0), (10.8, 48.6), (9.5, 49.0)] {
            let ring = vec![
                Coord::new(x - 0.2, y - 0.2),
                Coord::new(x + 0.2, y - 0.2),
                Coord::new(x + 0.2, y + 0.2),
                Coord::new(x - 0.2, y + 0.2),
                Coord::new(x - 0.2, y - 0.2),
            ];
            ds.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
        }
        let id = m.add_dataset(ds);
        if let Some(l) = m.layer_mut(id) {
            l.extrusion = Some(rustgis_engine::map::effects::Extrusion { height: 60_000.0, shadows: true, ..Default::default() });
        }
        assert!(d.prepare(ctx, &mut m, DrapeKey::new(0, 0), 0, 800.0, 600.0, 1.0, 0.0));
        (m, d)
    }

    /// Waits for the extrusion mesh being built to come back (the worker's own answer), leaving
    /// it for the next frame to take; what it sent, to see whether it is kept.
    #[cfg(not(target_arch = "wasm32"))]
    fn landed(d: &mut TiltDrape) -> Option<std::sync::Weak<Mesh>> {
        let job = d.mesh_job.take().expect("a mesh is being built");
        let built = job.rx.recv_timeout(std::time::Duration::from_secs(30)).expect("the mesh came back");
        let sent = built.as_ref().map(|e| Arc::downgrade(&e.mesh));
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(built).expect("kept");
        d.mesh_job = Some(MeshJob { rx, ..job });
        sent
    }

    /// The mesh of the drape's shapes built at once for `cam` in `rect`.
    fn at_once(d: &TiltDrape, rect: Rect, cam: &Camera, fog: rustgis_engine::map::Rgba) -> Mesh {
        let shapes = d.drape.as_ref().map(|d| Arc::clone(&d.shapes)).expect("a drape");
        extrusion_mesh(&shapes, rect, cam, fog, &AtomicBool::new(false), true).expect("not stopped").mesh
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_extrusion_mesh_is_kept_while_the_view_holds_and_built_off_the_frame_when_it_moves() {
        let ctx = egui::Context::default();
        let (mut m, mut d) = blocks(&ctx);
        let rect = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let first = d.extrusions(&ctx, rect, &m.camera, fog()).expect("the blocks stand up");
        assert_eq!(*first, at_once(&d, rect, &m.camera, fog()));
        // A frame that only paints again builds nothing.
        let again = d.extrusions(&ctx, rect, &m.camera, fog()).expect("kept");
        assert!(Arc::ptr_eq(&first, &again) && d.mesh_job.is_none());
        // Panned, zoomed or tilted a little: the last mesh, placed for the new view, stands where
        // the new one will.
        let base = m.camera;
        let nudges: [(&str, fn(&mut Camera)); 3] =
            [("pan", |c| c.pan_px(12.0, -7.0)), ("zoom", |c| c.res /= 1.05), ("tilt", |c| c.pitch -= 0.5)];
        for (what, nudge) in nudges {
            let mut cam = base;
            nudge(&mut cam);
            let placed = d.extrusions(&ctx, rect, &cam, fog()).expect("placed");
            // Placed from the first view's mesh: the build it starts isn't taken.
            assert!(d.extruded.as_ref().is_some_and(|e| e.of.cam == base && e.of.rect == rect), "{what}");
            d.stop_mesh_job();
            let exact = at_once(&d, rect, &cam, fog());
            assert_eq!((placed.vertices.len(), placed.indices.len()), (exact.vertices.len(), exact.indices.len()), "{what}");
            let off = placed.vertices.iter().zip(&exact.vertices).map(|(a, b)| (a.pos - b.pos).length()).fold(0.0_f32, f32::max);
            assert!(off < 0.05, "{what}: placed {off} px from where it is built");
            slot_free(&d);
        }
        // Each change of view. Panned, zoomed or tilted: placed at once, built off the UI thread,
        // and once that lands, the same mesh as one built at once. Turned or resized: built in the
        // frame (placed, the walls' light and the shadows would turn with the map).
        let changes: [(&str, fn(&mut Camera), Rect, bool); 5] = [
            ("pan", |c| c.pan_px(200.0, 90.0), rect, true),
            ("zoom", |c| c.res /= 1.6, rect, true),
            ("pitch", |c| c.pitch = 40.0, rect, true),
            ("bearing", |c| c.bearing = 75.0, rect, false),
            ("size", |_| {}, Rect::from_min_size(pos2(10.0, 20.0), egui::vec2(640.0, 700.0)), false),
        ];
        let mut at = rect;
        for (what, change, next, placed) in changes {
            let _ = d.extrusions(&ctx, at, &m.camera, fog());
            assert!(d.mesh_job.is_none() && d.extruded.as_ref().is_some_and(|e| e.of.cam == m.camera && e.of.rect == at), "{what}");
            change(&mut m.camera);
            at = next;
            let before = d.extruded.as_ref().map(|e| Arc::clone(&e.mesh));
            let shown = d.extrusions(&ctx, at, &m.camera, fog()).expect("shown");
            if placed {
                assert!(d.mesh_job.is_some(), "{what}: built off the UI thread");
                assert!(before.is_some_and(|b| d.extruded.as_ref().is_some_and(|e| Arc::ptr_eq(&b, &e.mesh))), "{what}: kept meanwhile");
                let _ = landed(&mut d);
                let built = d.extrusions(&ctx, at, &m.camera, fog()).expect("built");
                assert!(d.mesh_job.is_none(), "{what}: nothing more to build");
                assert_eq!(*built, at_once(&d, at, &m.camera, fog()), "{what}: the same mesh as one built at once");
            } else {
                assert!(d.mesh_job.is_none(), "{what}: built in the frame");
                assert_eq!(*shown, at_once(&d, at, &m.camera, fog()), "{what}: the mesh for this view");
                assert!(d.extruded.as_ref().is_some_and(|e| e.of.cam == m.camera && e.of.rect == at), "{what}: kept");
            }
        }
        // Letting go of the drape lets go of the mesh and stops the one being built.
        m.camera.pan_px(40.0, 0.0);
        let _ = d.extrusions(&ctx, at, &m.camera, fog());
        let stop = d.mesh_job.as_ref().map(|j| Arc::clone(&j.stop.0)).expect("being built");
        d.clear();
        assert!(stop.load(Ordering::Relaxed) && d.extruded.is_none() && d.mesh_job.is_none());
    }

    /// Where the GPU puts each vertex of `last` placed for `cam` in `rect` (logical px), drawn at
    /// `ppp` into the viewport egui sets for `rect`: the shader's matrix applied in f32, as the
    /// shader does; `None` where the GPU's near plane cuts it.
    #[cfg(not(target_arch = "wasm32"))]
    fn on_the_gpu(last: &Extruded, rect: Rect, cam: &Camera, ppp: f32, screen: [u32; 2]) -> Vec<Option<egui::Pos2>> {
        let info = egui::PaintCallbackInfo { viewport: rect, clip_rect: rect, pixels_per_point: ppp, screen_size_px: screen };
        let vp = info.viewport_in_pixels();
        let viewport = [f64::from(vp.left_px), f64::from(vp.top_px), f64::from(vp.width_px), f64::from(vp.height_px)];
        let m = crate::tilt_place::Placement::of(&last.of.cam, rect, cam).clip(rect, viewport, f64::from(ppp));
        last.ground
            .iter()
            .zip(last.up.iter())
            .map(|(g, up)| {
                let p = [g[0], g[1], *up, 1.0];
                let c: [f32; 4] = std::array::from_fn(|r| (0..4).map(|k| m[k][r] * p[k]).sum());
                (c[2] >= 0.0 && c[2] <= c[3]).then(|| {
                    let (x, y) = (c[0] / c[3], c[1] / c[3]);
                    let px = (vp.left_px as f32 + (x + 1.0) / 2.0 * vp.width_px as f32) / ppp;
                    let py = (vp.top_px as f32 + (1.0 - y) / 2.0 * vp.height_px as f32) / ppp;
                    pos2(px, py)
                })
            })
            .collect()
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_kept_mesh_placed_on_the_gpu_stands_where_the_cpu_places_it() {
        let ctx = egui::Context::default();
        let (m, mut d) = blocks(&ctx);
        let rect = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let _ = d.extrusions(&ctx, rect, &m.camera, fog()).expect("the blocks stand up");
        let last = d.extruded.take().expect("kept");
        let moves: [(&str, fn(&mut Camera)); 4] = [
            ("pan", |c| c.pan_px(150.0, -60.0)),
            ("zoom", |c| c.res /= 1.7),
            ("tilt", |c| c.pitch = 40.0),
            ("all", |c| {
                c.pan_px(-80.0, 40.0);
                c.res *= 1.3;
                c.pitch = 62.0;
            }),
        ];
        // At the screen's origin, and off it at a fractional place on a high-density screen
        // (egui rounds the callback's viewport to whole pixels).
        let views = [(rect, 1.0, [800, 600]), (Rect::from_min_size(pos2(10.3, 20.6), egui::vec2(700.4, 500.2)), 1.5, [1280, 960])];
        for (what, change) in moves {
            let mut cam = m.camera;
            change(&mut cam);
            for (at, ppp, screen) in views {
                let cpu = place(&last, at, &cam);
                let gpu = on_the_gpu(&last, at, &cam, ppp, screen);
                let mut compared = 0;
                for t in cpu.indices.as_chunks::<3>().0 {
                    for &i in t {
                        let (Some(c), Some(Some(g))) = (cpu.vertices.get(i as usize), gpu.get(i as usize)) else {
                            panic!("{what}: a vertex the CPU places is cut")
                        };
                        let off = (c.pos - *g).length();
                        assert!(off < 0.01, "{what} at {at:?}: {off} px apart");
                        compared += 1;
                    }
                }
                assert!(compared > 100, "{what}: placed");
            }
        }
    }

    /// egui's wgpu render state on a headless device; `None`, saying the test is skipped, where
    /// there is no adapter (as on CI's Linux runners).
    #[cfg(not(target_arch = "wasm32"))]
    fn headless_render_state() -> Option<egui_wgpu::RenderState> {
        let setup = egui_wgpu::WgpuSetup::CreateNew(egui_wgpu::WgpuSetupCreateNew::without_display_handle());
        let instance = pollster::block_on(setup.new_instance());
        pollster::block_on(egui_wgpu::RenderState::create(
            &egui_wgpu::WgpuConfiguration { wgpu_setup: setup, ..Default::default() },
            &instance,
            None,
            egui_wgpu::RendererOptions::PREDICTABLE,
        ))
        .inspect_err(|e| eprintln!("skipped: no GPU adapter ({e:?})"))
        .ok()
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_kept_mesh_placed_on_the_gpu_paints_as_the_cpu_places_it() {
        let Some(rs) = headless_render_state() else { return };
        let ctx = egui::Context::default();
        let (m, mut d) = blocks(&ctx);
        let rect = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let _ = d.extrusions(&ctx, rect, &m.camera, fog()).expect("the blocks stand up");
        let mut cam = m.camera;
        cam.pan_px(90.0, 30.0);
        cam.res /= 1.2;
        cam.pitch = 48.0;
        // Placed on the CPU, then by the GPU from the same kept mesh, each painted alone in an
        // 800 × 600 window through egui's wgpu renderer.
        let placer = Arc::new(crate::tilt_place::Placer::new(&rs));
        let last = d.extruded.as_ref().expect("kept");
        let kept = || crate::tilt_place::ToPlace { id: last.id, mesh: &last.mesh, ground: &last.ground, up: &last.up, cam: last.of.cam };
        let gpu = placer.shape_once_sent(&ctx, kept, rect, &cam).expect("fits the device");
        let cpu = Shape::mesh(place(last, rect, &cam));
        let shown = Arc::new(std::sync::Mutex::new(Shape::Noop));
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::vec2(800.0, 600.0))
            .with_pixels_per_point(1.0)
            .renderer(egui_kittest::wgpu::WgpuTestRenderer::from_render_state(rs))
            .build_ui({
                let shown = Arc::clone(&shown);
                move |ui| {
                    let painter = ui.ctx().layer_painter(egui::LayerId::background());
                    painter.rect_filled(rect, 0.0, Color32::WHITE);
                    painter.add(shown.lock().unwrap().clone());
                }
            });
        let mut painted = |shape: Shape| {
            *shown.lock().unwrap() = shape;
            h.run();
            h.render().expect("rendered")
        };
        let (blank, a, b) = (painted(Shape::Noop), painted(cpu), painted(gpu));
        let covered = a.pixels().zip(blank.pixels()).filter(|(p, q)| p != q).count();
        let apart = a.pixels().zip(b.pixels()).filter(|(p, q)| p.0.iter().zip(q.0.iter()).any(|(x, y)| x.abs_diff(*y) > 16)).count();
        assert!(covered > 10_000, "the blocks are painted ({covered} px)");
        // Only along edges, where the GPU's rounding of a vertex may tip a pixel either way.
        assert!(apart * 100 < covered, "{apart} of {covered} px differ");
        placer.release();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_tilt_places_the_last_mesh_and_builds_the_next_off_the_frame() {
        let ctx = egui::Context::default();
        let (mut m, mut d) = blocks(&ctx);
        let rect = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let first = d.extrusions(&ctx, rect, &m.camera, fog()).expect("the blocks stand up");
        assert!(!d.standing_in);
        // Tilted: the last mesh placed in the frame, the next built on a worker.
        m.camera.pitch = 45.0;
        assert!(d.extrusions(&ctx, rect, &m.camera, fog()).is_some());
        assert!(d.mesh_job.is_some() && d.standing_in, "built off the UI thread, the last standing in");
        assert!(d.extruded.as_ref().is_some_and(|e| Arc::ptr_eq(&e.mesh, &first)), "nothing built in the frame");
        let _ = landed(&mut d);
        let placed = d.extrusions(&ctx, rect, &m.camera, fog()).expect("landed");
        assert!(d.mesh_job.is_none() && !d.standing_in);
        assert_eq!(*placed, at_once(&d, rect, &m.camera, fog()), "the mesh for this view");
        // A build for a view since left (held here until let go): tilting on, it goes on, as what
        // it builds is placed as this one is, and no other starts.
        slot_free(&d);
        let (release, held) = std::sync::mpsc::channel::<()>();
        let mut left = m.camera;
        left.pitch = 40.0;
        let of = MeshOf { cam: left, ..d.extruded.as_ref().map(|e| e.of).expect("kept") };
        assert!(d.start_mesh_with(&ctx, of, move |stop| {
            while !stop.load(Ordering::Relaxed) && matches!(held.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)) {
                std::thread::sleep(std::time::Duration::from_millis(1)); // test-wait: a build held until the test lets it go
            }
            None
        }));
        let stop = d.mesh_job.as_ref().map(|j| Arc::clone(&j.stop.0)).expect("being built");
        m.camera.pitch = 35.0;
        assert!(d.extrusions(&ctx, rect, &m.camera, fog()).is_some());
        assert!(d.standing_in && !stop.load(Ordering::Relaxed), "placed, the build going on");
        assert!(d.mesh_job.as_ref().is_some_and(|j| j.of.cam.pitch == 40.0), "no other started");
        // Turned while it is built: what it builds can't be placed, so it is stopped and the frame
        // builds.
        m.camera.bearing = 30.0;
        let built = d.extrusions(&ctx, rect, &m.camera, fog()).expect("built");
        assert!(stop.load(Ordering::Relaxed) && d.mesh_job.is_none() && !d.standing_in, "stopped, built in the frame");
        drop(release);
        assert_eq!(*built, at_once(&d, rect, &m.camera, fog()));
    }

    /// A build for a view the map has moved on from goes on while it moves, a frame with the view
    /// unchanged too (a repaint during a drag), and is stopped once the view has rested on another
    /// for `REST`: the next is built for the view it rests on.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_build_for_a_view_left_stops_once_the_view_rests_and_the_next_is_for_it() {
        let ctx = egui::Context::default();
        let (mut m, mut d) = blocks(&ctx);
        let rect = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        assert!(d.extrusions(&ctx, rect, &m.camera, fog()).is_some());
        // Hold the first zoom's build through the frame that stops it. Otherwise that frame
        // can start the next build too, and the next frame can already take its answer.
        slot_free(&d);
        m.camera.res /= 1.05;
        let of = MeshOf { cam: m.camera, ..d.extruded.as_ref().map(|e| e.of).expect("kept") };
        let (release, held) = std::sync::mpsc::channel::<()>();
        assert!(d.start_mesh_with(&ctx, of, move |_| {
            let _ = held.recv();
            None
        }));
        let stop = d.mesh_job.as_ref().map(|j| Arc::clone(&j.stop.0)).expect("being built");
        assert!(d.extrusions(&ctx, rect, &m.camera, fog()).is_some());
        // Zooming on: still moving, the build goes on.
        m.camera.res /= 1.05;
        let moved = web_time::Instant::now();
        d.frame_time = Some(moved);
        assert!(d.extrusions(&ctx, rect, &m.camera, fog()).is_some());
        assert!(d.standing_in && !stop.load(Ordering::Relaxed), "placed, the build going on");
        // A repaint mid-drag: not yet at rest, however long the test runner took.
        d.frame_time = Some(moved + REST / 2);
        assert!(d.extrusions(&ctx, rect, &m.camera, fog()).is_some());
        assert!(d.standing_in && !stop.load(Ordering::Relaxed), "an unchanged frame mid-drag doesn't stop it");
        // At rest on that view for `REST`: the build for the view left stops, and the next is for
        // this one.
        d.frame_time = Some(moved + REST);
        assert!(d.extrusions(&ctx, rect, &m.camera, fog()).is_some());
        assert!(stop.load(Ordering::Relaxed) && d.standing_in && d.mesh_job.is_none(), "stopped, the last still standing in");
        drop(release);
        slot_free(&d);
        assert!(d.extrusions(&ctx, rect, &m.camera, fog()).is_some());
        assert!(d.mesh_job.as_ref().is_some_and(|j| j.of.cam == m.camera), "built for the view at rest");
        let _ = landed(&mut d);
        let placed = d.extrusions(&ctx, rect, &m.camera, fog()).expect("landed");
        assert!(!d.standing_in);
        assert_eq!(*placed, at_once(&d, rect, &m.camera, fog()));
    }

    /// Back on the kept mesh's view, a build for the view left stops once the view has rested
    /// there for `REST`, and none other starts: the kept one is this view's.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_build_for_a_view_left_stops_once_the_view_rests_back_on_the_kept_one() {
        let ctx = egui::Context::default();
        let (m, mut d) = blocks(&ctx);
        let rect = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let first = d.extrusions(&ctx, rect, &m.camera, fog()).expect("the blocks stand up");
        slot_free(&d);
        let mut zoomed = m.camera;
        zoomed.res /= 1.05;
        let of = MeshOf { cam: zoomed, ..d.extruded.as_ref().map(|e| e.of).expect("kept") };
        assert!(d.start_mesh_with(&ctx, of, move |stop| {
            while !stop.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(1)); // test-wait: a build held until it is stopped
            }
            None
        }));
        let stop = d.mesh_job.as_ref().map(|j| Arc::clone(&j.stop.0)).expect("being built");
        assert!(d.extrusions(&ctx, rect, &zoomed, fog()).is_some());
        // Back at once: not yet at rest, the build goes on.
        let back = d.extrusions(&ctx, rect, &m.camera, fog()).expect("kept");
        assert!(Arc::ptr_eq(&first, &back) && !stop.load(Ordering::Relaxed), "the kept mesh, the build going on");
        // At rest there for `REST`: stopped, and nothing more is built.
        if let Some((_, since)) = d.last_view.as_mut() {
            *since = since.checked_sub(REST).expect("a moment back");
        }
        let rested = d.extrusions(&ctx, rect, &m.camera, fog()).expect("kept");
        assert!(Arc::ptr_eq(&first, &rested) && stop.load(Ordering::Relaxed) && d.mesh_job.is_none(), "stopped");
    }

    /// The map view moving on the screen while the first mesh's upload is held (nothing on the GPU
    /// yet, so egui paints the mesh): the mesh isn't copied, its move waits, and it is moved in
    /// place once nothing else holds it.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_mesh_moved_on_the_screen_during_its_first_upload_isnt_copied() {
        let Some(rs) = headless_render_state() else { return };
        let ctx = egui::Context::default();
        let (m, mut d) = blocks(&ctx);
        d.set_gpu(Some((&rs, &Arc::default())));
        let placer = d.placer.clone().expect("made");
        placer.hold_uploads(true);
        let rect = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let first = d.extrusion_shape(&ctx, rect, &m.camera, fog());
        assert!(matches!(first, Some(Shape::Mesh(_))), "built and painted by egui");
        drop(first);
        // The next frame on that view starts its upload, held.
        let held = d.extrusion_shape(&ctx, rect, &m.camera, fog());
        assert!(matches!(held, Some(Shape::Mesh(_))), "painted by egui while the upload is held");
        drop(held);
        let (kept, at) = {
            let e = d.extruded.as_ref().expect("kept");
            assert_eq!(Arc::strong_count(&e.mesh), 2, "held by the upload");
            (Arc::as_ptr(&e.mesh), e.mesh.vertices.first().map(|v| v.pos).expect("a vertex"))
        };
        let there = rect.translate(egui::vec2(10.0, 20.0));
        let moved = d.extrusion_shape(&ctx, there, &m.camera, fog());
        let Some(Shape::Mesh(painted)) = &moved else { panic!("painted by egui") };
        assert!(std::ptr::eq(Arc::as_ptr(painted), kept), "not copied");
        assert!(d.extruded.as_ref().is_some_and(|e| e.shift == egui::vec2(10.0, 20.0)), "the move waits");
        drop(moved);
        // Nothing else holds it: moved in place.
        placer.hold_uploads(false);
        d.set_gpu(None);
        drop(placer);
        let mut moved = None;
        for _ in 0..5_000 {
            moved = d.extrusion_shape(&ctx, there, &m.camera, fog());
            if d.extruded.as_ref().is_some_and(|e| e.shift == egui::Vec2::ZERO) {
                break;
            }
            moved = None;
            std::thread::sleep(std::time::Duration::from_millis(2)); // test-wait: the stopped upload's worker lets go of the mesh with no signal a test can wait on.
        }
        let Some(Shape::Mesh(painted)) = &moved else { panic!("moved and painted by egui") };
        assert!(std::ptr::eq(Arc::as_ptr(painted), kept), "moved in place");
        assert_eq!(painted.vertices.first().map(|v| v.pos), Some(at + egui::vec2(10.0, 20.0)));
    }

    /// A failed upload lets go of the kept mesh before waking the next frame, so a pending screen
    /// shift is moved in place on that woken frame rather than left displaced. (The repaint
    /// callback holds the worker until the test has run the woken frame.)
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_failed_upload_lets_the_woken_frame_move_a_shifted_mesh_in_place() {
        let Some(rs) = headless_render_state() else { return };
        let ctx = egui::Context::default();
        let (m, mut d) = blocks(&ctx);
        d.set_gpu(Some((&rs, &Arc::default())));
        let placer = d.placer.clone().expect("made");
        placer.hold_uploads(true);
        placer.fail_uploads(true);
        let rect = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let first = d.extrusion_shape(&ctx, rect, &m.camera, fog());
        assert!(matches!(first, Some(Shape::Mesh(_))), "built and painted by egui");
        drop(first);
        // The next frame starts the upload, held while the map view moves on the screen.
        let held = d.extrusion_shape(&ctx, rect, &m.camera, fog());
        assert!(matches!(held, Some(Shape::Mesh(_))), "painted by egui while the upload is held");
        drop(held);
        let (kept, at) = {
            let e = d.extruded.as_ref().expect("kept");
            assert_eq!(Arc::strong_count(&e.mesh), 2, "held by the upload");
            (Arc::as_ptr(&e.mesh), e.mesh.vertices.first().map(|v| v.pos).expect("a vertex"))
        };
        let there = rect.translate(egui::vec2(10.0, 20.0));
        let moved = d.extrusion_shape(&ctx, there, &m.camera, fog());
        assert!(matches!(moved, Some(Shape::Mesh(_))), "painted where it stands while held");
        drop(moved);
        let (woken, wake) = std::sync::mpsc::channel::<()>();
        let (open, gate) = std::sync::mpsc::channel::<()>();
        let (woken, gate) = (std::sync::Mutex::new(woken), std::sync::Mutex::new(gate));
        ctx.set_request_repaint_callback(move |_| {
            if let Ok(w) = woken.lock() {
                let _ = w.send(());
            }
            if let Ok(g) = gate.lock() {
                let _ = g.recv_timeout(std::time::Duration::from_secs(30));
            }
        });
        placer.hold_uploads(false);
        assert!(wake.recv_timeout(std::time::Duration::from_secs(30)).is_ok(), "never woken");
        let landed = d.extrusion_shape(&ctx, there, &m.camera, fog());
        let shift = d.extruded.as_ref().map(|e| e.shift);
        drop(open);
        let Some(Shape::Mesh(painted)) = &landed else { panic!("moved and painted by egui") };
        assert!(std::ptr::eq(Arc::as_ptr(painted), kept), "moved in place");
        assert_eq!(shift, Some(egui::Vec2::ZERO), "no shift left pending");
        assert_eq!(painted.vertices.first().map(|v| v.pos), Some(at + egui::vec2(10.0, 20.0)));
    }

    /// With the kept mesh on the GPU: the map view moving on the screen while something else
    /// holds the mesh (an upload's worker) copies none of it, and a mesh kept with nothing in it
    /// (everything panned out of reach) lets go of the GPU's buffers.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_gpu_mesh_isnt_copied_when_the_view_moves_and_goes_when_an_empty_one_is_kept() {
        let Some(rs) = headless_render_state() else { return };
        let ctx = egui::Context::default();
        let (mut m, mut d) = blocks(&ctx);
        d.set_gpu(Some((&rs, &Arc::default())));
        let placer = d.placer.clone().expect("made");
        let rect = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let _ = d.extrusion_shape(&ctx, rect, &m.camera, fog());
        let kept = d.extruded.as_ref().map(|e| e.id);
        for _ in 0..5_000 {
            if matches!(d.extrusion_shape(&ctx, rect, &m.camera, fog()), Some(Shape::Callback(_))) && placer.on_gpu() == kept {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2)); // test-wait: the upload's worker has no signal a test can wait on.
        }
        assert!(kept.is_some() && placer.on_gpu() == kept, "on the GPU");
        let held = d.extruded.as_ref().map(|e| Arc::clone(&e.mesh)).expect("kept");
        let there = rect.translate(egui::vec2(10.0, 20.0));
        assert!(matches!(d.extrusion_shape(&ctx, there, &m.camera, fog()), Some(Shape::Callback(_))), "drawn from the GPU");
        assert!(d.extruded.as_ref().is_some_and(|e| Arc::ptr_eq(&e.mesh, &held) && e.shift == egui::vec2(10.0, 20.0)), "not copied");
        drop(held);
        // Panned far past the blocks: the mesh built for that view is empty.
        m.camera.pan_px(1.0e6, 0.0);
        let _ = d.extrusion_shape(&ctx, there, &m.camera, fog());
        let _ = landed(&mut d);
        assert!(d.extrusion_shape(&ctx, there, &m.camera, fog()).is_none());
        assert!(d.extruded.as_ref().is_some_and(|e| e.mesh.indices.is_empty() && e.of.cam == m.camera), "the empty mesh kept");
        assert!(placer.on_gpu().is_none(), "the GPU's buffers let go");
    }

    #[test]
    fn an_edit_or_another_fog_builds_the_extrusion_mesh_again_rather_than_placing_the_last() {
        let ctx = egui::Context::default();
        let (mut m, mut d) = blocks(&ctx);
        let rect = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let first = d.extrusions(&ctx, rect, &m.camera, fog()).expect("the blocks stand up");
        // Another fog (the map's style changed it): built at once in its colours.
        let other = rustgis_engine::map::Rgba::rgb(20, 30, 40);
        let fogged = d.extrusions(&ctx, rect, &m.camera, other).expect("built");
        assert_eq!(*fogged, at_once(&d, rect, &m.camera, other));
        assert!(d.extruded.as_ref().is_some_and(|e| e.of.fog == other), "kept for the new fog");
        #[cfg(not(target_arch = "wasm32"))]
        assert!(d.mesh_job.is_none(), "built at once");
        // An edit (taller blocks) is another map change, with a drape of its own: its mesh is of
        // the new shapes, at once, even as the view moves, never the last one's placed.
        if let Some(x) = m.layers.iter_mut().find_map(|l| l.extrusion.as_mut()) {
            x.height *= 2.0;
        }
        m.camera.pan_px(15.0, 5.0);
        assert!(d.prepare(&ctx, &mut m, DrapeKey::new(1, 0), 0, 800.0, 600.0, 1.0, 1.0));
        let edited = d.extrusions(&ctx, rect, &m.camera, fog()).expect("built");
        assert_eq!(*edited, at_once(&d, rect, &m.camera, fog()));
        #[cfg(not(target_arch = "wasm32"))]
        assert!(d.mesh_job.is_none(), "built at once");
        let top = |mesh: &Mesh| mesh.vertices.iter().map(|v| v.pos.y).fold(f32::MAX, f32::min);
        assert!(top(&edited) < top(&first) - 5.0, "the taller blocks: {} vs {}", top(&edited), top(&first));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_mesh_being_built_for_a_drape_replaced_is_stopped() {
        let ctx = egui::Context::default();
        let (mut m, mut d) = blocks(&ctx);
        let rect = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        assert!(d.extrusions(&ctx, rect, &m.camera, fog()).is_some());
        m.camera.pan_px(30.0, 0.0);
        assert!(d.extrusions(&ctx, rect, &m.camera, fog()).is_some());
        let stop = d.mesh_job.as_ref().map(|j| Arc::clone(&j.stop.0)).expect("being built");
        // The map changed: its drape is drawn again, and the mesh of the last one isn't wanted.
        assert!(d.prepare(&ctx, &mut m, DrapeKey::new(1, 0), 0, 800.0, 600.0, 1.0, 1.0));
        assert!(d.extrusions(&ctx, rect, &m.camera, fog()).is_some());
        assert!(stop.load(Ordering::Relaxed), "the stale build was told to stop");
        assert!(d.mesh_job.is_none());
        // A build told to stop gives nothing.
        let shapes = d.drape.as_ref().map(|d| Arc::clone(&d.shapes)).expect("a drape");
        assert!(extrusion_mesh(&shapes, rect, &m.camera, fog(), &AtomicBool::new(true), true).is_none());
    }

    /// Waits for the build holding the process's slot (a mesh job stopped) to end.
    #[cfg(not(target_arch = "wasm32"))]
    fn slot_free(d: &TiltDrape) {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while d.slot.busy() {
            assert!(std::time::Instant::now() < end, "the stopped worker never ended");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: polling for a stopped mesh worker to end
        }
    }

    /// A drape drawn off the UI thread comes with the mesh of its own features. One that leaves the
    /// blocks out (zoomed past their scale limit: the same map change) isn't stood on by the last
    /// drape's blocks.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_drape_drawn_off_the_ui_thread_comes_with_its_own_extrusion_mesh() {
        let ctx = egui::Context::default();
        let (mut m, mut d) = blocks(&ctx);
        let (key, rect, fog) = (DrapeKey::new(0, 0), Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(800.0, 600.0)), render::tilt_sky(&m).1);
        assert!(d.extrusions(&ctx, rect, &m.camera, fog).is_some());
        let first = d.drape.as_ref().map(|d| d.serial);
        // Tiles came: the drape is drawn again off the UI thread, its mesh with it.
        assert!(d.prepare(&ctx, &mut m, key, 1, 800.0, 600.0, 1.0, 1.0));
        wait(&mut d, &ctx, &mut m, key, 1.0);
        let serial = d.drape.as_ref().map(|d| d.serial);
        assert!(serial != first && d.extruded.as_ref().is_some_and(|e| Some(e.of.serial) == serial), "its own mesh");
        // The map view's place on the screen isn't the origin it was built at: moved there, not
        // built again.
        let there = rect.translate(egui::vec2(10.0, 20.0));
        let kept = d.extrusions(&ctx, there, &m.camera, fog).expect("the blocks stand up");
        assert!(d.mesh_job.is_none(), "nothing more to build for the view it was drawn for");
        assert_eq!(*kept, at_once(&d, there, &m.camera, fog));
        // Moved again while something else holds the mesh (`kept` here, an upload's worker in the
        // app): painted where it stands, not copied, the move waiting; once nothing else holds
        // it, moved in place.
        let further = there.translate(egui::vec2(5.0, -3.0));
        let moved = d.extrusions(&ctx, further, &m.camera, fog).expect("the blocks stand up");
        assert!(Arc::ptr_eq(&moved, &kept), "not copied");
        assert_eq!(*kept, at_once(&d, there, &m.camera, fog), "the one held isn't moved");
        drop((moved, kept));
        let moved = d.extrusions(&ctx, further, &m.camera, fog).expect("the blocks stand up");
        assert_eq!(*moved, at_once(&d, further, &m.camera, fog));
        drop(moved);
        for l in &mut m.layers {
            l.min_scale = Some(1.0);
        }
        assert!(d.prepare(&ctx, &mut m, key, 2, 800.0, 600.0, 1.0, 2.0));
        wait(&mut d, &ctx, &mut m, key, 2.0);
        m.camera.pan_px(10.0, 0.0);
        assert!(d.extrusions(&ctx, rect, &m.camera, fog).is_none(), "the blocks left out aren't placed over it");
    }

    /// A mesh built for a view the map has left doesn't replace the one kept for the view it came
    /// back to.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_mesh_for_a_view_left_doesnt_replace_the_one_for_the_view_come_back_to() {
        let ctx = egui::Context::default();
        let (m, mut d) = blocks(&ctx);
        let rect = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let first = d.extrusions(&ctx, rect, &m.camera, fog()).expect("the blocks stand up");
        let mut moved = m.camera;
        moved.pan_px(30.0, 0.0);
        assert!(d.extrusions(&ctx, rect, &moved, fog()).is_some());
        landed(&mut d);
        let back = d.extrusions(&ctx, rect, &m.camera, fog()).expect("kept");
        assert!(Arc::ptr_eq(&first, &back) && d.mesh_job.is_none(), "its own mesh, nothing built");
    }

    /// One mesh build off the UI thread at a time in the process: while a stopped one still
    /// builds, the view moving places the last mesh and starts none, in this project's drape or the
    /// next project's, and a drape drawn off the UI thread waits for it to build its own; once it
    /// ends, the next starts.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn one_extrusion_mesh_is_built_at_a_time() {
        let ctx = egui::Context::default();
        let (mut m, mut d) = blocks(&ctx);
        let rect = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        assert!(d.extrusions(&ctx, rect, &m.camera, fog()).is_some());
        let of = d.extruded.as_ref().map(|e| e.of).expect("kept");
        let (release, held) = std::sync::mpsc::channel::<()>();
        assert!(d.start_mesh_with(&ctx, of, move |_| {
            let _ = held.recv();
            None
        }));
        d.stop_mesh_job();
        m.camera.pan_px(30.0, 0.0);
        assert!(d.extrusions(&ctx, rect, &m.camera, fog()).is_some(), "placed");
        assert!(d.mesh_job.is_none(), "none starts while the stopped one builds");
        // Another project opened: its drape's builds wait for the old one's too.
        let (mut m, mut d) = blocks_in(&ctx, d.for_another_project());
        assert!(d.extrusions(&ctx, rect, &m.camera, fog()).is_some());
        m.camera.pan_px(30.0, 0.0);
        assert!(d.extrusions(&ctx, rect, &m.camera, fog()).is_some() && d.mesh_job.is_none(), "placed, none started");
        let key = DrapeKey::new(0, 0);
        assert!(d.prepare(&ctx, &mut m, key, 1, 800.0, 600.0, 1.0, 1.0) && d.busy());
        std::thread::sleep(std::time::Duration::from_millis(100)); // test-wait: room for a drape worker that didn't wait to finish
        let _ = d.take(&mut m);
        assert!(d.busy(), "the drape worker waits to build its mesh");
        drop(release);
        let shown = d.drape.as_ref().map(|d| d.serial);
        wait(&mut d, &ctx, &mut m, key, 1.0);
        let serial = d.drape.as_ref().map(|d| d.serial);
        assert!(serial != shown && d.extruded.as_ref().is_some_and(|e| Some(e.of.serial) == serial), "then builds its own");
        // In the map's own fog, as the drape worker built it.
        let sky = render::tilt_sky(&m).1;
        m.camera.pan_px(30.0, 0.0);
        assert!(d.extrusions(&ctx, rect, &m.camera, sky).is_some() && d.mesh_job.is_some(), "the next starts once it ended");
    }

    /// A mesh past its drape's planned limit isn't kept: each frame builds its own, as when no mesh
    /// was kept.
    #[test]
    fn an_extrusion_mesh_past_its_planned_limit_is_built_each_frame_and_not_kept() {
        let ctx = egui::Context::default();
        let (mut m, mut d) = blocks(&ctx);
        d.mesh_limit = Some(0);
        let rect = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let first = d.extrusions(&ctx, rect, &m.camera, fog()).expect("the blocks stand up");
        assert_eq!(*first, at_once(&d, rect, &m.camera, fog()));
        assert!(d.extruded.is_none(), "not kept");
        let again = d.extrusions(&ctx, rect, &m.camera, fog()).expect("built again");
        assert!(!Arc::ptr_eq(&first, &again));
        m.camera.pan_px(30.0, 0.0);
        let panned = d.extrusions(&ctx, rect, &m.camera, fog()).expect("built");
        assert_eq!(*panned, at_once(&d, rect, &m.camera, fog()), "built for the view, not placed");
        #[cfg(not(target_arch = "wasm32"))]
        assert!(d.mesh_job.is_none(), "in the frame");
        assert!(d.extruded.is_none());
    }

    /// A mesh whose worker panicked, or couldn't be started, is built in the frame, for that drape
    /// from then on.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_extrusion_mesh_a_worker_cant_build_is_built_in_the_frame() {
        let ctx = egui::Context::default();
        let rect = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        // Panicked.
        let (mut m, mut d) = blocks(&ctx);
        assert!(d.extrusions(&ctx, rect, &m.camera, fog()).is_some());
        let of = d.extruded.as_ref().map(|e| e.of).expect("kept");
        assert!(d.start_mesh_with(&ctx, of, |_| panic!("the mesh failed")));
        let job = d.mesh_job.take().expect("being built");
        let ended = job.rx.recv_timeout(std::time::Duration::from_secs(30));
        assert!(matches!(ended, Err(std::sync::mpsc::RecvTimeoutError::Disconnected)), "it ended without an answer");
        d.mesh_job = Some(job);
        for step in 0..2 {
            m.camera.pan_px(30.0, 0.0);
            let built = d.extrusions(&ctx, rect, &m.camera, fog()).expect("built");
            assert!(d.mesh_job.is_none() && d.mesh_failed == Some(of.serial), "{step}: in the frame");
            assert_eq!(*built, at_once(&d, rect, &m.camera, fog()), "{step}");
        }
        // Not started.
        let (mut m, mut d) = blocks(&ctx);
        assert!(d.extrusions(&ctx, rect, &m.camera, fog()).is_some());
        d.no_threads = true;
        m.camera.pan_px(30.0, 0.0);
        let built = d.extrusions(&ctx, rect, &m.camera, fog()).expect("built");
        assert!(d.mesh_job.is_none() && d.mesh_failed.is_some(), "in the frame");
        assert_eq!(*built, at_once(&d, rect, &m.camera, fog()), "the mesh for this view, not the last placed");
    }

    /// A drape with nothing in it lets go of the extrusion mesh and stops the one being built, with
    /// a mesh it has sent; so does dropping the drape (another project opened).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_drape_let_go_stops_its_extrusion_mesh() {
        let ctx = egui::Context::default();
        let key = DrapeKey::new(0, 0);
        let rect = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let building = |d: &mut TiltDrape, m: &mut Map| {
            assert!(d.extrusions(&ctx, rect, &m.camera, fog()).is_some());
            m.camera.pan_px(30.0, 0.0);
            assert!(d.extrusions(&ctx, rect, &m.camera, fog()).is_some());
            d.mesh_job.as_ref().map(|j| Arc::clone(&j.stop.0)).expect("being built")
        };
        let (mut m, mut d) = blocks(&ctx);
        let stop = building(&mut d, &mut m);
        let sent = landed(&mut d).expect("a mesh sent");
        let (copy, cam) = (m.clone(), m.camera);
        assert!(d.start_with(&ctx, key, move |_| (nothing(key, cam), copy)));
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while d.busy() {
            assert!(std::time::Instant::now() < end, "the worker never ended");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: polling for the empty drape
            d.warm(&ctx, &mut m, key, 0, 800.0, 600.0, 1.0, 0.1);
        }
        assert!(d.drape.is_none() && d.extruded.is_none() && d.mesh_job.is_none() && stop.load(Ordering::Relaxed));
        assert!(sent.upgrade().is_none(), "the mesh it sent isn't kept");
        let (mut m, mut d) = blocks(&ctx);
        let stop = building(&mut d, &mut m);
        drop(d);
        assert!(stop.load(Ordering::Relaxed), "dropped, it stops");
    }

    /// Counts an extrusion mesh built and panics, when `switch` is on (see `TiltDrape::mesh_panics`).
    pub(super) fn mesh_panics(switch: Option<&Arc<std::sync::atomic::AtomicUsize>>) {
        if let Some(n) = switch {
            n.fetch_add(1, Ordering::Relaxed);
            panic!("the mesh failed");
        }
    }

    /// A mesh that panics when built in the frame leaves the drape standing without its extruded
    /// features, and isn't built again for that drape; one that panics in the drape's worker leaves
    /// the drawn drape shown, without a mesh, for the frame to build. A new drape builds again.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_extrusion_mesh_that_panics_leaves_the_drape_without_it_until_the_next() {
        let ctx = egui::Context::default();
        let (mut m, mut d) = blocks(&ctx);
        let (key, rect, fog) = (DrapeKey::new(0, 0), Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(800.0, 600.0)), render::tilt_sky(&m).1);
        let builds = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        d.mesh_panics = Some(Arc::clone(&builds));
        let first = d.drape.as_ref().map(|d| d.serial);
        assert!(d.extrusions(&ctx, rect, &m.camera, fog).is_none(), "the drape stands without them");
        assert!(d.mesh_broken.is_some() && d.mesh_broken == first);
        assert!(d.extrusions(&ctx, rect, &m.camera, fog).is_none());
        assert_eq!(builds.load(Ordering::Relaxed), 1, "not built again");
        // Tiles came: the drape is drawn again off the UI thread, and its mesh panics.
        assert!(d.prepare(&ctx, &mut m, key, 1, 800.0, 600.0, 1.0, 1.0));
        wait(&mut d, &ctx, &mut m, key, 1.0);
        assert_eq!(builds.load(Ordering::Relaxed), 2, "the worker built it");
        let serial = d.drape.as_ref().map(|d| d.serial);
        assert!(serial.is_some() && serial != first, "the drawn drape is shown");
        assert!(d.failed.is_none() && d.extruded.is_none(), "without a mesh, the drape not failed");
        d.mesh_panics = None;
        let built = d.extrusions(&ctx, rect, &m.camera, fog).expect("built in the frame for the new drape");
        assert_eq!(*built, at_once(&d, rect, &m.camera, fog));
    }

    /// The first drape of a map change (the first tilt, a zoom command, an edit) is drawn off the
    /// UI thread, its extrusion mesh with it: nothing is drawn or built in the frame. With no drape
    /// yet nothing shows until it lands; after that the last one shows meanwhile. A view with
    /// nothing to drape isn't drawn again until it moves.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_first_drape_of_a_map_change_is_drawn_off_the_ui_thread() {
        let ctx = egui::Context::default();
        let (mut m, _) = blocks(&ctx);
        let mut d = TiltDrape::default();
        let (rect, fog) = (Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(800.0, 600.0)), render::tilt_sky(&m).1);
        let prepare =
            |d: &mut TiltDrape, m: &mut Map, key: DrapeKey, time: f64| d.prepare_with(&ctx, m, key, 0, 800.0, 600.0, 1.0, time, true);
        let until_shown = |d: &mut TiltDrape, m: &mut Map, key: DrapeKey, time: f64| {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while d.drape.as_ref().is_none_or(|d| d.key != key) {
                assert!(d.pending(), "it lands or is still being drawn");
                assert!(std::time::Instant::now() < end, "the drape never came");
                std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: polling for the first drape's worker
                prepare(d, m, key, time);
            }
        };
        // The first tilt: nothing to show until it lands.
        let tilt = DrapeKey::new(1, 0);
        assert!(!prepare(&mut d, &mut m, tilt, 1.0), "nothing to show yet");
        assert!(d.pending() && d.busy() && d.drape.is_none(), "not drawn in the frame");
        until_shown(&mut d, &mut m, tilt, 1.1);
        assert!(prepare(&mut d, &mut m, tilt, 1.2) && !d.pending());
        let first = d.drape.as_ref().map(|d| d.serial);
        assert!(d.extruded.as_ref().is_some_and(|e| Some(e.of.serial) == first), "its mesh came with it");
        let mesh = d.extrusions(&ctx, rect, &m.camera, fog).expect("the blocks stand up");
        assert!(d.mesh_job.is_none(), "nothing built for the view it was drawn for");
        assert_eq!(*mesh, at_once(&d, rect, &m.camera, fog));
        // A zoom command (a change, as every command is): the last drape shows meanwhile, its mesh
        // placed for the new camera, nothing built in the frame.
        let zoom = DrapeKey::new(2, 0);
        m.camera.res /= 1.5;
        assert!(prepare(&mut d, &mut m, zoom, 2.0), "the last drape stands in");
        assert!(d.busy() && d.drape.as_ref().map(|d| d.serial) == first);
        assert!(d.extrusions(&ctx, rect, &m.camera, fog).is_some() && d.mesh_job.is_none(), "placed, not built");
        until_shown(&mut d, &mut m, zoom, 2.1);
        assert!(d.extruded.as_ref().is_some_and(|e| e.of.key == zoom && e.of.cam == m.camera), "the new drape's own mesh");
        // Nothing to drape where the view is: not drawn again, frame after frame.
        let other = DrapeKey::new(3, 0);
        let (copy, cam) = (m.clone(), m.camera);
        let archives = render::archive_revisions([&m]);
        assert!(d.start_with(&ctx, other, move |_| (Drawn { archives, built: 3.0, ..nothing(other, cam) }, copy)));
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while d.busy() {
            assert!(std::time::Instant::now() < end, "the worker never ended");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: polling for the empty drape's worker
            prepare(&mut d, &mut m, other, 3.0);
        }
        assert!(!prepare(&mut d, &mut m, other, 3.1) && d.drape.is_none());
        assert!(!d.pending(), "the same view isn't drawn again");
    }

    /// A first drape being drawn for a map change that is past (another change, or the map no
    /// longer tilting) is stopped: the renderer's next look ends it, and the next one starts once
    /// it has.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_first_drape_for_a_map_change_past_is_stopped() {
        let ctx = egui::Context::default();
        let key = DrapeKey::new(0, 0);
        let mut m = tilted(60.0);
        let mut d = TiltDrape::default();
        let (started, running) = std::sync::mpsc::channel();
        let (cancelled, saw_cancel) = std::sync::mpsc::channel();
        let (release, wait_release) = std::sync::mpsc::channel::<()>();
        let copy = m.clone();
        let cam = m.camera;
        assert!(d.start_with(&ctx, key, move |_| {
            let _ = started.send(());
            // As the renderer looks between bands and layers.
            let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while !render::cancel::requested() && std::time::Instant::now() < end {
                std::thread::sleep(std::time::Duration::from_millis(1)); // test-wait: a renderer drawing until it is stopped
            }
            assert!(render::cancel::requested(), "never stopped");
            let _ = cancelled.send(());
            let _ = wait_release.recv_timeout(std::time::Duration::from_secs(30));
            (nothing(key, cam), copy)
        }));
        running.recv_timeout(std::time::Duration::from_secs(30)).expect("the worker started");
        // Another map change: the job is let go and stopped; the next waits for it to end.
        let next = DrapeKey::new(1, 0);
        assert!(!d.prepare_with(&ctx, &mut m, next, 0, 800.0, 600.0, 1.0, 0.1, true));
        saw_cancel.recv_timeout(std::time::Duration::from_secs(30)).expect("the worker saw cancel");
        assert!(d.job.is_none() && d.let_go.is_some() && d.pending(), "one worker at a time");
        drop(release);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !d.busy() {
            assert!(std::time::Instant::now() < end, "the stopped worker never ended");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: polling for the stopped worker to end
            assert!(!d.prepare_with(&ctx, &mut m, next, 0, 800.0, 600.0, 1.0, 0.2, true));
        }
        assert!(d.job.as_ref().is_some_and(|(k, _, _)| *k == next), "the next map change's drape is being drawn");
        // The map no longer tilts: it is stopped too, and `pending()` reaps it once finished.
        d.clear();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while d.pending() {
            assert!(std::time::Instant::now() < end, "the cleared worker never ended");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: polling for the cleared worker to end
        }
        assert!(d.let_go.is_none() && d.drape.is_none());
    }

    /// Prepares `d` until the drape being drawn is shown.
    fn wait(d: &mut TiltDrape, ctx: &egui::Context, m: &mut Map, key: DrapeKey, time: f64) {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while d.busy() {
            assert!(std::time::Instant::now() < end, "the drape never came");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: legacy polling for drape preparation
            assert!(d.prepare(ctx, m, key, 0, 800.0, 600.0, 1.0, time));
        }
    }
}
