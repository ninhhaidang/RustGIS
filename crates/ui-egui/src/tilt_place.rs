//! A kept extrusion mesh placed for the moving tilted map's camera (see `tilt_drape::Extruded`).
//! Each vertex keeps its ground point and height from the camera the mesh was built for; placing
//! it for another camera is one affine map of the ground and one perspective, the same for every
//! vertex ([`Placement`]). On the CPU that loop held the window for 100–200 ms a frame on a city's
//! buildings (8.7 million vertices). With egui's wgpu render state the mesh goes to the GPU once
//! and each frame sends only the matrix ([`Placer`]); a frame without one, or with a mesh past the
//! device's buffer size, places it on the CPU as before. The mesh is written to the GPU on a
//! worker: on the UI thread that held the frame a new mesh landed in for about a quarter of a
//! second on those buildings.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use egui::epaint::Vertex;
use egui::{Mesh, Rect};
use egui_wgpu::{CallbackResources, CallbackTrait, RenderState, wgpu};
use rustgis_engine::map::Camera;
use rustgis_engine::map::camera::NEAR;

/// The perspective of a tilted `h` px tall view of `cam`, worked out once for many points: the
/// cosine and sine of its pitch and the eye's distance (see `Camera::project_raised`).
#[derive(Clone, Copy)]
struct Eye {
    c: f64,
    s: f64,
    d: f64,
}

impl Eye {
    fn of(cam: &Camera, h: f64) -> Self {
        let (_, ds, dc) = cam.eye(h);
        let d = ds.hypot(dc).max(1e-9);
        Eye { c: dc / d, s: ds / d, d }
    }
}

/// How a mesh built for one camera is seen from another of the same bearing in a `w × h` view:
/// a vertex's ground point (ground px of the old camera) goes to the new camera's ground px
/// through an affine map, its height (logical px at the old resolution) scales with the
/// resolution, and the point is seen in the new camera's perspective, as `Camera::project_raised`.
#[derive(Clone, Copy)]
pub(crate) struct Placement {
    /// The affine map: `(o.0 + a u + b v, o.1 + c u + d v)`.
    o: (f64, f64),
    a: f64,
    b: f64,
    c: f64,
    d: f64,
    /// Old resolution over new: a height's factor.
    scale: f64,
    eye: Eye,
    w: f64,
    h: f64,
}

impl Placement {
    /// From `old`'s ground px to `cam`'s, in a view the size of `rect`.
    pub(crate) fn of(old: &Camera, rect: Rect, cam: &Camera) -> Self {
        let (w, h) = (f64::from(rect.width()), f64::from(rect.height()));
        // An affine map, read off three points.
        let to_new = |u: f64, v: f64| cam.ground_px(old.ground_to_map(u, v));
        let o = to_new(0.0, 0.0);
        let (ax, ay) = (to_new(1.0, 0.0), to_new(0.0, 1.0));
        Placement {
            o,
            a: ax.0 - o.0,
            b: ay.0 - o.0,
            c: ax.1 - o.1,
            d: ay.1 - o.1,
            scale: old.res / cam.res.max(1e-9),
            eye: Eye::of(cam, h),
            w,
            h,
        }
    }

    /// Where a vertex standing `up` above `ground` is seen, from the view's top left (logical
    /// px); `None` behind the eye's near limit.
    pub(crate) fn screen(&self, ground: [f32; 2], up: f32) -> Option<(f64, f64)> {
        let (u, v) = (f64::from(ground[0]), f64::from(ground[1]));
        let (u, v, up) = (self.o.0 + self.a * u + self.b * v, self.o.1 + self.c * u + self.d * v, f64::from(up) * self.scale);
        let e = self.eye;
        let z = e.d - v * e.s - up * e.c;
        let (sx, sy) = (self.w / 2.0 + u * e.d / z, self.h / 2.0 + (v * e.c - up * e.s) * e.d / z);
        (z > e.d * NEAR && sx.is_finite() && sy.is_finite()).then_some((sx, sy))
    }

    /// The same as a matrix from `(u, v, up, 1)` to clip space (column-major, as WGSL's
    /// `mat4x4f`), for a view at `rect` (logical px) drawn into the `viewport` egui sets for it
    /// (physical px: left, top, width, height) at `ppp`. Clip w is a point's depth over the eye's
    /// distance and clip z that less the near limit, so the GPU cuts what is behind the eye.
    pub(crate) fn clip(&self, rect: Rect, viewport: [f64; 4], ppp: f64) -> [[f32; 4]; 4] {
        let e = self.eye;
        // Linear forms over (u, v, up, 1).
        let u = [self.a, self.b, 0.0, self.o.0];
        let v = [self.c, self.d, 0.0, self.o.1];
        let up = [0.0, 0.0, self.scale, 0.0];
        let depth: [f64; 4] = std::array::from_fn(|i| (if i == 3 { e.d } else { 0.0 } - e.s * v[i] - e.c * up[i]) / e.d);
        // A screen point `rect.min + centre + offset / depth` in the viewport's NDC; with the
        // viewport where `rect` is, the centre's terms are 0.
        let [left, top, vw, vh] = viewport;
        let (vw, vh) = (vw.max(1e-9), vh.max(1e-9));
        let kx = 2.0 * (ppp * (f64::from(rect.min.x) + self.w / 2.0) - left) / vw - 1.0;
        let ky = 1.0 - 2.0 * (ppp * (f64::from(rect.min.y) + self.h / 2.0) - top) / vh;
        let (sx, sy) = (2.0 * ppp / vw, 2.0 * ppp / vh);
        let x: [f64; 4] = std::array::from_fn(|i| kx * depth[i] + sx * u[i]);
        let y: [f64; 4] = std::array::from_fn(|i| ky * depth[i] - sy * (e.c * v[i] - e.s * up[i]));
        let z: [f64; 4] = std::array::from_fn(|i| depth[i] - if i == 3 { NEAR } else { 0.0 });
        std::array::from_fn(|col| [x[col] as f32, y[col] as f32, z[col] as f32, depth[col] as f32])
    }
}

/// A kept mesh to place: its triangles and colours, each vertex's ground point and height, and
/// the camera it was built for. `id` names it while it is kept (see [`Placer`]).
pub(crate) struct ToPlace<'a> {
    pub id: u64,
    pub mesh: &'a Arc<Mesh>,
    pub ground: &'a Arc<Vec<[f32; 2]>>,
    pub up: &'a Arc<Vec<f32>>,
    pub cam: Camera,
}

/// One vertex as the shader reads it (16 bytes).
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct PlaceVertex {
    ground: [f32; 2],
    up: f32,
    /// egui's colour bytes: sRGB, premultiplied.
    color: [u8; 4],
}

/// Vertices written between looks at an upload's stop flag.
const STOP_EVERY_VERTICES: usize = 1 << 16;

/// The pipeline that places a kept mesh, the mesh on the GPU, and the next one being sent.
pub(crate) struct Placer {
    device: wgpu::Device,
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    max_buffer: u64,
    /// The mesh on the GPU; let go with [`Placer::release`]. Until the kept mesh is sent, an older
    /// one here stands in for it, placed from the camera it was built for (the map view lets go of
    /// one that can't be placed so).
    sent: Mutex<Option<Arc<Sent>>>,
    /// The kept mesh being sent on a worker: a frame takes it once it is written ([`Placer::land`]).
    upload: Mutex<Option<Upload>>,
    /// The upload's worker that is running (0: none), the one in `upload` or one stopped that
    /// hasn't returned: one runs at a time, so stopped ones don't make their buffers beside the
    /// next. Each worker clears only its own, so one ending late can't free a newer one's.
    working: Arc<AtomicU64>,
    /// Workers started so far: each one's number in `working`.
    workers: AtomicU64,
    /// The mesh that couldn't be sent (the card ran out of memory, or no thread could be started),
    /// by its `id` (0: none): the CPU places that one. After any other failure the next mesh kept
    /// is tried on the GPU again, so one failed send doesn't leave the card unused for the session.
    failed: AtomicU64,
    /// Set when a worker finds the card out of memory, caught by its own error scope rather than
    /// the device's handler: the map view's ([`Placer::reporting_ran_out_to`]), which it takes to
    /// place on the CPU from then on, until the GPU is turned on.
    ran_out: Arc<AtomicBool>,
    #[cfg(test)]
    test: TestHooks,
}

/// Tests: holds an upload before it writes (`hold` until it is stopped, `linger` even then), makes
/// it run out of memory, counts the workers started and the ones stopped.
#[cfg(test)]
#[derive(Default)]
struct TestHooks {
    hold: Arc<AtomicBool>,
    linger: Arc<AtomicBool>,
    /// Holds a worker after it has said it is done, before it hands over what it sent.
    pause: Arc<AtomicBool>,
    ended: Arc<std::sync::atomic::AtomicUsize>,
    run_out: Arc<AtomicBool>,
    started: std::sync::atomic::AtomicUsize,
    stopped: Arc<std::sync::atomic::AtomicUsize>,
}

struct Sent {
    id: u64,
    /// The camera the mesh was built for, which it is placed from.
    cam: Camera,
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    count: u32,
    uniforms: wgpu::Buffer,
    bind: wgpu::BindGroup,
    /// Tests: the thread that wrote it.
    #[cfg(test)]
    thread: std::thread::ThreadId,
}

/// A mesh being sent on a worker: which one, its stop flag (set when dropped, as when a newer
/// mesh is kept), and where it comes back (`None`: it couldn't be sent).
struct Upload {
    id: u64,
    stop: Arc<AtomicBool>,
    rx: std::sync::mpsc::Receiver<Option<Sent>>,
}

impl Drop for Upload {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// An upload's worker returning (a panic too): the next may start, in the frame asked for here,
/// which also takes what it sent.
struct Ended {
    working: Arc<AtomicU64>,
    /// This worker's number (see [`Placer::working`]).
    worker: u64,
    ctx: egui::Context,
    #[cfg(test)]
    ended: Arc<std::sync::atomic::AtomicUsize>,
}

impl Ended {
    /// Lets the next worker start, unless one already has: only this worker's turn is ended.
    fn free(&self) {
        let _ = self.working.compare_exchange(self.worker, 0, Ordering::AcqRel, Ordering::Relaxed);
    }
}

impl Drop for Ended {
    fn drop(&mut self) {
        self.free();
        self.ctx.request_repaint();
        #[cfg(test)]
        self.ended.fetch_add(1, Ordering::Relaxed);
    }
}

/// What [`Placer::shape`] paints: the kept mesh itself, or the one sent before it standing in
/// while it is sent.
pub(crate) enum Placed {
    Kept(egui::Shape),
    StandingIn(egui::Shape),
}

impl Placed {
    pub(crate) fn into_shape(self) -> egui::Shape {
        match self {
            Placed::Kept(s) | Placed::StandingIn(s) => s,
        }
    }
}

/// What a worker sends: the kept mesh's parts, by `id`, built for `cam`.
struct Job {
    id: u64,
    cam: Camera,
    mesh: Arc<Mesh>,
    ground: Arc<Vec<[f32; 2]>>,
    up: Arc<Vec<f32>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Placer {
    /// The pipeline for egui's render pass: its target format, one sample, no depth, egui's
    /// blending, as egui-wgpu's own (and the map's GPU backend's blit) assume.
    pub(crate) fn new(rs: &RenderState) -> Self {
        let device = &rs.device;
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("tilt_place"),
            source: wgpu::ShaderSource::Wgsl(include_str!("tilt_place.wgsl").into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("tilt_place"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(64),
                },
                count: None,
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("tilt_place"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("tilt_place"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<PlaceVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32, 2 => Unorm8x4],
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some(if rs.target_format.is_srgb() { "fs_linear" } else { "fs_gamma" }),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: rs.target_format,
                    blend: Some(EGUI_BLEND),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(), // triangle list, no culling
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        Placer {
            device: device.clone(),
            pipeline,
            layout,
            max_buffer: device.limits().max_buffer_size,
            sent: Mutex::new(None),
            upload: Mutex::new(None),
            working: Arc::new(AtomicU64::new(0)),
            workers: AtomicU64::new(0),
            failed: AtomicU64::new(0),
            ran_out: Arc::new(AtomicBool::new(false)),
            #[cfg(test)]
            test: TestHooks::default(),
        }
    }

    /// The shape that paints `kept` placed for `cam` in `rect`: until `kept` is on the GPU, the
    /// mesh sent before it stands in, placed from its own camera, while a worker sends `kept`
    /// (taken by the frame after it is written). `None` for the CPU to place `kept`: it doesn't
    /// fit the device, its ground points don't match its vertices, it couldn't be sent, or nothing
    /// is on the GPU yet.
    pub(crate) fn shape(self: &Arc<Self>, ctx: &egui::Context, kept: ToPlace<'_>, rect: Rect, cam: &Camera) -> Option<Placed> {
        let n = kept.mesh.vertices.len();
        if self.failed.load(Ordering::Relaxed) == kept.id
            || !fits(self.max_buffer, kept.mesh)
            || kept.ground.len() != n
            || kept.up.len() != n
        {
            // Left to the CPU: what the GPU holds or is being sent isn't drawn again.
            self.release();
            return None;
        }
        self.land();
        // Just found to have failed: no worker tries it again.
        if self.failed.load(Ordering::Relaxed) == kept.id {
            self.release();
            return None;
        }
        let on_gpu = lock(&self.sent).clone();
        if on_gpu.as_ref().is_none_or(|s| s.id != kept.id) {
            self.send_off_frame(ctx, &kept);
            if self.failed.load(Ordering::Relaxed) == kept.id {
                self.release();
                return None;
            }
        }
        let s = on_gpu?;
        let current = s.id == kept.id;
        let callback = PlaceCallback { pipeline: self.pipeline.clone(), placement: Placement::of(&s.cam, rect, cam), sent: s, rect };
        let shape = egui::Shape::Callback(egui_wgpu::Callback::new_paint_callback(rect, callback));
        Some(if current { Placed::Kept(shape) } else { Placed::StandingIn(shape) })
    }

    /// Takes the mesh a worker has sent: it goes on the GPU, the one before it let go. One that
    /// couldn't be sent (or whose worker panicked) is left to the CPU.
    fn land(&self) {
        let landed = {
            let mut upload = lock(&self.upload);
            let Some(u) = upload.as_ref() else { return };
            let landed = match u.rx.try_recv() {
                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                Ok(Some(s)) => Some(s),
                Ok(None) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.failed.store(u.id, Ordering::Relaxed);
                    None
                }
            };
            *upload = None;
            landed
        };
        if let Some(s) = landed {
            *lock(&self.sent) = Some(Arc::new(s));
        }
    }

    /// Starts sending `kept` on a worker, unless it is being sent already; one being sent for an
    /// older mesh is stopped. One worker runs at a time: until a stopped one has returned, `kept`
    /// waits, and a frame asked for at its end starts the mesh kept then. With no thread, `kept`
    /// is left to the CPU (`failed`).
    fn send_off_frame(&self, ctx: &egui::Context, kept: &ToPlace<'_>) {
        let mut upload = lock(&self.upload);
        if upload.as_ref().is_some_and(|u| u.id == kept.id) {
            return;
        }
        // A superseded one stops at its next look and sends nothing.
        *upload = None;
        let worker = self.workers.fetch_add(1, Ordering::Relaxed) + 1;
        if self.working.compare_exchange(0, worker, Ordering::AcqRel, Ordering::Acquire).is_err() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let id = kept.id;
        let job = Job { id, cam: kept.cam, mesh: Arc::clone(kept.mesh), ground: Arc::clone(kept.ground), up: Arc::clone(kept.up) };
        let (device, layout, flag, out_of_memory) =
            (self.device.clone(), self.layout.clone(), Arc::clone(&stop), Arc::clone(&self.ran_out));
        let ended = Ended {
            working: Arc::clone(&self.working),
            worker,
            ctx: ctx.clone(),
            #[cfg(test)]
            ended: Arc::clone(&self.test.ended),
        };
        #[cfg(test)]
        let (hold, linger, pause, run_out, stopped) = (
            Arc::clone(&self.test.hold),
            Arc::clone(&self.test.linger),
            Arc::clone(&self.test.pause),
            Arc::clone(&self.test.run_out),
            Arc::clone(&self.test.stopped),
        );
        #[cfg(test)]
        self.test.started.fetch_add(1, Ordering::Relaxed);
        let spawned = std::thread::Builder::new().name("rustgis-tilt-upload".into()).spawn(move || {
            let ended = ended;
            let job = job;
            #[cfg(test)]
            while hold.load(Ordering::Relaxed) && !flag.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(1)); // test-wait: a test holds the upload until it has kept a newer mesh.
            }
            #[cfg(test)]
            while linger.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(1)); // test-wait: a test keeps a stopped upload's worker running.
            }
            let sent = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                // Running out of memory is caught here rather than by the device's handler, which
                // would take the whole map off the card for it; the CPU places this mesh instead.
                let scope = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
                let made = send(&device, &layout, &job, &flag);
                let ran_out = ready(scope.pop()).flatten().is_some();
                #[cfg(test)]
                let ran_out = ran_out || run_out.load(Ordering::Relaxed);
                if ran_out {
                    out_of_memory.store(true, Ordering::SeqCst);
                }
                made.filter(|_| !ran_out)
            }));
            // Let go of the kept mesh before answering or letting `ended` ask for the next frame,
            // so a woken frame that falls back to the CPU can move a pending screen shift in place.
            drop(job);
            // Superseded (or the placer let go): what it made goes with it, nobody waits for it.
            if flag.load(Ordering::Relaxed) {
                #[cfg(test)]
                stopped.fetch_add(1, Ordering::Relaxed);
                return;
            }
            // Its GPU work is done: the next may start before this one is taken.
            ended.free();
            #[cfg(test)]
            while pause.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(1)); // test-wait: a test holds a worker that has said it is done.
            }
            // Without an answer (a panic) `land` finds the channel closed, before `ended` asks for
            // the frame that looks.
            if let Ok(sent) = sent {
                let _ = tx.send(sent);
            }
            drop(tx);
        });
        match spawned {
            Ok(_) => *upload = Some(Upload { id, stop, rx }),
            // The closure, `ended` with it, is dropped: this worker's turn is over.
            Err(_) => self.failed.store(id, Ordering::Relaxed),
        }
    }

    /// Has the workers report running out of memory to `ran_out`, which outlives this placer.
    pub(crate) fn reporting_ran_out_to(mut self, ran_out: Arc<AtomicBool>) -> Self {
        self.ran_out = ran_out;
        self
    }

    /// Lets go of the mesh on the GPU and stops the one being sent (no longer kept, or the map
    /// no longer tilts).
    pub(crate) fn release(&self) {
        *lock(&self.upload) = None;
        *lock(&self.sent) = None;
    }
}

/// Whether `mesh` fits a device whose buffers take `max_buffer` bytes: its vertices and indices
/// each within one buffer, and the index count a draw's.
fn fits(max_buffer: u64, mesh: &Mesh) -> bool {
    let bytes = |n: usize, each: usize| n.checked_mul(each).and_then(|b| u64::try_from(b).ok()).is_some_and(|b| b <= max_buffer);
    !mesh.indices.is_empty()
        && bytes(mesh.vertices.len(), std::mem::size_of::<PlaceVertex>())
        && bytes(mesh.indices.len(), 4)
        && u32::try_from(mesh.indices.len()).is_ok()
}

/// Sends a kept mesh to the GPU (on a worker): written straight into the buffers' mapped
/// memory, no copy kept on the CPU. `None` when a buffer couldn't be made (in an error scope, for
/// the caller to read) or `stop` was set first; it looks every [`STOP_EVERY_VERTICES`] vertices.
fn send(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, job: &Job, stop: &AtomicBool) -> Option<Sent> {
    let Job { id, cam, mesh, ground, up } = job;
    let (id, cam) = (*id, *cam);
    if ground.len() != mesh.vertices.len() || up.len() != mesh.vertices.len() || stop.load(Ordering::Relaxed) {
        return None;
    }
    let mapped = |label, size: usize, usage| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: (size as u64).next_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT).max(wgpu::COPY_BUFFER_ALIGNMENT),
            usage,
            mapped_at_creation: true,
        })
    };
    let vertices = mapped("tilt_place_vertices", mesh.vertices.len() * std::mem::size_of::<PlaceVertex>(), wgpu::BufferUsages::VERTEX);
    {
        let mut range = vertices.get_mapped_range_mut(..).ok()?;
        // Mapped memory may be write-combined: written in order, never read.
        let (out, _) = range.slice(..).into_chunks::<16>();
        for (i, (slot, ((v, g), u))) in out.into_iter().zip(mesh.vertices.iter().zip(ground.iter()).zip(up.iter())).enumerate() {
            if i.is_multiple_of(STOP_EVERY_VERTICES) && stop.load(Ordering::Relaxed) {
                return None;
            }
            slot.write(bytemuck::cast(PlaceVertex { ground: *g, up: *u, color: color_bytes(v) }));
        }
    }
    vertices.unmap();
    if stop.load(Ordering::Relaxed) {
        return None;
    }
    let indices = mapped("tilt_place_indices", mesh.indices.len() * 4, wgpu::BufferUsages::INDEX);
    {
        let mut range = indices.get_mapped_range_mut(..).ok()?;
        let bytes: &[u8] = bytemuck::cast_slice(&mesh.indices);
        range.slice(..bytes.len()).copy_from_slice(bytes);
    }
    indices.unmap();
    let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("tilt_place_uniforms"),
        size: 64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("tilt_place"),
        layout,
        entries: &[wgpu::BindGroupEntry { binding: 0, resource: uniforms.as_entire_binding() }],
    });
    Some(Sent {
        id,
        cam,
        vertices,
        indices,
        count: u32::try_from(mesh.indices.len()).ok()?,
        uniforms,
        bind,
        #[cfg(test)]
        thread: std::thread::current().id(),
    })
}

/// What `f` gives when it is ready at once, as wgpu's error scopes are off the web.
fn ready<T>(f: impl std::future::Future<Output = T>) -> Option<T> {
    let mut f = std::pin::pin!(f);
    match f.as_mut().poll(&mut std::task::Context::from_waker(std::task::Waker::noop())) {
        std::task::Poll::Ready(v) => Some(v),
        std::task::Poll::Pending => None,
    }
}

/// egui's colour bytes of a vertex.
fn color_bytes(v: &Vertex) -> [u8; 4] {
    v.color.to_array()
}

/// egui-wgpu's blending (premultiplied colour), so what is placed blends as egui's own mesh.
const EGUI_BLEND: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
        operation: wgpu::BlendOperation::Add,
    },
    alpha: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::OneMinusDstAlpha,
        dst_factor: wgpu::BlendFactor::One,
        operation: wgpu::BlendOperation::Add,
    },
};

/// Paints a mesh on the GPU placed for this frame's camera inside egui's render pass.
struct PlaceCallback {
    pipeline: wgpu::RenderPipeline,
    sent: Arc<Sent>,
    placement: Placement,
    rect: Rect,
}

impl CallbackTrait for PlaceCallback {
    fn prepare(
        &self,
        _device: &wgpu::Device,
        queue: &wgpu::Queue,
        screen: &egui_wgpu::ScreenDescriptor,
        _egui_encoder: &mut wgpu::CommandEncoder,
        _resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        // The viewport egui-wgpu sets for this callback, rounded to whole pixels as it does.
        let info = egui::PaintCallbackInfo {
            viewport: self.rect,
            clip_rect: self.rect,
            pixels_per_point: screen.pixels_per_point,
            screen_size_px: screen.size_in_pixels,
        };
        let vp = info.viewport_in_pixels();
        let viewport = [f64::from(vp.left_px), f64::from(vp.top_px), f64::from(vp.width_px), f64::from(vp.height_px)];
        let m = self.placement.clip(self.rect, viewport, f64::from(screen.pixels_per_point));
        queue.write_buffer(&self.sent.uniforms, 0, bytemuck::cast_slice(&m));
        Vec::new()
    }

    fn paint(&self, _info: egui::PaintCallbackInfo, rp: &mut wgpu::RenderPass<'static>, _resources: &CallbackResources) {
        let s = &self.sent;
        rp.set_pipeline(&self.pipeline);
        rp.set_bind_group(0, &s.bind, &[]);
        rp.set_vertex_buffer(0, s.vertices.slice(..));
        rp.set_index_buffer(s.indices.slice(..), wgpu::IndexFormat::Uint32);
        rp.draw_indexed(0..s.count, 0, 0..1);
    }
}

/// Tests: the shape of `kept` once a worker has sent it, frames asked for until then; `None` when
/// it is left to the CPU.
#[cfg(test)]
impl Placer {
    pub(crate) fn shape_once_sent<'a>(
        self: &Arc<Self>,
        ctx: &egui::Context,
        kept: impl Fn() -> ToPlace<'a>,
        rect: Rect,
        cam: &Camera,
    ) -> Option<egui::Shape> {
        let id = kept().id;
        for _ in 0..10_000 {
            if let Some(Placed::Kept(shape)) = self.shape(ctx, kept(), rect, cam) {
                return Some(shape);
            }
            if self.failed.load(Ordering::Relaxed) == id {
                return None;
            }
            std::thread::sleep(std::time::Duration::from_millis(2)); // test-wait: the worker writing the mesh has no signal a test can wait on.
        }
        None
    }

    pub(crate) fn on_gpu(&self) -> Option<u64> {
        lock(&self.sent).as_ref().map(|s| s.id)
    }

    /// Holds the uploads started from now on before they write (`true`), until let go (`false`).
    pub(crate) fn hold_uploads(&self, on: bool) {
        self.test.hold.store(on, Ordering::Relaxed);
    }

    /// Tells the upload worker to treat the card as out of memory (`true`), leaving the mesh to
    /// the CPU.
    pub(crate) fn fail_uploads(&self, on: bool) {
        self.test.run_out.store(on, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render_state() -> Option<RenderState> {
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

    /// A triangle's mesh, ground points and heights.
    fn triangle() -> (Arc<Mesh>, Arc<Vec<[f32; 2]>>, Arc<Vec<f32>>) {
        let mut mesh = Mesh::default();
        for (x, y) in [(0.0, 0.0), (10.0, 0.0), (0.0, 10.0)] {
            mesh.colored_vertex(egui::pos2(x, y), egui::Color32::RED);
        }
        mesh.add_triangle(0, 1, 2);
        (Arc::new(mesh), Arc::new(vec![[0.0, 0.0], [10.0, 0.0], [0.0, 10.0]]), Arc::new(vec![0.0; 3]))
    }

    fn rect() -> Rect {
        Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(100.0, 100.0))
    }

    #[test]
    fn a_mesh_past_the_devices_buffer_size_is_left_to_the_cpu() {
        let Some(rs) = render_state() else { return };
        let mut placer = Placer::new(&rs);
        let (mesh, ground, up) = triangle();
        let cam = Camera::world();
        let ctx = egui::Context::default();
        let kept = || ToPlace { id: 1, mesh: &mesh, ground: &ground, up: &up, cam };
        let placer_now = Arc::new(Placer::new(&rs));
        assert!(placer_now.shape_once_sent(&ctx, kept, rect(), &cam).is_some(), "it fits");
        // Its 48 bytes of vertices past a 32-byte buffer.
        placer.max_buffer = 32;
        assert!(Arc::new(placer).shape(&ctx, kept(), rect(), &cam).is_none(), "left to the CPU");
        // Ground points that don't match its vertices (it shouldn't happen): left to the CPU too.
        let short = Arc::new(vec![[0.0, 0.0]]);
        assert!(placer_now.shape(&ctx, ToPlace { ground: &short, ..kept() }, rect(), &cam).is_none());
        // One the card had no room for is left to the CPU; the next mesh kept is tried again.
        placer_now.failed.store(1, Ordering::Relaxed);
        assert!(placer_now.shape(&ctx, kept(), rect(), &cam).is_none());
        assert!(placer_now.shape_once_sent(&ctx, || ToPlace { id: 2, ..kept() }, rect(), &cam).is_some());
    }

    /// A kept mesh is written to the GPU on a worker, not in the frame: the frame it is kept in
    /// starts the upload and paints the mesh sent before it, placed from its own camera, and a
    /// later frame takes the new one once it is written.
    #[test]
    fn a_kept_mesh_is_sent_off_the_frame_and_the_last_stands_in_meanwhile() {
        let Some(rs) = render_state() else { return };
        let placer = Arc::new(Placer::new(&rs));
        let (mesh, ground, up) = triangle();
        let cam = Camera::world();
        let ctx = egui::Context::default();
        let kept = |id| ToPlace { id, mesh: &mesh, ground: &ground, up: &up, cam };
        // Nothing on the GPU yet: the CPU places the first, while a worker sends it.
        assert!(placer.shape(&ctx, kept(1), rect(), &cam).is_none());
        assert!(placer.shape_once_sent(&ctx, || kept(1), rect(), &cam).is_some());
        let made_on = lock(&placer.sent).as_ref().map(|s| s.thread);
        assert!(made_on.is_some_and(|t| t != std::thread::current().id()), "written on a worker");
        // The next stands in from the last while it is sent.
        placer.test.hold.store(true, Ordering::Relaxed);
        let placed = placer.shape(&ctx, kept(2), rect(), &cam);
        assert!(matches!(placed, Some(Placed::StandingIn(_))) && placer.on_gpu() == Some(1), "the last stands in");
        placer.test.hold.store(false, Ordering::Relaxed);
        assert!(placer.shape_once_sent(&ctx, || kept(2), rect(), &cam).is_some());
        assert_eq!(placer.on_gpu(), Some(2));
    }

    /// A mesh superseded while it is being sent stops, and only the newer one goes on the GPU.
    #[test]
    fn a_superseded_upload_is_dropped() {
        let Some(rs) = render_state() else { return };
        let placer = Arc::new(Placer::new(&rs));
        let (mesh, ground, up) = triangle();
        let cam = Camera::world();
        let ctx = egui::Context::default();
        let kept = |id| ToPlace { id, mesh: &mesh, ground: &ground, up: &up, cam };
        placer.test.hold.store(true, Ordering::Relaxed);
        assert!(placer.shape(&ctx, kept(1), rect(), &cam).is_none());
        let first = lock(&placer.upload).as_ref().map(|u| Arc::clone(&u.stop)).expect("being sent");
        assert!(placer.shape(&ctx, kept(2), rect(), &cam).is_none());
        assert!(first.load(Ordering::Relaxed), "the older one was told to stop");
        placer.test.hold.store(false, Ordering::Relaxed);
        assert!(placer.shape_once_sent(&ctx, || kept(2), rect(), &cam).is_some());
        assert_eq!(placer.on_gpu(), Some(2));
        for _ in 0..5_000 {
            if placer.test.stopped.load(Ordering::Relaxed) == 1 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2)); // test-wait: the stopped worker ends on its own; nothing signals it.
        }
        assert_eq!(placer.test.stopped.load(Ordering::Relaxed), 1, "it sent nothing");
        // Let go (the map no longer tilts), the one being sent stops too.
        placer.test.hold.store(true, Ordering::Relaxed);
        assert!(matches!(placer.shape(&ctx, kept(3), rect(), &cam), Some(Placed::StandingIn(_))));
        let third = lock(&placer.upload).as_ref().map(|u| Arc::clone(&u.stop)).expect("being sent");
        placer.release();
        assert!(third.load(Ordering::Relaxed) && placer.on_gpu().is_none());
    }

    /// One upload's worker runs at a time: a newer mesh kept while a stopped one's worker still
    /// runs waits for it to return, then is sent.
    #[test]
    fn a_newer_upload_waits_for_the_stopped_one_to_return() {
        let Some(rs) = render_state() else { return };
        let placer = Arc::new(Placer::new(&rs));
        let (mesh, ground, up) = triangle();
        let cam = Camera::world();
        let ctx = egui::Context::default();
        let kept = |id| ToPlace { id, mesh: &mesh, ground: &ground, up: &up, cam };
        placer.test.linger.store(true, Ordering::Relaxed);
        assert!(placer.shape(&ctx, kept(1), rect(), &cam).is_none());
        let first = lock(&placer.upload).as_ref().map(|u| Arc::clone(&u.stop)).expect("being sent");
        for _ in 0..3 {
            assert!(placer.shape(&ctx, kept(2), rect(), &cam).is_none());
            assert!(first.load(Ordering::Relaxed) && lock(&placer.upload).is_none(), "the next waits");
        }
        assert_eq!(placer.test.started.load(Ordering::Relaxed), 1);
        placer.test.linger.store(false, Ordering::Relaxed);
        assert!(placer.shape_once_sent(&ctx, || kept(2), rect(), &cam).is_some());
        assert_eq!((placer.on_gpu(), placer.test.started.load(Ordering::Relaxed)), (Some(2), 2));
    }

    /// A worker superseded after it said it was done can't end the turn of the one started after
    /// it: a third mesh still waits for that one to return.
    #[test]
    fn a_superseded_worker_ending_doesnt_free_the_newer_ones_turn() {
        let Some(rs) = render_state() else { return };
        let placer = Arc::new(Placer::new(&rs));
        let (mesh, ground, up) = triangle();
        let cam = Camera::world();
        let ctx = egui::Context::default();
        let kept = |id| ToPlace { id, mesh: &mesh, ground: &ground, up: &up, cam };
        let ended = |n| {
            for _ in 0..5_000 {
                if placer.test.ended.load(Ordering::Relaxed) == n {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(2)); // test-wait: a worker ends on its own; nothing signals it.
            }
            assert_eq!(placer.test.ended.load(Ordering::Relaxed), n);
        };
        // The first says it is done, then is held before it hands over what it sent.
        placer.test.pause.store(true, Ordering::Relaxed);
        assert!(placer.shape(&ctx, kept(1), rect(), &cam).is_none());
        for _ in 0..5_000 {
            if placer.working.load(Ordering::Relaxed) == 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2)); // test-wait: the worker frees its turn on its own; nothing signals it.
        }
        // A second starts and stays running; then the first ends.
        placer.test.linger.store(true, Ordering::Relaxed);
        assert!(placer.shape(&ctx, kept(2), rect(), &cam).is_none());
        assert_eq!(placer.test.started.load(Ordering::Relaxed), 2);
        placer.test.pause.store(false, Ordering::Relaxed);
        ended(1);
        // The second's turn holds: a third waits for it.
        for _ in 0..3 {
            assert!(placer.shape(&ctx, kept(3), rect(), &cam).is_none());
        }
        assert_eq!(placer.test.started.load(Ordering::Relaxed), 2, "the third waits");
        placer.test.linger.store(false, Ordering::Relaxed);
        assert!(placer.shape_once_sent(&ctx, || kept(3), rect(), &cam).is_some());
        assert_eq!((placer.on_gpu(), placer.test.started.load(Ordering::Relaxed)), (Some(3), 3));
    }

    /// The card running out of memory while a worker sends the mesh is caught there: that mesh
    /// is left to the CPU, and the next one kept is tried on the GPU again.
    #[test]
    fn running_out_of_memory_on_the_worker_leaves_the_mesh_to_the_cpu() {
        let Some(rs) = render_state() else { return };
        let placer = Arc::new(Placer::new(&rs));
        let (mesh, ground, up) = triangle();
        let cam = Camera::world();
        let ctx = egui::Context::default();
        let kept = |id| ToPlace { id, mesh: &mesh, ground: &ground, up: &up, cam };
        placer.test.run_out.store(true, Ordering::Relaxed);
        assert!(placer.shape_once_sent(&ctx, || kept(1), rect(), &cam).is_none());
        assert_eq!(placer.failed.load(Ordering::Relaxed), 1);
        assert_eq!(placer.test.started.load(Ordering::Relaxed), 1, "the frame that found it failed started no other");
        assert!(placer.shape(&ctx, kept(1), rect(), &cam).is_none(), "still the CPU's");
        assert_eq!(placer.test.started.load(Ordering::Relaxed), 1);
        placer.test.run_out.store(false, Ordering::Relaxed);
        assert!(placer.shape_once_sent(&ctx, || kept(2), rect(), &cam).is_some());
    }
}
