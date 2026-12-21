//! A kept extrusion mesh placed for the moving tilted map's camera (see `tilt_drape::Extruded`).
//! Each vertex keeps its ground point and height from the camera the mesh was built for; placing
//! it for another camera is one affine map of the ground and one perspective, the same for every
//! vertex ([`Placement`]). On the CPU that loop held the window for 100–200 ms a frame on a city's
//! buildings (8.7 million vertices). With egui's wgpu render state the mesh goes to the GPU once
//! and each frame sends only the matrix ([`Placer`]); a frame without one, or with a mesh past the
//! device's buffer size, places it on the CPU as before.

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

/// The pipeline that places a kept mesh, and the mesh it last sent to the GPU.
pub(crate) struct Placer {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    max_buffer: u64,
    /// The mesh on the GPU, named by its `id`; let go with [`Placer::release`].
    sent: Mutex<Option<Sent>>,
    /// The mesh that couldn't be sent (the card ran out of memory), by its `id` (0: none): the CPU
    /// places that one, and the next mesh kept is tried on the GPU again, so one failed send
    /// doesn't leave the card unused for the session.
    failed: std::sync::atomic::AtomicU64,
}

struct Sent {
    id: u64,
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    count: u32,
    uniforms: wgpu::Buffer,
    bind: wgpu::BindGroup,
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
        Placer { pipeline, layout, max_buffer: device.limits().max_buffer_size, sent: Mutex::new(None), failed: Default::default() }
    }

    /// Whether `mesh` fits the device: its vertices and indices each within one buffer, and the
    /// index count a draw's.
    fn fits(&self, mesh: &Mesh) -> bool {
        let bytes = |n: usize, each: usize| n.checked_mul(each).and_then(|b| u64::try_from(b).ok()).is_some_and(|b| b <= self.max_buffer);
        !mesh.indices.is_empty()
            && bytes(mesh.vertices.len(), std::mem::size_of::<PlaceVertex>())
            && bytes(mesh.indices.len(), 4)
            && u32::try_from(mesh.indices.len()).is_ok()
    }

    /// The shape that paints `kept` placed for `cam` in `rect`, at `ppp`: `None` when it doesn't
    /// fit the device or its ground points don't match its vertices, for the CPU to place.
    pub(crate) fn shape(self: &Arc<Self>, ctx: &egui::Context, kept: ToPlace<'_>, rect: Rect, cam: &Camera) -> Option<egui::Shape> {
        let n = kept.mesh.vertices.len();
        if self.failed.load(std::sync::atomic::Ordering::Relaxed) == kept.id
            || !self.fits(kept.mesh)
            || kept.ground.len() != n
            || kept.up.len() != n
        {
            return None;
        }
        let callback = PlaceCallback {
            placer: Arc::clone(self),
            id: kept.id,
            mesh: Arc::clone(kept.mesh),
            ground: Arc::clone(kept.ground),
            up: Arc::clone(kept.up),
            placement: Placement::of(&kept.cam, rect, cam),
            rect,
            ctx: ctx.clone(),
        };
        Some(egui::Shape::Callback(egui_wgpu::Callback::new_paint_callback(rect, callback)))
    }

    /// Lets go of the mesh on the GPU (no longer kept, or the map no longer tilts).
    pub(crate) fn release(&self) {
        *self.sent.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    /// Sends the kept mesh to the GPU, once while it is kept: written straight into the buffers'
    /// mapped memory, no copy kept on the CPU. `None` when a buffer couldn't be made (the device's
    /// error handler was told).
    fn send(&self, device: &wgpu::Device, id: u64, mesh: &Mesh, ground: &[[f32; 2]], up: &[f32]) -> Option<Sent> {
        if ground.len() != mesh.vertices.len() || up.len() != mesh.vertices.len() || !self.fits(mesh) {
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
            for (slot, ((v, g), u)) in out.into_iter().zip(mesh.vertices.iter().zip(ground).zip(up)) {
                slot.write(bytemuck::cast(PlaceVertex { ground: *g, up: *u, color: color_bytes(v) }));
            }
        }
        vertices.unmap();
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
            layout: &self.layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: uniforms.as_entire_binding() }],
        });
        Some(Sent { id, vertices, indices, count: u32::try_from(mesh.indices.len()).ok()?, uniforms, bind })
    }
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

/// Paints a kept mesh placed for this frame's camera inside egui's render pass.
struct PlaceCallback {
    placer: Arc<Placer>,
    id: u64,
    mesh: Arc<Mesh>,
    ground: Arc<Vec<[f32; 2]>>,
    up: Arc<Vec<f32>>,
    placement: Placement,
    rect: Rect,
    /// Asked for the next frame when the mesh couldn't be sent, which places it on the CPU.
    ctx: egui::Context,
}

impl CallbackTrait for PlaceCallback {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        screen: &egui_wgpu::ScreenDescriptor,
        _egui_encoder: &mut wgpu::CommandEncoder,
        _resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let mut sent = self.placer.sent.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if sent.as_ref().is_none_or(|s| s.id != self.id) {
            *sent = None;
            // Running out of memory is caught here rather than by the device's handler, which
            // would take the whole map off the card for it; this frame paints without the
            // placed mesh, and the next places it on the CPU.
            let scope = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
            let made = self.placer.send(device, self.id, &self.mesh, &self.ground, &self.up);
            let ran_out = ready(scope.pop()).flatten().is_some();
            if ran_out || made.is_none() {
                self.placer.failed.store(self.id, std::sync::atomic::Ordering::Relaxed);
                self.ctx.request_repaint();
            } else {
                *sent = made;
            }
        }
        if let Some(s) = sent.as_ref() {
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
            queue.write_buffer(&s.uniforms, 0, bytemuck::cast_slice(&m));
        }
        Vec::new()
    }

    fn paint(&self, _info: egui::PaintCallbackInfo, rp: &mut wgpu::RenderPass<'static>, _resources: &CallbackResources) {
        let sent = self.placer.sent.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(s) = sent.as_ref().filter(|s| s.id == self.id) {
            rp.set_pipeline(&self.placer.pipeline);
            rp.set_bind_group(0, &s.bind, &[]);
            rp.set_vertex_buffer(0, s.vertices.slice(..));
            rp.set_index_buffer(s.indices.slice(..), wgpu::IndexFormat::Uint32);
            rp.draw_indexed(0..s.count, 0, 0..1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mesh_past_the_devices_buffer_size_is_left_to_the_cpu() {
        let setup = egui_wgpu::WgpuSetup::CreateNew(egui_wgpu::WgpuSetupCreateNew::without_display_handle());
        let instance = pollster::block_on(setup.new_instance());
        let Ok(rs) = pollster::block_on(egui_wgpu::RenderState::create(
            &egui_wgpu::WgpuConfiguration { wgpu_setup: setup, ..Default::default() },
            &instance,
            None,
            egui_wgpu::RendererOptions::PREDICTABLE,
        )) else {
            return;
        };
        let mut placer = Placer::new(&rs);
        let mut mesh = Mesh::default();
        for (x, y) in [(0.0, 0.0), (10.0, 0.0), (0.0, 10.0)] {
            mesh.colored_vertex(egui::pos2(x, y), egui::Color32::RED);
        }
        mesh.add_triangle(0, 1, 2);
        let (mesh, ground, up) = (Arc::new(mesh), Arc::new(vec![[0.0, 0.0], [10.0, 0.0], [0.0, 10.0]]), Arc::new(vec![0.0; 3]));
        let cam = Camera::world();
        let rect = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(100.0, 100.0));
        let ctx = egui::Context::default();
        let kept = || ToPlace { id: 1, mesh: &mesh, ground: &ground, up: &up, cam };
        let placer_now = Arc::new(Placer::new(&rs));
        assert!(placer_now.shape(&ctx, kept(), rect, &cam).is_some(), "it fits");
        // Its 48 bytes of vertices past a 32-byte buffer.
        placer.max_buffer = 32;
        assert!(Arc::new(placer).shape(&ctx, kept(), rect, &cam).is_none(), "left to the CPU");
        // Ground points that don't match its vertices (it shouldn't happen): left to the CPU too.
        let short = Arc::new(vec![[0.0, 0.0]]);
        assert!(placer_now.shape(&ctx, ToPlace { ground: &short, ..kept() }, rect, &cam).is_none());
        // One the card had no room for is left to the CPU; the next mesh kept is tried again.
        placer_now.failed.store(1, std::sync::atomic::Ordering::Relaxed);
        assert!(placer_now.shape(&ctx, kept(), rect, &cam).is_none());
        assert!(placer_now.shape(&ctx, ToPlace { id: 2, ..kept() }, rect, &cam).is_some());
    }
}
