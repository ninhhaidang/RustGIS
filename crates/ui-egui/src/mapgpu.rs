//! The GPU map backend: plays a [`rustgis_engine::render::gpu_scene::GpuScene`] inside egui's
//! wgpu render pass (the pattern SpatialOS ships as `VectorCallback`). This module starts
//! with the pure camera/marker math; pipelines and the paint callback land next.
//!
//! `view_proj` maps origin-relative map-unit vertices to clip space and is golden-tested
//! against `Camera::to_screen` — the CPU path's own transform — to 1/100 px.

use rustgis_engine::map::Camera;

/// Clip-space transform for one draw command: vertices are f32 offsets from the command's
/// `origin` (map units), so the f64 `(origin - center)` subtraction happens on the CPU where
/// the precision still is; a vertex's third coordinate is its height above the ground (map
/// units). Matches `Camera::to_screen` for a flat, turned or tilted camera: the ground offsets
/// `(u, v)` from the centre (logical px, turned to the bearing) and the height `up` go to
/// `x = 2u/w`, `y = -2(v cos p - up sin p)/h` over `w' = 1 - (v sin p + up cos p)/d`, where `p`
/// is the pitch and `d` the eye's distance from the centre (`Camera::project_raised`). `w'` is
/// a point's depth (1 at the centre); clip z is `w' - NEAR`, so the near plane cuts what is
/// behind the eye as `Camera::try_to_screen` leaves it out.
pub(crate) fn view_proj(cam: &Camera, w: f64, h: f64, origin: [f64; 2]) -> [[f32; 4]; 4] {
    let a = 1.0 / cam.res;
    let (sb, cb) = if cam.bearing.is_finite() { cam.bearing.to_radians().sin_cos() } else { (0.0, 1.0) };
    let (dx, dy) = (origin[0] - cam.center.x, origin[1] - cam.center.y);
    // Ground offsets and height as linear forms over (x, y, up, 1).
    let u = [a * cb, -a * sb, 0.0, a * (cb * dx - sb * dy)];
    let v = [-a * sb, -a * cb, 0.0, -a * (sb * dx + cb * dy)];
    let up = [0.0, 0.0, a, 0.0];
    let pitch = rustgis_engine::map::camera::normalize_pitch(cam.pitch);
    let (sp, cp, inv_d) = if pitch == 0.0 {
        (0.0, 1.0, 0.0)
    } else {
        let (s, c) = pitch.to_radians().sin_cos();
        (s, c, 2.0 * rustgis_engine::map::camera::TAN_HALF_FOV / h.max(1e-9))
    };
    let row = |f: &dyn Fn(usize) -> f64| -> [f64; 4] { std::array::from_fn(f) };
    let x = row(&|i| 2.0 / w.max(1e-9) * u[i]);
    let y = row(&|i| -2.0 / h * (cp * v[i] - sp * up[i]));
    let depth = row(&|i| if i == 3 { 1.0 } else { 0.0 } - inv_d * (sp * v[i] + cp * up[i]));
    let z = row(&|i| depth[i] - if i == 3 { NEAR_DEPTH } else { 0.0 });
    // Column-major, as WGSL's mat4x4f.
    std::array::from_fn(|col| [x[col] as f32, y[col] as f32, z[col] as f32, depth[col] as f32])
}

/// The nearest depth drawn (a fraction of the eye's distance from the centre), as
/// `Camera::try_to_screen` leaves out what is nearer.
const NEAR_DEPTH: f64 = rustgis_engine::map::camera::NEAR;

/// Host-side mirror of the marker vertex shader's displacement: a unit-space template point
/// becomes a pixel offset, then a clip offset. Templates are defined y-down (screen), clip y
/// is up — hence the negated y. Test-only: the shader is the production side of the mirror.
#[cfg(test)]
pub(crate) fn marker_displace(template: [f32; 2], radius_px: f32, viewport_px: [f32; 2]) -> [f32; 2] {
    [template[0] * radius_px * 2.0 / viewport_px[0], -template[1] * radius_px * 2.0 / viewport_px[1]]
}

// ---- wgpu playback of a GpuScene (the SpatialOS `VectorCallback` pattern) ----

use std::sync::Arc;

use egui_wgpu::{CallbackResources, CallbackTrait, RenderState, wgpu};

use rustgis_engine::render::gpu_scene::{self, CmdClip, DrawCmd, GpuScene, MeshTile, SceneTilt, TileMeshVertex, TileQuad};
use rustgis_engine::render::rustgis_tiles::cache::Payload;
use rustgis_engine::render::tile_mesh::{MAX_PATTERNS, PatternSheet, TileMesh};

/// Vertices per marker shape slot in the template bank (the circle's 24 fan triangles fill it
/// exactly; smaller shapes pad with centre points — zero-area triangles are discarded).
const TEMPLATE_VERTS: usize = 72;
const SHAPES: usize = 5;

/// The five marker templates as triangle-fan lists (unit space, y-down like the CPU path's
/// tiny-skia marker shapes at `render::lib.rs` `Ctx::marker`).
fn marker_templates() -> [[f32; 4]; TEMPLATE_VERTS * SHAPES] {
    let mut out = [[0.0; 4]; TEMPLATE_VERTS * SHAPES];
    // Writes one shape's triangle fan (centre + consecutive outline pairs) into its slot.
    fn fan(outline: &[(f32, f32)], dst: &mut [[f32; 4]]) {
        for (i, &a) in outline.iter().enumerate() {
            let b = outline[(i + 1) % outline.len()];
            for (j, p) in [(0.0f32, 0.0f32), a, b].into_iter().enumerate() {
                if let Some(slot) = dst.get_mut(i * 3 + j) {
                    *slot = [p.0, p.1, 0.0, 0.0];
                }
            }
        }
    }
    // Circle: a 24-gon.
    let circle: Vec<(f32, f32)> = (0..24)
        .map(|i| {
            let a = i as f32 / 24.0 * std::f32::consts::TAU;
            (a.cos(), a.sin())
        })
        .collect();
    fan(&circle, &mut out[0..TEMPLATE_VERTS]);
    fan(&[(-0.9, -0.9), (0.9, -0.9), (0.9, 0.9), (-0.9, 0.9)], &mut out[TEMPLATE_VERTS..2 * TEMPLATE_VERTS]);
    fan(&[(0.0, -1.1), (1.0, 0.75), (-1.0, 0.75)], &mut out[2 * TEMPLATE_VERTS..3 * TEMPLATE_VERTS]);
    fan(&[(0.0, -1.15), (0.9, 0.0), (0.0, 1.15), (-0.9, 0.0)], &mut out[3 * TEMPLATE_VERTS..4 * TEMPLATE_VERTS]);
    let star: Vec<(f32, f32)> = (0..10)
        .map(|i| {
            let a = std::f32::consts::PI * i as f32 / 5.0 - std::f32::consts::FRAC_PI_2;
            let r = if i % 2 == 0 { 1.2 } else { 0.5 };
            (r * a.cos(), r * a.sin())
        })
        .collect();
    fan(&star, &mut out[4 * TEMPLATE_VERTS..5 * TEMPLATE_VERTS]);
    out
}

/// The stencil bit a layer tile's square sets while its mesh draws (the shadows count in the
/// bits below it, and never as far as this one).
const MESH_SQUARE_BIT: u32 = 0x80;

/// Per-draw-call uniforms (WGSL `CmdUniforms`: 160 bytes).
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct CmdUniforms {
    view_proj: [[f32; 4]; 4],
    /// The depth row of the camera the scene was drawn for: a tilted scene's band keeps to its
    /// own ground ([`CmdClip::depth`]) however the camera has moved since.
    scene_depth: [f32; 4],
    /// The fog a tilted view's ground fades into (premultiplied).
    fog: [f32; 4],
    /// `x`: map units per physical pixel (scales stroke normals), times the command's
    /// [`CmdClip::px`]; `y`: 1 for upright markers, else 0; `z`, `w`: the band's nearest and
    /// farthest depths.
    params: [f32; 4],
    /// `x`, `y`: physical pixel size of the map view (scales marker pixel offsets), over the
    /// command's [`CmdClip::px`]; `z`: 1 when
    /// tilted (fog, the reach, band clipping), else 0; `w`: the reach's depth.
    viewport: [f32; 4],
    /// Extrusions: the light's direction (map units, unit length) and how far a shadow falls per
    /// map unit of height (map units), both turned with the view as MapLibre's light is.
    light: [f32; 4],
    /// A tiled layer mesh's square, from its origin: least x and y, greatest x and y.
    square: [f32; 4],
}

impl CmdUniforms {
    fn new(cam: &Camera, logical_size: [f64; 2], ppp: f32, origin: [f64; 2], tilt: Option<&SceneTilt>, clip: CmdClip) -> Self {
        let [w, h] = logical_size;
        let scene = tilt.map_or(*cam, |t| t.camera);
        let s = view_proj(&scene, w, h, origin);
        CmdUniforms {
            view_proj: view_proj(cam, w, h, origin),
            scene_depth: [s[0][3], s[1][3], s[2][3], s[3][3]],
            fog: tilt.map_or([0.0; 4], |t| t.fog),
            params: [(cam.res / f64::from(ppp)) as f32 * clip.px, if clip.upright { 1.0 } else { 0.0 }, clip.depth[0], clip.depth[1]],
            viewport: [
                (w * f64::from(ppp)) as f32 / clip.px,
                (h * f64::from(ppp)) as f32 / clip.px,
                if rustgis_engine::map::camera::normalize_pitch(cam.pitch) != 0.0 { 1.0 } else { 0.0 },
                rustgis_engine::map::camera::FAR as f32,
            ],
            light: extrusion_light(cam),
            square: [0.0; 4],
        }
    }

    /// With a tiled layer mesh's square.
    fn in_square(self, square: Option<[f32; 4]>) -> Self {
        CmdUniforms { square: square.unwrap_or([0.0; 4]), ..self }
    }
}

/// A vector tile mesh's uniforms (WGSL `TileMeshUniforms`): the command's, how far the camera's
/// zoom is past the mesh's level and the pixels per point, the tile's square, and the images its
/// fills repeat.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct TileMeshUniforms {
    cmd: CmdUniforms,
    zoom: [f32; 4],
    square: [f32; 4],
    patterns: [PatternUniform; MAX_PATTERNS],
}

/// An image a tile's fills repeat (WGSL `PatternUniform`).
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct PatternUniform {
    rect: [f32; 4],
    phase: [f32; 4],
}

impl TileMeshUniforms {
    /// For `cam`, of a scene drawn for the resolution `made_at`.
    fn new(cam: &Camera, made_at: f64, logical_size: [f64; 2], ppp: f32, tile: &MeshTile, tilt: Option<&SceneTilt>) -> Self {
        TileMeshUniforms {
            cmd: CmdUniforms::new(cam, logical_size, ppp, tile.origin, tilt, CmdClip::ALL),
            zoom: [(camera_zoom(cam) - f32::from(tile.level)).clamp(0.0, 1.0), ppp, 0.0, 0.0],
            square: tile.clip,
            patterns: Self::patterns(cam.res, made_at, ppp, tile),
        }
    }

    /// Each image repeats from the map's origin, as the CPU path has it, so it lines up across tiles
    /// and stays put as the map moves. Where the tile's corner falls in it is worked out here: the
    /// corner is up to billions of pixels from there, past what a shader's numbers tell apart.
    ///
    /// At their own size at `made_at`, the scene's resolution, and stretched with the ground as the
    /// camera zooms from it to `res`: kept at their own size, those far from the origin would jump
    /// about on every frame of a zoom. The next scene draws them at their own size again.
    fn patterns(res: f64, made_at: f64, ppp: f32, tile: &MeshTile) -> [PatternUniform; MAX_PATTERNS] {
        let stretch = if made_at > 0.0 && (res / made_at).is_finite() { (res / made_at) as f32 } else { 1.0 };
        let mut out = [<PatternUniform as bytemuck::Zeroable>::zeroed(); MAX_PATTERNS];
        for (to, image) in out.iter_mut().zip(tile.mesh.patterns.iter().flat_map(|s| &s.images)) {
            let [x, y, w, h] = image.rect.map(|v| v as f32);
            let ratio = f64::from(image.ratio);
            let from = |map: f64, side: f32| (map / made_at * ratio).rem_euclid(f64::from(side)) as f32;
            to.rect = [x, y, w, h];
            to.phase = [from(tile.origin[0], w), from(-tile.origin[1], h), image.ratio / ppp.max(f32::MIN_POSITIVE) * stretch, 0.0];
        }
        out
    }
}

/// A camera's zoom as a style takes it (MapLibre's, for 512-pixel tiles).
fn camera_zoom(cam: &Camera) -> f32 {
    rustgis_engine::render::rustgis_tiles::template::style_zoom(cam.res)
}

/// The extrusions' light for a camera turned to its bearing (see [`CmdUniforms::light`]):
/// `render::EXTRUSION_LIGHT` is given in the view's ground frame, x right and y down.
fn extrusion_light(cam: &Camera) -> [f32; 4] {
    let (l0, l1, l2) = rustgis_engine::render::EXTRUSION_LIGHT;
    let (s, c) = if cam.bearing.is_finite() { cam.bearing.to_radians().sin_cos() } else { (0.0, 1.0) };
    // The view's frame to the map's (as `Camera::unrotate`, then y up).
    let to_map = |u: f64, v: f64| (u * c - v * s, -(u * s + v * c));
    let (lx, ly) = to_map(l0, l1);
    let len = lx.hypot(ly).max(1e-9);
    let (fx, fy) = to_map(-l0 / l2, -l1 / l2);
    [(lx / len) as f32, (ly / len) as f32, fx as f32, fy as f32]
}

/// The backdrop of a tilted view (WGSL `Backdrop`): water fading into fog toward the reach,
/// and the sky above it.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct BackdropUniforms {
    /// The view's height (logical px), the eye's distance from the centre, the pitch's cosine
    /// and sine.
    tilt: [f32; 4],
    /// Physical pixels per point, the reach's screen row (logical px), the reach's depth.
    params: [f32; 4],
    water: [f32; 4],
    fog: [f32; 4],
    sky: [f32; 4],
}

impl BackdropUniforms {
    fn new(cam: &Camera, logical_size: [f64; 2], ppp: f32, water: [f32; 4], t: &SceneTilt) -> Self {
        let h = logical_size[1];
        let pitch = rustgis_engine::map::camera::normalize_pitch(cam.pitch).to_radians();
        let d = h / 2.0 / rustgis_engine::map::camera::TAN_HALF_FOV;
        let sky_y = cam.sky_y(h).unwrap_or(0.0).max(1e-9);
        BackdropUniforms {
            tilt: [h as f32, d as f32, pitch.cos() as f32, pitch.sin() as f32],
            params: [ppp, sky_y as f32, rustgis_engine::map::camera::FAR as f32, 0.0],
            water,
            fog: t.fog,
            sky: t.sky,
        }
    }
}

/// The scene's depth buffer, for the extrusions, and its stencil, so their shadows darken each
/// pixel once however their pieces overlap.
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth24PlusStencil8;

/// Premultiplied-alpha blending, the same arithmetic tiny-skia composites with.
pub(crate) const PREMULTIPLIED_BLEND: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
        operation: wgpu::BlendOperation::Add,
    },
    alpha: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
        operation: wgpu::BlendOperation::Add,
    },
};

/// Pipelines, layouts and shared resources, created once per wgpu device. The scene draws
/// into an offscreen 4× MSAA target (anti-aliased like the CPU renderer); its resolved
/// texture is then blitted into egui's 1× pass — paint callbacks share egui's attachment and
/// must match its sample count, so the multisampling happens in our own pass.
pub(crate) struct GpuMapRenderer {
    mesh_pipeline: wgpu::RenderPipeline,
    /// A tiled layer mesh, drawn only where its square marked the stencil, and those squares.
    mesh_in_square_pipeline: wgpu::RenderPipeline,
    mesh_square_pipeline: wgpu::RenderPipeline,
    point_pipeline: wgpu::RenderPipeline,
    image_pipeline: wgpu::RenderPipeline,
    backdrop_pipeline: wgpu::RenderPipeline,
    /// Extruded features' roofs and walls (depth-tested and written), and their shadows.
    extrude_pipeline: wgpu::RenderPipeline,
    shadow_pipeline: wgpu::RenderPipeline,
    /// Raster tiles, each its own texture placed on the map.
    tile_pipeline: wgpu::RenderPipeline,
    /// Vector tile meshes, drawn where their square marked the stencil, and those squares.
    tile_mesh_pipeline: wgpu::RenderPipeline,
    tile_square_pipeline: wgpu::RenderPipeline,
    blit_pipeline: wgpu::RenderPipeline,
    cmd_layout: wgpu::BindGroupLayout,
    tile_mesh_layout: wgpu::BindGroupLayout,
    backdrop_layout: wgpu::BindGroupLayout,
    image_layout: wgpu::BindGroupLayout,
    /// A picture's opacity, beside its texture.
    opacity_layout: wgpu::BindGroupLayout,
    /// Full opacity (1.0) bind group for compositing cached offscreen layer runs.
    opaque_bind: wgpu::BindGroup,
    _opaque_buf: Owned<wgpu::Buffer>,
    blit_layout: wgpu::BindGroupLayout,
    templates: wgpu::Buffer,
    sampler: wgpu::Sampler,
    /// Each pixel a block, for tile layers set to nearest-neighbour resampling (#2804).
    nearest_sampler: wgpu::Sampler,
    /// MSAA sample count of the offscreen scene target.
    samples: u32,
    /// The tile pictures uploaded so far, kept across scenes.
    tile_textures: std::sync::Mutex<TileTextures>,
    /// The vector tile meshes uploaded so far, kept across scenes.
    tile_meshes: std::sync::Mutex<TileMeshBuffers>,
    /// The layers' meshes and markers the latest scene uploaded, for the next to share.
    layer_buffers: std::sync::Mutex<LayerBuffers>,
    /// The pictures drawn on the CPU the latest scene uploaded, for the next to share.
    pictures: std::sync::Mutex<PictureTextures>,
    /// The live raster tile layers' pictures and per-frame instances (#635).
    pub(crate) live: std::sync::Mutex<crate::tilelayer::LiveTiles>,
    /// The last frame left live tile pictures to upload: draw again.
    pub(crate) live_backlog: std::sync::atomic::AtomicBool,
}

impl GpuMapRenderer {
    /// Builds the pipelines: the scene pipelines against the offscreen `Rgba8Unorm` MSAA
    /// target, the blit pipeline against egui's own (linear, 1×) target format.
    pub(crate) fn new(rs: &RenderState) -> Self {
        let device = &rs.device;
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("mapgpu"),
            source: wgpu::ShaderSource::Wgsl(include_str!("mapgpu.wgsl").into()),
        });
        let uniform_buf = |visibility: wgpu::ShaderStages, binding: u32, size: u64| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: wgpu::BufferSize::new(size),
            },
            count: None,
        };
        let cmd_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mapgpu_cmd"),
            entries: &[
                uniform_buf(wgpu::ShaderStages::VERTEX_FRAGMENT, 0, std::mem::size_of::<CmdUniforms>() as u64),
                uniform_buf(wgpu::ShaderStages::VERTEX, 1, (TEMPLATE_VERTS * SHAPES * 16) as u64),
            ],
        });
        let tile_mesh_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mapgpu_tile_mesh"),
            entries: &[
                uniform_buf(wgpu::ShaderStages::VERTEX_FRAGMENT, 0, std::mem::size_of::<TileMeshUniforms>() as u64),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let backdrop_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mapgpu_backdrop"),
            entries: &[uniform_buf(wgpu::ShaderStages::FRAGMENT, 0, std::mem::size_of::<BackdropUniforms>() as u64)],
        });
        let image_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mapgpu_image"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let blit_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mapgpu_blit_uv"),
            entries: &[uniform_buf(wgpu::ShaderStages::VERTEX, 0, 16)],
        });
        let opacity_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mapgpu_image_opacity"),
            entries: &[uniform_buf(wgpu::ShaderStages::FRAGMENT, 1, 16)],
        });
        let templates = buffer_init(
            device,
            &wgpu::util::BufferInitDescriptor {
                label: Some("mapgpu_templates"),
                contents: bytemuck::cast_slice(&marker_templates()),
                usage: wgpu::BufferUsages::UNIFORM,
            },
        );
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("mapgpu_image"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let nearest_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("mapgpu_image_nearest"),
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });
        let pipeline = |label: &str,
                        vs: &str,
                        fs: &str,
                        buffers: &[wgpu::VertexBufferLayout<'_>],
                        layouts: &[&wgpu::BindGroupLayout],
                        format: wgpu::TextureFormat,
                        samples: u32,
                        depth: Option<wgpu::DepthStencilState>| {
            let layouts: Vec<Option<&wgpu::BindGroupLayout>> = layouts.iter().map(|l| Some(*l)).collect();
            let buffers: Vec<Option<wgpu::VertexBufferLayout<'_>>> = buffers.iter().map(|b| Some(b.clone())).collect();
            let target = [Some(wgpu::ColorTargetState { format, blend: Some(PREMULTIPLIED_BLEND), write_mask: wgpu::ColorWrites::ALL })];
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: &layouts,
                immediate_size: 0,
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(vs),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &buffers,
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fs),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &target,
                }),
                primitive: wgpu::PrimitiveState::default(), // triangle list, no culling
                depth_stencil: depth,
                multisample: wgpu::MultisampleState { count: samples, mask: !0, alpha_to_coverage_enabled: false },
                multiview_mask: None,
                cache: None,
            })
        };
        let mesh_buffers = [wgpu::VertexBufferLayout {
            array_stride: 40,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[
                wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x2, offset: 0, shader_location: 0 },
                wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x2, offset: 8, shader_location: 1 },
                wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x4, offset: 16, shader_location: 2 },
                wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32, offset: 32, shader_location: 3 },
            ],
        }];
        let point_buffers = [wgpu::VertexBufferLayout {
            array_stride: 32,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &[
                wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x2, offset: 0, shader_location: 0 },
                wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x4, offset: 8, shader_location: 1 },
                wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32, offset: 24, shader_location: 2 },
                wgpu::VertexAttribute { format: wgpu::VertexFormat::Uint32, offset: 28, shader_location: 3 },
            ],
        }];
        let extrude_buffers = [wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<rustgis_engine::render::gpu_scene::ExtrudeVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[
                wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x3, offset: 0, shader_location: 0 },
                wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x2, offset: 12, shader_location: 1 },
                wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x4, offset: 20, shader_location: 2 },
                wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x4, offset: 36, shader_location: 3 },
            ],
        }];
        let tile_buffers = [wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<TileVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[
                wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x2, offset: 0, shader_location: 0 },
                wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x2, offset: 8, shader_location: 1 },
                wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32, offset: 16, shader_location: 2 },
            ],
        }];
        let tile_mesh_buffers = [wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<TileMeshVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[
                wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x2, offset: 0, shader_location: 0 },
                wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x2, offset: 8, shader_location: 1 },
                wgpu::VertexAttribute { format: wgpu::VertexFormat::Unorm8x4, offset: 16, shader_location: 2 },
                wgpu::VertexAttribute { format: wgpu::VertexFormat::Unorm8x4, offset: 20, shader_location: 3 },
                wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x2, offset: 24, shader_location: 4 },
                wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32, offset: 32, shader_location: 5 },
                wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x4, offset: 36, shader_location: 6 },
            ],
        }];
        let samples = 4;
        let scene_format = wgpu::TextureFormat::Rgba8Unorm;
        // Everything but the extrusions draws in order, ignoring the depth buffer; extrusions test
        // and write it, so the nearest roof or wall shows whatever order they come in.
        let depth = |write: bool, compare: wgpu::CompareFunction| {
            Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(write),
                depth_compare: Some(compare),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            })
        };
        let flat = depth(false, wgpu::CompareFunction::Always);
        // A shadow darkens a pixel only while its stencil is still clear, and marks it.
        let once = wgpu::StencilFaceState {
            compare: wgpu::CompareFunction::Equal,
            fail_op: wgpu::StencilOperation::Keep,
            depth_fail_op: wgpu::StencilOperation::Keep,
            pass_op: wgpu::StencilOperation::IncrementClamp,
        };
        let shadows = flat.clone().map(|d| wgpu::DepthStencilState {
            stencil: wgpu::StencilState { front: once, back: once, read_mask: 0xff, write_mask: 0xff },
            ..d
        });
        // A tile's square writes its number into the stencil; its mesh draws only where it is.
        let stencil_in = |face: wgpu::StencilFaceState, read_mask: u32, write_mask: u32| {
            flat.clone()
                .map(|d| wgpu::DepthStencilState { stencil: wgpu::StencilState { front: face, back: face, read_mask, write_mask }, ..d })
        };
        let stencil = |face: wgpu::StencilFaceState, write_mask: u32| stencil_in(face, 0xff, write_mask);
        let mark = wgpu::StencilFaceState {
            compare: wgpu::CompareFunction::Always,
            fail_op: wgpu::StencilOperation::Keep,
            depth_fail_op: wgpu::StencilOperation::Keep,
            pass_op: wgpu::StencilOperation::Replace,
        };
        let inside = wgpu::StencilFaceState { compare: wgpu::CompareFunction::Equal, pass_op: wgpu::StencilOperation::Keep, ..mark };
        let tile_mesh_pipeline = pipeline(
            "mapgpu_tile_mesh",
            "vs_tile_mesh",
            "fs_tile_mesh",
            &tile_mesh_buffers,
            &[&tile_mesh_layout],
            scene_format,
            samples,
            stencil(inside, 0),
        );
        let tile_square_pipeline = pipeline(
            "mapgpu_tile_square",
            "vs_tile_square",
            "fs_tile_square",
            &[],
            &[&tile_mesh_layout],
            scene_format,
            samples,
            stencil(mark, 0xff),
        );
        let mesh_pipeline =
            pipeline("mapgpu_mesh", "vs_mesh", "fs_mesh", &mesh_buffers, &[&cmd_layout], scene_format, samples, flat.clone());
        let mesh_in_square_pipeline = pipeline(
            "mapgpu_mesh_in_square",
            "vs_mesh",
            "fs_mesh",
            &mesh_buffers,
            &[&cmd_layout],
            scene_format,
            samples,
            stencil_in(inside, MESH_SQUARE_BIT, 0),
        );
        // A layer tile's square sets and clears its own bit, so the shadows' marks under it stay.
        let mesh_square_pipeline = pipeline(
            "mapgpu_mesh_square",
            "vs_mesh_square",
            "fs_tile_square",
            &[],
            &[&cmd_layout],
            scene_format,
            samples,
            stencil_in(mark, MESH_SQUARE_BIT, MESH_SQUARE_BIT),
        );
        let point_pipeline =
            pipeline("mapgpu_points", "vs_marker", "fs_marker", &point_buffers, &[&cmd_layout], scene_format, samples, flat.clone());
        let tile_pipeline = pipeline(
            "mapgpu_tiles",
            "vs_tile",
            "fs_tile",
            &tile_buffers,
            &[&cmd_layout, &image_layout],
            scene_format,
            samples,
            flat.clone(),
        );
        let image_pipeline =
            pipeline("mapgpu_image", "vs_image", "fs_image", &[], &[&image_layout, &opacity_layout], scene_format, samples, flat.clone());
        let backdrop_pipeline =
            pipeline("mapgpu_backdrop", "vs_backdrop", "fs_backdrop", &[], &[&backdrop_layout], scene_format, samples, flat.clone());
        let shadow_pipeline =
            pipeline("mapgpu_shadow", "vs_extrude", "fs_extrude", &extrude_buffers, &[&cmd_layout], scene_format, samples, shadows);
        let extrude_pipeline = pipeline(
            "mapgpu_extrude",
            "vs_extrude",
            "fs_extrude",
            &extrude_buffers,
            &[&cmd_layout],
            scene_format,
            samples,
            depth(true, wgpu::CompareFunction::Less),
        );
        // The blit pipeline draws the resolved scene texture into egui's pass (egui's target
        // is 1×, so a separate pipeline; the scene's own pipelines render into the 4× MSAA
        // offscreen target).
        let blit_pipeline = pipeline("mapgpu_blit", "vs_blit", "fs_blit", &[], &[&image_layout, &blit_layout], rs.target_format, 1, None);
        let opaque_buf = owned_buffer(
            device,
            &wgpu::util::BufferInitDescriptor {
                label: Some("mapgpu_opaque_opacity"),
                contents: bytemuck::cast_slice(&[1.0f32, 0.0, 0.0, 0.0]),
                usage: wgpu::BufferUsages::UNIFORM,
            },
        );
        let opaque_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("mapgpu_opaque_bind"),
            layout: &opacity_layout,
            entries: &[wgpu::BindGroupEntry { binding: 1, resource: opaque_buf.as_entire_binding() }],
        });
        GpuMapRenderer {
            mesh_pipeline,
            mesh_in_square_pipeline,
            mesh_square_pipeline,
            point_pipeline,
            image_pipeline,
            backdrop_pipeline,
            extrude_pipeline,
            shadow_pipeline,
            tile_pipeline,
            tile_mesh_pipeline,
            tile_square_pipeline,
            blit_pipeline,
            cmd_layout,
            tile_mesh_layout,
            backdrop_layout,
            image_layout,
            opacity_layout,
            opaque_bind,
            _opaque_buf: opaque_buf,
            blit_layout,
            templates,
            sampler,
            nearest_sampler,
            samples,
            tile_textures: Default::default(),
            tile_meshes: Default::default(),
            layer_buffers: Default::default(),
            pictures: Default::default(),
            live: std::sync::Mutex::new(crate::tilelayer::LiveTiles::new(device, scene_format, samples, DEPTH_FORMAT)),
            live_backlog: std::sync::atomic::AtomicBool::new(false),
        }
    }
}

/// One corner of a tile (WGSL `TileIn`): origin-relative map units, where in the tile's picture,
/// and the layer's opacity.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct TileVertex {
    position: [f32; 2],
    uv: [f32; 2],
    opacity: f32,
}

/// The two triangles of a tile.
fn tile_vertices(q: &TileQuad) -> [TileVertex; 6] {
    let [x0, y0, x1, y1] = q.rect;
    let [u0, v0, u1, v1] = q.uv;
    // The picture's top row is the square's top (greatest y).
    let c = |x: f32, y: f32, u: f32, v: f32| TileVertex { position: [x, y], uv: [u, v], opacity: q.opacity };
    let (tl, tr, bl, br) = (c(x0, y1, u0, v0), c(x1, y1, u1, v0), c(x0, y0, u0, v1), c(x1, y0, u1, v1));
    [bl, br, tr, bl, tr, tl]
}

/// A GPU buffer or texture, destroyed as soon as it is dropped. Dropping a wgpu resource
/// frees its memory natively, but in the browser only once JavaScript's garbage collector
/// finds its handle, and the handles are so small that it seldom looks: a map drawn again and
/// again (each scene uploads its own images and meshes) ran the GPU out of memory
/// (`VK_ERROR_OUT_OF_DEVICE_MEMORY`) and crashed the page. Work already submitted still
/// completes: WebGPU and wgpu free the memory once it has.
///
/// Nothing is destroyed between recording a frame and submitting it: a [`SceneCallback`] holds
/// its scene (and through it the tile caches' textures and meshes it draws, shared by `Arc`) in
/// egui's paint list until egui-wgpu has submitted the frame, and the [`SceneTarget`] replaced in
/// `prepare` was last drawn in an earlier frame (each view has its own).
pub(crate) struct Owned<T: Destroy> {
    inner: T,
    id: u64,
}

fn next_resource_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl<T: Destroy> Owned<T> {
    fn new(inner: T) -> Self {
        Self { inner, id: next_resource_id() }
    }

    fn id(&self) -> u64 {
        self.id
    }
}

/// What [`Owned`] destroys.
pub(crate) trait Destroy {
    fn destroy(&self);
}

impl Destroy for wgpu::Buffer {
    fn destroy(&self) {
        wgpu::Buffer::destroy(self);
    }
}

impl Destroy for wgpu::Texture {
    fn destroy(&self) {
        wgpu::Texture::destroy(self);
    }
}

impl<T: Destroy> Drop for Owned<T> {
    fn drop(&mut self) {
        self.inner.destroy();
    }
}

impl<T: Destroy> std::ops::Deref for Owned<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.inner
    }
}

fn owned_buffer(device: &wgpu::Device, desc: &wgpu::util::BufferInitDescriptor<'_>) -> Owned<wgpu::Buffer> {
    Owned::new(buffer_init(device, desc))
}

/// A buffer holding `desc`'s contents, as wgpu's `create_buffer_init` makes it, but without its
/// panic when the graphics card has no room for it (#1777): wgpu then gives an invalid buffer
/// and reports running out of memory to the device's error handler, which moves the map to the
/// CPU (`mapview::handle_gpu_errors`); `create_buffer_init` would first panic mapping it.
pub(crate) fn buffer_init(device: &wgpu::Device, desc: &wgpu::util::BufferInitDescriptor<'_>) -> wgpu::Buffer {
    if desc.contents.is_empty() {
        return device.create_buffer(&wgpu::BufferDescriptor { label: desc.label, size: 0, usage: desc.usage, mapped_at_creation: false });
    }
    let len = desc.contents.len() as wgpu::BufferAddress;
    // A multiple of COPY_BUFFER_ALIGNMENT, and at least that, as wgpu pads it.
    let align = wgpu::COPY_BUFFER_ALIGNMENT - 1;
    let size = ((len + align) & !align).max(wgpu::COPY_BUFFER_ALIGNMENT);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor { label: desc.label, size, usage: desc.usage, mapped_at_creation: true });
    // (No mapping: the buffer couldn't be made, and the handler was told.)
    if let Ok(mut range) = buffer.get_mapped_range_mut(..) {
        // (Within the mapping: `size` is at least the contents' length.)
        range.slice(..desc.contents.len()).copy_from_slice(desc.contents);
        drop(range);
        buffer.unmap();
    }
    buffer
}

fn owned_texture(device: &wgpu::Device, desc: &wgpu::TextureDescriptor<'_>) -> Owned<wgpu::Texture> {
    Owned::new(device.create_texture(desc))
}

/// A texture of `size` pixels holding `data` (premultiplied RGBA).
fn picture_texture(device: &wgpu::Device, queue: &wgpu::Queue, label: &str, size: [u32; 2], data: &[u8]) -> Owned<wgpu::Texture> {
    let extent = wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 };
    let texture = owned_texture(
        device,
        &wgpu::TextureDescriptor {
            label: Some(label),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        },
    );
    queue.write_texture(
        wgpu::TexelCopyTextureInfo { texture: &texture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
        data,
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(size[0] * 4), rows_per_image: Some(size[1]) },
        extent,
    );
    texture
}

/// How many bytes of tile textures are kept besides the latest scene's (a few hundred 256-pixel
/// tiles, or a quarter as many 512-pixel ones).
const KEPT_TILE_BYTES: u64 = 64 << 20;

/// The tile pictures on the GPU, one texture each, kept across scenes (as MapLibre keeps its
/// tiles): a map that moves or is drawn again finds the tiles it showed already uploaded. A
/// texture goes when the tile cache drops its picture, or when it is among the longest unused.
#[derive(Default)]
struct TileTextures {
    /// By the picture's address, with the picture itself held weakly: the tile cache keeps the
    /// picture alive, and once it lets go the texture goes too (the weak reference keeps the
    /// address from being reused until then).
    by_picture: std::collections::HashMap<usize, TileTexture>,
    /// Counts scenes: when each texture was last drawn.
    scene: u64,
}

struct TileTexture {
    picture: std::sync::Weak<Payload>,
    bind: wgpu::BindGroup,
    /// The same texture sampled nearest, for a layer set to nearest-neighbour resampling
    /// (#2804): one upload whichever way the layers that draw it sample it.
    nearest_bind: wgpu::BindGroup,
    texture: Arc<Owned<wgpu::Texture>>,
    used: u64,
    bytes: u64,
}

impl TileTextures {
    /// The bind group of a tile's picture, uploaded the first time it is drawn; `None` when it
    /// is no picture or the device can't hold it.
    fn bind(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        r: &GpuMapRenderer,
        q: &TileQuad,
    ) -> Option<(wgpu::BindGroup, Arc<Owned<wgpu::Texture>>)> {
        let key = Arc::as_ptr(&q.picture) as usize;
        if let Some(t) = self.by_picture.get_mut(&key)
            && t.picture.upgrade().is_some_and(|p| Arc::ptr_eq(&p, &q.picture))
        {
            t.used = self.scene;
            let bind = if q.nearest { &t.nearest_bind } else { &t.bind };
            return Some((bind.clone(), t.texture.clone()));
        }
        let pm = q.pixmap()?;
        let (w, h) = (pm.width(), pm.height());
        let max = device.limits().max_texture_dimension_2d;
        if !(1..=max).contains(&w) || !(1..=max).contains(&h) || pm.data().len() as u64 != u64::from(w) * u64::from(h) * 4 {
            return None;
        }
        let texture = picture_texture(device, queue, "mapgpu_tile", [w, h], pm.data());
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_with = |sampler: &wgpu::Sampler| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("mapgpu_tile_bind"),
                layout: &r.image_layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
                ],
            })
        };
        let (bind, nearest_bind) = (bind_with(&r.sampler), bind_with(&r.nearest_sampler));
        let chosen = if q.nearest { nearest_bind.clone() } else { bind.clone() };
        let texture = Arc::new(texture);
        let t = TileTexture {
            picture: Arc::downgrade(&q.picture),
            bind,
            nearest_bind,
            texture: texture.clone(),
            used: self.scene,
            bytes: u64::from(w) * u64::from(h) * 4,
        };
        self.by_picture.insert(key, t);
        Some((chosen, texture))
    }

    /// Ends a scene: drops the textures of pictures the tile cache let go, and past
    /// [`KEPT_TILE_BYTES`] those unused longest, but never one the scene just drew.
    fn end_scene(&mut self) {
        self.by_picture.retain(|_, t| t.picture.strong_count() > 0);
        let mut old: Vec<(u64, u64, usize)> =
            self.by_picture.iter().filter(|(_, t)| t.used != self.scene).map(|(k, t)| (t.used, t.bytes, *k)).collect();
        if old.iter().map(|o| o.1).sum::<u64>() > KEPT_TILE_BYTES {
            old.sort_unstable_by_key(|o| std::cmp::Reverse(o.0));
            let mut kept = 0u64;
            for (_, bytes, k) in old {
                kept = kept.saturating_add(bytes);
                if kept > KEPT_TILE_BYTES {
                    self.by_picture.remove(&k);
                }
            }
        }
        self.scene += 1;
    }
}

/// How many bytes of vector tile meshes are kept on the GPU besides the latest scene's.
const KEPT_MESH_BYTES: u64 = if cfg!(target_arch = "wasm32") { 64 << 20 } else { 256 << 20 };

/// The vector tile meshes on the GPU, kept across scenes as [`TileTextures`] keeps tile
/// pictures: by the mesh's address, held weakly (the mesh cache keeps it alive).
#[derive(Default)]
struct TileMeshBuffers {
    by_mesh: std::collections::HashMap<usize, MeshBuffers>,
    /// The sheets of images their fills repeat, each held weakly by its address (its meshes keep
    /// it alive), and the clear pixel bound for a mesh without one.
    sheets: std::collections::HashMap<usize, (std::sync::Weak<PatternSheet>, Arc<Owned<wgpu::Texture>>)>,
    no_sheet: Option<Arc<Owned<wgpu::Texture>>>,
    scene: u64,
}

struct MeshBuffers {
    mesh: std::sync::Weak<TileMesh>,
    vertices: Arc<Owned<wgpu::Buffer>>,
    indices: Arc<Owned<wgpu::Buffer>>,
    used: u64,
    bytes: u64,
}

impl TileMeshBuffers {
    /// A mesh's vertex and index buffers, uploaded the first time it is drawn.
    fn buffers(&mut self, device: &wgpu::Device, mesh: &Arc<TileMesh>) -> (Arc<Owned<wgpu::Buffer>>, Arc<Owned<wgpu::Buffer>>) {
        let key = Arc::as_ptr(mesh) as usize;
        if let Some(b) = self.by_mesh.get_mut(&key)
            && b.mesh.upgrade().is_some_and(|m| Arc::ptr_eq(&m, mesh))
        {
            b.used = self.scene;
            return (b.vertices.clone(), b.indices.clone());
        }
        let vertices = owned_buffer(
            device,
            &wgpu::util::BufferInitDescriptor {
                label: Some("mapgpu_tile_mesh_vertices"),
                contents: bytemuck::cast_slice(&mesh.vertices),
                usage: wgpu::BufferUsages::VERTEX,
            },
        );
        let indices = owned_buffer(
            device,
            &wgpu::util::BufferInitDescriptor {
                label: Some("mapgpu_tile_mesh_indices"),
                contents: bytemuck::cast_slice(&mesh.indices),
                usage: wgpu::BufferUsages::INDEX,
            },
        );
        let (vertices, indices) = (Arc::new(vertices), Arc::new(indices));
        let bytes = mesh.bytes() as u64;
        let b = MeshBuffers { mesh: Arc::downgrade(mesh), vertices: vertices.clone(), indices: indices.clone(), used: self.scene, bytes };
        self.by_mesh.insert(key, b);
        (vertices, indices)
    }

    /// The texture of the images a mesh's fills repeat, uploaded the first time it is drawn.
    fn sheet(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, sheet: Option<&Arc<PatternSheet>>) -> Arc<Owned<wgpu::Texture>> {
        let Some(sheet) = sheet else {
            let clear = || Arc::new(picture_texture(device, queue, "mapgpu_no_patterns", [1, 1], &[0; 4]));
            return self.no_sheet.get_or_insert_with(clear).clone();
        };
        let key = Arc::as_ptr(sheet) as usize;
        if let Some((kept, texture)) = self.sheets.get(&key)
            && kept.upgrade().is_some_and(|s| Arc::ptr_eq(&s, sheet))
        {
            return texture.clone();
        }
        let pm = &sheet.picture;
        let texture = Arc::new(picture_texture(device, queue, "mapgpu_patterns", [pm.width(), pm.height()], pm.data()));
        self.sheets.insert(key, (Arc::downgrade(sheet), texture.clone()));
        texture
    }

    /// Ends a scene: drops the buffers of meshes gone, and past [`KEPT_MESH_BYTES`] those unused
    /// longest, but never one the scene just drew.
    fn end_scene(&mut self) {
        self.sheets.retain(|_, (sheet, _)| sheet.strong_count() > 0);
        self.by_mesh.retain(|_, b| b.mesh.strong_count() > 0);
        let mut old: Vec<(u64, u64, usize)> =
            self.by_mesh.iter().filter(|(_, b)| b.used != self.scene).map(|(k, b)| (b.used, b.bytes, *k)).collect();
        if old.iter().map(|o| o.1).sum::<u64>() > KEPT_MESH_BYTES {
            old.sort_unstable_by_key(|o| std::cmp::Reverse(o.0));
            let mut kept = 0u64;
            for (_, bytes, k) in old {
                kept = kept.saturating_add(bytes);
                if kept > KEPT_MESH_BYTES {
                    self.by_mesh.remove(&k);
                }
            }
        }
        self.scene += 1;
    }
}

/// The layers' meshes and markers on the GPU, by the address of their data, which the renderer
/// shares from scene to scene while a layer looks as it did (`render::layer_meshes`): a scene
/// draws those from the buffers an earlier one uploaded (the map's or a split view's). Both are
/// held weakly: a buffer lives as long as a scene that draws it, so these cost no GPU memory
/// beside the scenes on screen, and none once the map leaves the GPU.
#[derive(Default)]
struct LayerBuffers {
    by_data: std::collections::HashMap<usize, LayerBuffer>,
}

struct LayerBuffer {
    data: std::sync::Weak<dyn std::any::Any + Send + Sync>,
    buffer: std::sync::Weak<Owned<wgpu::Buffer>>,
}

impl LayerBuffers {
    /// The buffer holding `data`, uploaded the first time a scene draws it.
    fn buffer<T: bytemuck::Pod + Send + Sync>(
        &mut self,
        device: &wgpu::Device,
        data: &Arc<Vec<T>>,
        label: &'static str,
        usage: wgpu::BufferUsages,
    ) -> Arc<Owned<wgpu::Buffer>> {
        let key = Arc::as_ptr(data) as usize;
        // While the data lives its address is its own: the weak reference keeps another from it.
        if let Some(b) = self.by_data.get_mut(&key)
            && b.data.upgrade().is_some_and(|d| Arc::as_ptr(&d).cast::<()>() as usize == key)
            && let Some(buffer) = b.buffer.upgrade()
        {
            return buffer;
        }
        let buffer = Arc::new(owned_buffer(
            device,
            &wgpu::util::BufferInitDescriptor { label: Some(label), contents: bytemuck::cast_slice(data.as_slice()), usage },
        ));
        let shared: Arc<dyn std::any::Any + Send + Sync> = data.clone();
        self.by_data.insert(key, LayerBuffer { data: Arc::downgrade(&shared), buffer: Arc::downgrade(&buffer) });
        buffer
    }

    /// Ends a scene: forgets the buffers no scene draws any longer, and those of data gone.
    fn end_scene(&mut self) {
        self.by_data.retain(|_, b| b.data.strong_count() > 0 && b.buffer.strong_count() > 0);
    }
}

/// A picture drawn on the CPU, on the GPU.
pub(crate) struct PictureTexture {
    bind: wgpu::BindGroup,
    _texture: Owned<wgpu::Texture>,
}

/// The pictures drawn on the CPU on the GPU, by the address of their pixels, which the renderer
/// shares from scene to scene while the layers in them look as they did (`render::frame_cache`):
/// a scene draws those from the textures an earlier one uploaded, as [`LayerBuffers`] keeps the
/// layers' meshes. Both are held weakly: a texture lives as long as a scene that draws it, so these
/// cost no GPU memory beside the scenes on screen.
#[derive(Default)]
struct PictureTextures {
    by_picture: std::collections::HashMap<usize, (std::sync::Weak<rustgis_engine::render::Pixmap>, std::sync::Weak<PictureTexture>)>,
}

impl PictureTextures {
    /// The texture of `pixmap`, uploaded the first time a scene draws it.
    fn texture(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        r: &GpuMapRenderer,
        pixmap: &Arc<rustgis_engine::render::Pixmap>,
    ) -> Arc<PictureTexture> {
        let key = Arc::as_ptr(pixmap) as usize;
        // While the picture lives its address is its own: the weak reference keeps another from it.
        if let Some((picture, texture)) = self.by_picture.get(&key)
            && picture.upgrade().is_some_and(|p| Arc::ptr_eq(&p, pixmap))
            && let Some(texture) = texture.upgrade()
        {
            return texture;
        }
        let size = wgpu::Extent3d { width: pixmap.width(), height: pixmap.height(), depth_or_array_layers: 1 };
        let texture = owned_texture(
            device,
            &wgpu::TextureDescriptor {
                label: Some("mapgpu_image"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                // Linear, like every egui texture: values pass through unconverted.
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            },
        );
        queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &texture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            pixmap.data(),
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(pixmap.width() * 4), rows_per_image: Some(pixmap.height()) },
            size,
        );
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("mapgpu_image_bind"),
            layout: &r.image_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&r.sampler) },
            ],
        });
        let texture = Arc::new(PictureTexture { bind, _texture: texture });
        self.by_picture.insert(key, (Arc::downgrade(pixmap), Arc::downgrade(&texture)));
        texture
    }

    /// Ends a scene: forgets the textures no scene draws any longer, and those of pictures gone.
    fn end_scene(&mut self) {
        self.by_picture.retain(|_, (picture, texture)| picture.strong_count() > 0 && texture.strong_count() > 0);
    }
}

/// One tile of an uploaded vector tile layer.
pub(crate) struct MeshTileDraw {
    mesh: Arc<TileMesh>,
    tile: MeshTile,
    vertices: Arc<Owned<wgpu::Buffer>>,
    indices: Arc<Owned<wgpu::Buffer>>,
    uniforms: Owned<wgpu::Buffer>,
    /// The resolution of the scene it was drawn for, at which images repeat at their own size.
    made_at: f64,
    /// The images its fills repeat, kept while `bind` names them.
    _patterns: Arc<Owned<wgpu::Texture>>,
    bind: wgpu::BindGroup,
}

/// Maximum physical pixel count for cached `under`/`over` textures (4K: ~33 MB per RGBA8 texture).
/// Views larger than this fall back to a full `record_scene` pass instead of allocating extra
/// offscreen targets.
const MAX_CACHE_PIXELS: u64 = 3840 * 2160;

/// A cached offscreen 1× texture holding an unchanged prefix (`under`) or suffix (`over`) of a
/// flat north-up GPU scene, composited around a restyled layer so unchanged layers aren't
/// re-rasterized on every edit.
///
/// Resolving cached runs to 1× premultiplied RGBA before compositing trades per-sample MSAA
/// correlation across cached layer boundaries for skipping unchanged geometry during interactive
/// restyles; panning, zooming, and exports still draw in a single MSAA pass.
struct LayerTex {
    tex: Owned<wgpu::Texture>,
    bind: wgpu::BindGroup,
}

impl LayerTex {
    fn new(device: &wgpu::Device, r: &GpuMapRenderer, size: [u32; 2], label: &'static str) -> Self {
        let [w, h] = size;
        let tex = owned_texture(
            device,
            &wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
        );
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout: &r.image_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&tex.create_view(&wgpu::TextureViewDescriptor::default())),
                },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&r.sampler) },
            ],
        });
        Self { tex, bind }
    }
}

/// Identity of a single [`SceneDraw`] command for offscreen run caching. `Uncacheable` never
/// matches anything so unsupported commands always fall back to a full draw.
#[derive(Clone, Copy, Debug)]
enum DrawKey {
    Mesh { verts: u64, indices: u64, index_count: u32, origin: [u64; 2], clip: [u32; 4], square: Option<[u32; 4]> },
    Points { instances: u64, count: u32, origin: [u64; 2], clip: [u32; 4] },
    Image { texture: u64, opacity: u32 },
    Uncacheable,
}

impl PartialEq for DrawKey {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Mesh { verts: v1, indices: i1, index_count: c1, origin: o1, clip: k1, square: s1 },
                Self::Mesh { verts: v2, indices: i2, index_count: c2, origin: o2, clip: k2, square: s2 },
            ) => v1 == v2 && i1 == i2 && c1 == c2 && o1 == o2 && k1 == k2 && s1 == s2,
            (
                Self::Points { instances: a1, count: c1, origin: o1, clip: k1 },
                Self::Points { instances: a2, count: c2, origin: o2, clip: k2 },
            ) => a1 == a2 && c1 == c2 && o1 == o2 && k1 == k2,
            (Self::Image { texture: t1, opacity: o1 }, Self::Image { texture: t2, opacity: o2 }) => t1 == t2 && o1 == o2,
            _ => false,
        }
    }
}

impl DrawKey {
    fn cacheable(self) -> bool {
        !matches!(self, Self::Uncacheable)
    }
}

fn clip_bits(clip: CmdClip) -> [u32; 4] {
    [clip.depth[0].to_bits(), clip.depth[1].to_bits(), u32::from(clip.upright), clip.px.to_bits()]
}

fn draw_key(d: &SceneDraw) -> DrawKey {
    match d {
        SceneDraw::Mesh { vertices, indices, index_count, origin, clip, square, .. } => DrawKey::Mesh {
            verts: vertices.id(),
            indices: indices.id(),
            index_count: *index_count,
            origin: origin.map(f64::to_bits),
            clip: clip_bits(*clip),
            square: square.map(|s| s.map(f32::to_bits)),
        },
        SceneDraw::Points { instances, count, origin, clip, .. } => {
            DrawKey::Points { instances: instances.id(), count: *count, origin: origin.map(f64::to_bits), clip: clip_bits(*clip) }
        }
        SceneDraw::Image { texture, opacity_value, .. } => {
            DrawKey::Image { texture: texture._texture.id(), opacity: opacity_value.to_bits() }
        }
        _ => DrawKey::Uncacheable,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ViewSig {
    clear: [u32; 4],
    size: [u64; 2],
    ppp: u32,
    cam: [u64; 5],
}

fn view_sig(bufs: &SceneBuffers) -> ViewSig {
    let cam = *bufs.shown.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    ViewSig {
        clear: bufs.clear.map(f32::to_bits),
        size: bufs.size.map(f64::to_bits),
        ppp: bufs.ppp.to_bits(),
        cam: [cam.center.x.to_bits(), cam.center.y.to_bits(), cam.res.to_bits(), cam.bearing.to_bits(), cam.pitch.to_bits()],
    }
}

/// The offscreen scene target: a 4× MSAA color attachment plus the plain texture it resolves
/// to (the blit source in egui's pass). Recreated when the map view's physical size changes.
pub(crate) struct SceneTarget {
    msaa_view: wgpu::TextureView,
    /// The extrusions' depth buffer, multisampled like the colour.
    depth_view: wgpu::TextureView,
    /// The textures behind the views, destroyed with the target.
    _msaa_tex: Owned<wgpu::Texture>,
    _depth_tex: Owned<wgpu::Texture>,
    resolve_tex: Owned<wgpu::Texture>,
    pub resolve_bind: wgpu::BindGroup,
    blit_uniforms: Owned<wgpu::Buffer>,
    blit_bind: wgpu::BindGroup,
    pub size: [u32; 2],
    /// The scene already resolved in `resolve_tex`: `(weak, ptr, camera_rev)`. When an idle egui
    /// repaint presents the same buffers and camera without live tiles, `record_scene` is skipped.
    rendered: Option<(std::sync::Weak<SceneBuffers>, usize, u64)>,
    /// Last flat north-up view and command keys rendered into this target, plus cached offscreen
    /// prefix (`under`) and suffix (`over`) textures for restyles on the same view.
    prev_view: Option<ViewSig>,
    prev_keys: Vec<DrawKey>,
    under: Option<(Vec<DrawKey>, LayerTex)>,
    over: Option<(Vec<DrawKey>, LayerTex)>,
}

impl SceneTarget {
    pub(crate) fn new(device: &wgpu::Device, r: &GpuMapRenderer, size: [u32; 2]) -> Option<SceneTarget> {
        let [w, h] = size;
        if w == 0 || h == 0 {
            return None;
        }
        let msaa_tex = owned_texture(
            device,
            &wgpu::TextureDescriptor {
                label: Some("mapgpu_msaa"),
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: r.samples,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            },
        );
        let depth_tex = owned_texture(
            device,
            &wgpu::TextureDescriptor {
                label: Some("mapgpu_depth"),
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: r.samples,
                dimension: wgpu::TextureDimension::D2,
                format: DEPTH_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            },
        );
        let resolve_tex = owned_texture(
            device,
            &wgpu::TextureDescriptor {
                label: Some("mapgpu_resolve"),
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            },
        );
        let resolve_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("mapgpu_resolve_bind"),
            layout: &r.image_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&resolve_tex.create_view(&wgpu::TextureViewDescriptor::default())),
                },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&r.sampler) },
            ],
        });
        let blit_uniforms = owned_buffer(
            device,
            &wgpu::util::BufferInitDescriptor {
                label: Some("mapgpu_blit_uv"),
                contents: bytemuck::cast_slice(&[0.0f32, 0.0, 1.0, 1.0]),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            },
        );
        let blit_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("mapgpu_blit_uv_bind"),
            layout: &r.blit_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: blit_uniforms.as_entire_binding() }],
        });
        Some(SceneTarget {
            msaa_view: msaa_tex.create_view(&wgpu::TextureViewDescriptor::default()),
            depth_view: depth_tex.create_view(&wgpu::TextureViewDescriptor::default()),
            _msaa_tex: msaa_tex,
            _depth_tex: depth_tex,
            resolve_tex,
            resolve_bind,
            blit_uniforms,
            blit_bind,
            size,
            rendered: None,
            prev_view: None,
            prev_keys: Vec::new(),
            under: None,
            over: None,
        })
    }
}

/// Records an MSAA pass that resolves `draws` (with optional cached `under`/`over` textures) into
/// `resolve_tex`.
#[expect(clippy::too_many_arguments, reason = "render pass target, renderer, draws, clear, and optional cached textures")]
fn record_pass(
    r: &GpuMapRenderer,
    draws: &[SceneDraw],
    clear: [f32; 4],
    tgt: &SceneTarget,
    resolve_tex: &wgpu::Texture,
    under: Option<&wgpu::BindGroup>,
    over: Option<&wgpu::BindGroup>,
    enc: &mut wgpu::CommandEncoder,
) {
    let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("mapgpu_scene"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &tgt.msaa_view,
            depth_slice: None,
            resolve_target: Some(&resolve_tex.create_view(&wgpu::TextureViewDescriptor::default())),
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color { r: clear[0] as f64, g: clear[1] as f64, b: clear[2] as f64, a: clear[3] as f64 }),
                store: wgpu::StoreOp::Discard,
            },
        })],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &tgt.depth_view,
            depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }),
            stencil_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(0), store: wgpu::StoreOp::Discard }),
        }),
        ..Default::default()
    });
    if let Some(bind) = under {
        rp.set_pipeline(&r.image_pipeline);
        rp.set_bind_group(0, bind, &[]);
        rp.set_bind_group(1, &r.opaque_bind, &[]);
        rp.draw(0..6, 0..1);
    }
    paint_draws(r, draws, &mut rp);
    if let Some(bind) = over {
        rp.set_pipeline(&r.image_pipeline);
        rp.set_bind_group(0, bind, &[]);
        rp.set_bind_group(1, &r.opaque_bind, &[]);
        rp.draw(0..6, 0..1);
    }
}

/// Records the scene's MSAA render pass into `enc` (resolves into `tgt.resolve_tex`).
fn record_scene(r: &GpuMapRenderer, draws: &[SceneDraw], clear: [f32; 4], tgt: &SceneTarget, enc: &mut wgpu::CommandEncoder) {
    record_pass(r, draws, clear, tgt, &tgt.resolve_tex, None, None, enc);
}

#[cfg(test)]
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
struct PrepareStats {
    skipped: bool,
    reused_under: bool,
    reused_over: bool,
}

#[cfg(test)]
thread_local! {
    static LAST_PREPARE: std::cell::Cell<PrepareStats> = const { std::cell::Cell::new(PrepareStats { skipped: false, reused_under: false, reused_over: false }) };
}

/// Records `bufs` into `tgt`, reusing offscreen `under`/`over` textures for unchanged command runs
/// on flat north-up restyles of the same view.
fn record_scene_cached(
    device: &wgpu::Device,
    r: &GpuMapRenderer,
    bufs: &SceneBuffers,
    live: bool,
    tgt: &mut SceneTarget,
    enc: &mut wgpu::CommandEncoder,
) {
    #[cfg(test)]
    let mut stats = PrepareStats::default();
    let target_pixels = u64::from(tgt.size[0]).saturating_mul(u64::from(tgt.size[1]));
    if bufs.tilt.is_some() || live || bufs.draws.len() < 2 || target_pixels > MAX_CACHE_PIXELS {
        tgt.prev_view = None;
        tgt.prev_keys.clear();
        tgt.under = None;
        tgt.over = None;
        record_scene(r, &bufs.draws, bufs.clear, tgt, enc);
        #[cfg(test)]
        LAST_PREPARE.set(stats);
        return;
    }
    let sig = view_sig(bufs);
    let keys: Vec<DrawKey> = bufs.draws.iter().map(draw_key).collect();
    if tgt.prev_view != Some(sig) {
        tgt.prev_view = Some(sig);
        tgt.prev_keys = keys;
        tgt.under = None;
        tgt.over = None;
        record_scene(r, &bufs.draws, bufs.clear, tgt, enc);
        #[cfg(test)]
        LAST_PREPARE.set(stats);
        return;
    }
    let len = keys.len();
    let first_diff = tgt.prev_keys.iter().zip(&keys).position(|(a, b)| a != b).unwrap_or(tgt.prev_keys.len().min(len));
    let over_from = if tgt.prev_keys.len() == len {
        tgt.prev_keys.iter().zip(&keys).rposition(|(a, b)| a != b).map_or(len, |last| last + 1)
    } else {
        len
    };
    let under_len = if first_diff > 0 && keys.get(..first_diff).is_some_and(|s| s.iter().all(|k| k.cacheable())) { first_diff } else { 0 };
    let over_from = if over_from < len && over_from >= under_len && keys.get(over_from..).is_some_and(|s| s.iter().all(|k| k.cacheable())) {
        over_from
    } else {
        len
    };

    if under_len == 0 && over_from == len {
        tgt.prev_keys = keys;
        tgt.under = None;
        tgt.over = None;
        record_scene(r, &bufs.draws, bufs.clear, tgt, enc);
        #[cfg(test)]
        LAST_PREPARE.set(stats);
        return;
    }

    if under_len > 0 {
        let under_slice = keys.get(..under_len).unwrap_or_default();
        let hit = tgt.under.as_ref().is_some_and(|(k, _)| k.as_slice() == under_slice);
        if hit {
            #[cfg(test)]
            {
                stats.reused_under = true;
            }
        } else {
            let tex = tgt.under.take().map_or_else(|| LayerTex::new(device, r, tgt.size, "mapgpu_under"), |(_, t)| t);
            record_pass(r, bufs.draws.get(..under_len).unwrap_or_default(), bufs.clear, tgt, &tex.tex, None, None, enc);
            tgt.under = Some((under_slice.to_vec(), tex));
        }
    } else {
        tgt.under = None;
    }

    if over_from < len {
        let over_slice = keys.get(over_from..).unwrap_or_default();
        let hit = tgt.over.as_ref().is_some_and(|(k, _)| k.as_slice() == over_slice);
        if hit {
            #[cfg(test)]
            {
                stats.reused_over = true;
            }
        } else {
            let tex = tgt.over.take().map_or_else(|| LayerTex::new(device, r, tgt.size, "mapgpu_over"), |(_, t)| t);
            record_pass(r, bufs.draws.get(over_from..).unwrap_or_default(), [0.0, 0.0, 0.0, 0.0], tgt, &tex.tex, None, None, enc);
            tgt.over = Some((over_slice.to_vec(), tex));
        }
    } else {
        tgt.over = None;
    }

    let under_bind = (under_len > 0).then(|| tgt.under.as_ref().map(|(_, t)| &t.bind)).flatten();
    let over_bind = (over_from < len).then(|| tgt.over.as_ref().map(|(_, t)| &t.bind)).flatten();
    let clear = if under_bind.is_some() { [0.0, 0.0, 0.0, 0.0] } else { bufs.clear };
    record_pass(r, bufs.draws.get(under_len..over_from).unwrap_or_default(), clear, tgt, &tgt.resolve_tex, under_bind, over_bind, enc);
    tgt.prev_keys = keys;
    #[cfg(test)]
    LAST_PREPARE.set(stats);
}

/// One uploaded draw command.
pub(crate) enum SceneDraw {
    /// A layer's mesh, its buffers shared with the scenes before it while it looks the same.
    Mesh {
        vertices: Arc<Owned<wgpu::Buffer>>,
        indices: Arc<Owned<wgpu::Buffer>>,
        index_count: u32,
        uniforms: Owned<wgpu::Buffer>,
        bind: wgpu::BindGroup,
        origin: [f64; 2],
        clip: CmdClip,
        /// A tile's square, which the mesh is drawn inside ([`DrawCmd::Mesh`]).
        square: Option<[f32; 4]>,
    },
    /// A layer's markers, shared as a mesh's buffers are.
    Points {
        instances: Arc<Owned<wgpu::Buffer>>,
        count: u32,
        uniforms: Owned<wgpu::Buffer>,
        bind: wgpu::BindGroup,
        origin: [f64; 2],
        clip: CmdClip,
    },
    /// Extruded features (depth-tested), or their shadows.
    Extrusion {
        vertices: Owned<wgpu::Buffer>,
        indices: Owned<wgpu::Buffer>,
        index_count: u32,
        uniforms: Owned<wgpu::Buffer>,
        bind: wgpu::BindGroup,
        origin: [f64; 2],
        clip: CmdClip,
        shadows: bool,
    },
    /// A vector tile layer's meshes: what shows of them depends on the camera's zoom (its bits,
    /// rewritten by `set_camera`).
    TileMeshes { tiles: Vec<MeshTileDraw>, zoom: std::sync::atomic::AtomicU32 },
    /// A tilted view's water, fog and sky, under everything.
    Backdrop { uniforms: Owned<wgpu::Buffer>, bind: wgpu::BindGroup },
    /// A picture drawn on the CPU, shared with the scenes that draw it, and its opacity.
    Image { texture: Arc<PictureTexture>, opacity: wgpu::BindGroup, _opacity: Owned<wgpu::Buffer>, opacity_value: f32 },
    /// The `n`th live raster tile layer of the scene, placed for each frame shown (#635).
    LiveTiles { n: usize },
    /// A raster tile layer: its tiles' corners in one buffer, six per tile, and each tile's
    /// texture (from [`TileTextures`]) with the first of its corners.
    Tiles {
        vertices: Owned<wgpu::Buffer>,
        textures: Vec<(u32, wgpu::BindGroup, Arc<Owned<wgpu::Texture>>)>,
        uniforms: Owned<wgpu::Buffer>,
        bind: wgpu::BindGroup,
        origin: [f64; 2],
        clip: CmdClip,
    },
}

/// A whole scene on the GPU, plus the view parameters needed to recompute per-draw uniforms
/// for a moved camera (`set_camera`).
pub(crate) struct SceneBuffers {
    pub draws: Vec<SceneDraw>,
    /// The scene's clear colour (the basemap's water), used as the MSAA pass's load op.
    pub clear: [f32; 4],
    pub size: [f64; 2],
    pub ppp: f32,
    /// Scenes containing CPU image runs move as a cached picture on north-up flat maps;
    /// other scenes can re-project their vertices for a camera move.
    pub has_images: bool,
    /// Raster tiles, drawn for the camera's zoom: zoomed in far past it they would show blurred.
    pub has_tiles: bool,
    /// A turned or tilted scene: the camera it was drawn for, its sky and fog.
    pub tilt: Option<SceneTilt>,
    /// The camera its uniforms are written for (see [`SceneBuffers::set_camera`]).
    pub shown: std::sync::Mutex<Camera>,
    /// Incremented whenever [`SceneBuffers::set_camera`] updates per-draw uniforms.
    camera_rev: std::sync::atomic::AtomicU64,
    /// Its live raster tile layers, in order, placed for each frame shown ([`LiveFrame`]).
    pub live: Vec<LiveLayer>,
    /// The archive revision of the scene that owns the live layers' attribution.
    live_archive_revision: u64,
    /// Every tile layer of the scene is live: a tile arriving needs no new scene.
    pub tiles_live: bool,
    /// The farthest a vertex lies from its origin (map units, [`gpu_scene::reach`]): zoomed in
    /// past what f32 holds of it, the scene is drawn again rather than moved (#902).
    pub reach: f64,
}

/// A live raster tile layer of a scene: its name, its tiles, its opacity, the open guard its
/// layer kept, which placing its tiles for each frame runs under (#4005).
pub type LiveLayer = (String, rustgis_engine::render::rustgis_tiles::Spec, f32, rustgis_engine::data::open_guard::Kept, u32);

/// The live layer a scene's command places for each frame, if it is one ([`DrawCmd::LiveTiles`]).
fn live_layer(cmd: &DrawCmd) -> Option<LiveLayer> {
    match cmd {
        DrawCmd::LiveTiles { index, name, spec, opacity, open_guard, .. } => {
            Some((name.clone(), spec.clone(), *opacity, open_guard.clone(), *index))
        }
        _ => None,
    }
}

/// The live raster tile layers of a scene placed for the camera of the frame shown.
pub(crate) struct LiveFrame {
    pub camera: Camera,
    /// Per live layer, its tiles from the camera's centre, bottom first.
    pub layers: Vec<Vec<TileQuad>>,
    /// Placement diagnostics, prefixed with their layer's name as in a full scene.
    pub tile_errors: Vec<String>,
    /// The elevation tiles that drew nothing of the layers whose tiles have all come, as (kind,
    /// notice) (`render::elevation_gap_notices`).
    pub elevation: Vec<(String, rustgis_engine::data::loss::Note)>,
}

impl SceneBuffers {
    /// The scene's live layers placed for `camera` (see [`LiveFrame`]), whether tiles in view
    /// are still on their way, and whether a layer can no longer be placed live (its style changed
    /// since the scene was drawn: the map needs a new scene); `None` when it has none.
    pub(crate) fn live_frame(&self, camera: Camera) -> Option<(LiveFrame, bool, bool)> {
        if self.live.is_empty() {
            return None;
        }
        let revision = || {
            use rustgis_engine::render::rustgis_tiles::{Kind, cache};
            cache::archive_revision(
                self.live
                    .iter()
                    .filter_map(|(_, spec, ..)| matches!(spec.kind, Kind::PmTiles | Kind::MbTiles).then_some(spec.url.as_str())),
            )
        };
        if revision() != self.live_archive_revision {
            return Some((LiveFrame { camera, layers: Vec::new(), tile_errors: Vec::new(), elevation: Vec::new() }, false, true));
        }
        let view = rustgis_engine::render::View {
            width: self.size[0],
            height: self.size[1],
            pixels_per_point: f64::from(self.ppp),
            camera,
            sky: false,
        };
        let (mut pending, mut declined) = (false, false);
        let mut tile_errors = Vec::new();
        let mut elevation = Vec::new();
        let layers = self
            .live
            .iter()
            .map(|(name, spec, opacity, guard, index)| match guard.with(|| rustgis_engine::render::live_tiles(spec, *opacity, &view)) {
                Some(l) => {
                    pending |= l.pending;
                    if let Some(error) = l.error {
                        tile_errors.push(format!("{name}: {error}"));
                    }
                    if !l.pending {
                        elevation.extend(rustgis_engine::render::elevation_gap_notices(*index as usize, name, &l.elevation));
                    }
                    l.quads
                }
                None => {
                    declined = true;
                    Vec::new()
                }
            })
            .collect();
        if revision() != self.live_archive_revision {
            return Some((LiveFrame { camera, layers: Vec::new(), tile_errors: Vec::new(), elevation: Vec::new() }, false, true));
        }
        Some((LiveFrame { camera, layers, tile_errors, elevation }, pending, declined))
    }
}

impl SceneBuffers {
    /// Whether a camera move to `cam` may re-project the scene: a flat, north-up scene for a
    /// flat, north-up view; a turned or tilted one for about the same bearing and pitch, a zoom
    /// and a pan within reach (it covers the ground its own camera showed: a turned view's north-up
    /// box, a tilted view's bands out to its reach), and not zoomed in past what f32 holds of its
    /// vertices; else it is drawn again.
    pub(crate) fn fits(&self, cam: &Camera) -> bool {
        let pitch = rustgis_engine::map::camera::normalize_pitch(cam.pitch);
        self.follows(cam)
            && match &self.tilt {
                None => true,
                Some(t) => {
                    let turn = rustgis_engine::map::camera::normalize_bearing(cam.bearing - t.camera.bearing).abs();
                    let zoom = cam.res / t.camera.res.max(1e-12);
                    let quarter = 0.25 * self.size[0].min(self.size[1]) * t.camera.res;
                    let band_room = rustgis_engine::render::band_pan_room(self.size[0], self.size[1], t.camera.res);
                    turn < 0.5
                    && (pitch - t.camera.pitch).abs() < 0.5
                    && (0.7..1.4).contains(&zoom)
                    // Panned less than a quarter of the view, and, tilted, within the room its bands'
                    // tiles keep for a pan (`band_pan_room`): the ground it drew still covers it. A
                    // view only turned has no bands.
                    && (cam.center.x - t.camera.center.x).hypot(cam.center.y - t.camera.center.y)
                        < if t.camera.pitch == 0.0 { quarter } else { quarter.min(band_room) }
                }
            }
    }

    /// The camera the scene is drawn for now: the one it was made for, or the last one
    /// [`SceneBuffers::set_camera`] wrote.
    pub(crate) fn camera(&self) -> Camera {
        *self.shown.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Whether the scene can be drawn for `cam` at all, though past [`SceneBuffers::fits`] it shows
    /// less than a new one would (ground it left out, detail for another zoom): a turned or
    /// tilted scene for a view still turned or tilted, a north-up flat one for a north-up flat
    /// view, with its vertices still precise in f32. It stands in while the scene for `cam` is
    /// made off the UI thread.
    pub(crate) fn follows(&self, cam: &Camera) -> bool {
        let pitch = rustgis_engine::map::camera::normalize_pitch(cam.pitch);
        gpu_scene::f32_holds(self.reach, cam.res / f64::from(self.ppp.max(0.1)))
            && match &self.tilt {
                None => cam.bearing == 0.0 && pitch == 0.0,
                Some(t) => (t.camera.bearing != 0.0) == (cam.bearing != 0.0) && (t.camera.pitch != 0.0) == (pitch != 0.0),
            }
    }
}

/// Whether one draw command fits the device: each of its buffers within `max_buffer_size`,
/// its index/instance count within u32 (they become draw counts), and images non-empty,
/// within `max_texture_dimension_2d`, with exactly `w*h*4` pixels — anything else would only
/// raise wgpu validation errors (fatal under eframe), so the caller renders the frame with
/// the CPU backend instead.
fn cmd_fits(limits: &wgpu::Limits, cmd: &DrawCmd) -> bool {
    let fits = |bytes: usize| u64::try_from(bytes).is_ok_and(|b| b <= limits.max_buffer_size);
    let max_dim = limits.max_texture_dimension_2d;
    match cmd {
        DrawCmd::Mesh { vertices, indices, .. } => {
            fits(std::mem::size_of_val(vertices.as_slice()))
                && fits(std::mem::size_of_val(indices.as_slice()))
                && u32::try_from(indices.len()).is_ok()
        }
        DrawCmd::Points { instances, .. } => fits(std::mem::size_of_val(instances.as_slice())) && u32::try_from(instances.len()).is_ok(),
        DrawCmd::Extrusion { vertices, indices, .. } => {
            fits(std::mem::size_of_val(vertices.as_slice()))
                && fits(std::mem::size_of_val(indices.as_slice()))
                && u32::try_from(indices.len()).is_ok()
        }
        DrawCmd::Image { pixmap, .. } => {
            let (w, h) = (pixmap.width(), pixmap.height());
            (1..=max_dim).contains(&w) && (1..=max_dim).contains(&h) && pixmap.data().len() as u64 == w as u64 * h as u64 * 4
        }
        // A tile the device can't hold is left out (`LiveTiles::slot`).
        DrawCmd::LiveTiles { .. } => true,
        // A tile the device can't hold is left out (`TileTextures::bind`).
        DrawCmd::Tiles { tiles, .. } => tiles.len().checked_mul(6 * std::mem::size_of::<TileVertex>()).is_some_and(fits),
        DrawCmd::TileMeshes { tiles, .. } => tiles.iter().all(|t| {
            fits(std::mem::size_of_val(t.mesh.vertices.as_slice()))
                && fits(std::mem::size_of_val(t.mesh.indices.as_slice()))
                && u32::try_from(t.mesh.indices.len()).is_ok()
                && t.mesh.patterns.as_ref().is_none_or(|s| s.picture.width().max(s.picture.height()) <= max_dim)
        }),
    }
}

impl SceneBuffers {
    /// Uploads a scene's draw commands (meshes, marker instances, CPU images) and bakes the
    /// initial per-command camera uniforms. `None` when the scene exceeds the device's limits
    /// (`cmd_fits`) — the caller renders it with the CPU backend instead.
    pub(crate) fn from_scene(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        r: &GpuMapRenderer,
        scene: &GpuScene,
        camera: Camera,
        size: [f64; 2],
        ppp: f32,
    ) -> Option<SceneBuffers> {
        let limits = device.limits();
        if !scene.cmds.iter().all(|c| cmd_fits(&limits, c)) {
            return None;
        }
        let mut draws = Vec::with_capacity(scene.cmds.len() + 1);
        let mut has_images = false;
        let mut has_tiles = false;
        let mut live = Vec::new();
        let mut live_archive_revision = 0;
        let tilt = scene.tilt.as_ref();
        let mut tile_textures = r.tile_textures.lock().unwrap_or_else(|e| e.into_inner());
        let mut tile_meshes = r.tile_meshes.lock().unwrap_or_else(|e| e.into_inner());
        let mut layer_buffers = r.layer_buffers.lock().unwrap_or_else(|e| e.into_inner());
        let mut pictures = r.pictures.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(t) = tilt.filter(|t| t.camera.pitch != 0.0) {
            let u = BackdropUniforms::new(&camera, size, ppp, scene.clear, t);
            let uniforms = owned_buffer(
                device,
                &wgpu::util::BufferInitDescriptor {
                    label: Some("mapgpu_backdrop_uniforms"),
                    contents: bytemuck::bytes_of(&u),
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                },
            );
            let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("mapgpu_backdrop_bind"),
                layout: &r.backdrop_layout,
                entries: &[wgpu::BindGroupEntry { binding: 0, resource: uniforms.as_entire_binding() }],
            });
            draws.push(SceneDraw::Backdrop { uniforms, bind });
        }
        for (i, cmd) in scene.cmds.iter().enumerate() {
            let clip = scene.clips.get(i).copied().unwrap_or(CmdClip::ALL);
            match cmd {
                DrawCmd::Mesh { origin, vertices, indices, square } => {
                    if indices.is_empty() {
                        continue;
                    }
                    let uniforms = CmdUniforms::new(&camera, size, ppp, *origin, tilt, clip).in_square(*square);
                    let uniforms = owned_buffer(
                        device,
                        &wgpu::util::BufferInitDescriptor {
                            label: Some("mapgpu_cmd_uniforms"),
                            contents: bytemuck::bytes_of(&uniforms),
                            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                        },
                    );
                    let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("mapgpu_mesh_bind"),
                        layout: &r.cmd_layout,
                        entries: &[
                            wgpu::BindGroupEntry { binding: 0, resource: uniforms.as_entire_binding() },
                            wgpu::BindGroupEntry { binding: 1, resource: r.templates.as_entire_binding() },
                        ],
                    });
                    draws.push(SceneDraw::Mesh {
                        vertices: layer_buffers.buffer(device, vertices, "mapgpu_mesh_vertices", wgpu::BufferUsages::VERTEX),
                        indices: layer_buffers.buffer(device, indices, "mapgpu_mesh_indices", wgpu::BufferUsages::INDEX),
                        index_count: indices.len() as u32,
                        uniforms,
                        bind,
                        origin: *origin,
                        clip,
                        square: *square,
                    });
                }
                DrawCmd::Points { origin, instances } => {
                    if instances.is_empty() {
                        continue;
                    }
                    let uniforms = CmdUniforms::new(&camera, size, ppp, *origin, tilt, clip);
                    let uniforms = owned_buffer(
                        device,
                        &wgpu::util::BufferInitDescriptor {
                            label: Some("mapgpu_cmd_uniforms"),
                            contents: bytemuck::bytes_of(&uniforms),
                            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                        },
                    );
                    let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("mapgpu_points_bind"),
                        layout: &r.cmd_layout,
                        entries: &[
                            wgpu::BindGroupEntry { binding: 0, resource: uniforms.as_entire_binding() },
                            wgpu::BindGroupEntry { binding: 1, resource: r.templates.as_entire_binding() },
                        ],
                    });
                    draws.push(SceneDraw::Points {
                        instances: layer_buffers.buffer(device, instances, "mapgpu_point_instances", wgpu::BufferUsages::VERTEX),
                        count: instances.len() as u32,
                        uniforms,
                        bind,
                        origin: *origin,
                        clip,
                    });
                }
                DrawCmd::Extrusion { origin, vertices, indices, shadows } => {
                    if indices.is_empty() {
                        continue;
                    }
                    let uniforms = CmdUniforms::new(&camera, size, ppp, *origin, tilt, clip);
                    let uniforms = owned_buffer(
                        device,
                        &wgpu::util::BufferInitDescriptor {
                            label: Some("mapgpu_cmd_uniforms"),
                            contents: bytemuck::bytes_of(&uniforms),
                            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                        },
                    );
                    let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("mapgpu_extrude_bind"),
                        layout: &r.cmd_layout,
                        entries: &[
                            wgpu::BindGroupEntry { binding: 0, resource: uniforms.as_entire_binding() },
                            wgpu::BindGroupEntry { binding: 1, resource: r.templates.as_entire_binding() },
                        ],
                    });
                    draws.push(SceneDraw::Extrusion {
                        vertices: owned_buffer(
                            device,
                            &wgpu::util::BufferInitDescriptor {
                                label: Some("mapgpu_extrude_vertices"),
                                contents: bytemuck::cast_slice(vertices),
                                usage: wgpu::BufferUsages::VERTEX,
                            },
                        ),
                        indices: owned_buffer(
                            device,
                            &wgpu::util::BufferInitDescriptor {
                                label: Some("mapgpu_extrude_indices"),
                                contents: bytemuck::cast_slice(indices),
                                usage: wgpu::BufferUsages::INDEX,
                            },
                        ),
                        index_count: indices.len() as u32,
                        uniforms,
                        bind,
                        origin: *origin,
                        clip,
                        shadows: *shadows,
                    });
                }
                DrawCmd::Image { pixmap, opacity } => {
                    let texture = pictures.texture(device, queue, r, pixmap);
                    let uniform = owned_buffer(
                        device,
                        &wgpu::util::BufferInitDescriptor {
                            label: Some("mapgpu_image_opacity"),
                            contents: bytemuck::cast_slice(&[
                                if opacity.is_finite() { opacity.clamp(0.0, 1.0) } else { 1.0 },
                                0.0,
                                0.0,
                                0.0,
                            ]),
                            usage: wgpu::BufferUsages::UNIFORM,
                        },
                    );
                    let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("mapgpu_image_opacity"),
                        layout: &r.opacity_layout,
                        entries: &[wgpu::BindGroupEntry { binding: 1, resource: uniform.as_entire_binding() }],
                    });
                    draws.push(SceneDraw::Image { texture, opacity: bind, _opacity: uniform, opacity_value: *opacity });
                    has_images = true;
                }
                DrawCmd::LiveTiles { archive_revision, .. } => {
                    draws.push(SceneDraw::LiveTiles { n: live.len() });
                    live.extend(live_layer(cmd));
                    live_archive_revision = live_archive_revision.max(*archive_revision);
                }
                DrawCmd::Tiles { origin, tiles } => {
                    let mut vertices = Vec::with_capacity(tiles.len() * 6);
                    let mut textures = Vec::with_capacity(tiles.len());
                    for q in tiles {
                        if let Some((bind, texture)) = tile_textures.bind(device, queue, r, q) {
                            textures.push((vertices.len() as u32, bind, texture));
                            vertices.extend(tile_vertices(q));
                        }
                    }
                    if textures.is_empty() {
                        continue;
                    }
                    let uniforms = CmdUniforms::new(&camera, size, ppp, *origin, tilt, clip);
                    let uniforms = owned_buffer(
                        device,
                        &wgpu::util::BufferInitDescriptor {
                            label: Some("mapgpu_cmd_uniforms"),
                            contents: bytemuck::bytes_of(&uniforms),
                            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                        },
                    );
                    let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("mapgpu_tiles_bind"),
                        layout: &r.cmd_layout,
                        entries: &[
                            wgpu::BindGroupEntry { binding: 0, resource: uniforms.as_entire_binding() },
                            wgpu::BindGroupEntry { binding: 1, resource: r.templates.as_entire_binding() },
                        ],
                    });
                    draws.push(SceneDraw::Tiles {
                        vertices: owned_buffer(
                            device,
                            &wgpu::util::BufferInitDescriptor {
                                label: Some("mapgpu_tile_vertices"),
                                contents: bytemuck::cast_slice(&vertices),
                                usage: wgpu::BufferUsages::VERTEX,
                            },
                        ),
                        textures,
                        uniforms,
                        bind,
                        origin: *origin,
                        clip,
                    });
                    has_tiles = true;
                }
                DrawCmd::TileMeshes { tiles } => {
                    let tile_draws: Vec<MeshTileDraw> = tiles
                        .iter()
                        .map(|t| {
                            let (vertices, indices) = tile_meshes.buffers(device, &t.mesh);
                            let u = TileMeshUniforms::new(&camera, camera.res, size, ppp, t, tilt);
                            let uniforms = owned_buffer(
                                device,
                                &wgpu::util::BufferInitDescriptor {
                                    label: Some("mapgpu_tile_mesh_uniforms"),
                                    contents: bytemuck::bytes_of(&u),
                                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                                },
                            );
                            let patterns = tile_meshes.sheet(device, queue, t.mesh.patterns.as_ref());
                            let view = patterns.create_view(&wgpu::TextureViewDescriptor::default());
                            let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                                label: Some("mapgpu_tile_mesh_bind"),
                                layout: &r.tile_mesh_layout,
                                entries: &[
                                    wgpu::BindGroupEntry { binding: 0, resource: uniforms.as_entire_binding() },
                                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&view) },
                                ],
                            });
                            MeshTileDraw {
                                mesh: t.mesh.clone(),
                                tile: t.clone(),
                                vertices,
                                indices,
                                uniforms,
                                made_at: camera.res,
                                _patterns: patterns,
                                bind,
                            }
                        })
                        .collect();
                    if !tile_draws.is_empty() {
                        let zoom = std::sync::atomic::AtomicU32::new(camera_zoom(&camera).to_bits());
                        draws.push(SceneDraw::TileMeshes { tiles: tile_draws, zoom });
                    }
                }
            }
        }
        tile_textures.end_scene();
        tile_meshes.end_scene();
        layer_buffers.end_scene();
        pictures.end_scene();
        let tiles_live =
            !live.is_empty() && !has_images && !has_tiles && !scene.cmds.iter().any(|c| matches!(c, DrawCmd::TileMeshes { .. }));
        let reach = gpu_scene::reach(&scene.cmds);
        Some(SceneBuffers {
            draws,
            clear: scene.clear,
            size,
            ppp,
            has_images,
            has_tiles,
            tilt: scene.tilt,
            shown: std::sync::Mutex::new(camera),
            camera_rev: std::sync::atomic::AtomicU64::new(0),
            live,
            tiles_live,
            reach,
            live_archive_revision,
        })
    }

    /// Rewrites every command's camera uniforms for a moved camera — pan/zoom without
    /// re-tessellation (meshes re-project in the vertex shader). wgpu buffer writes go through
    /// the queue, so `&self` suffices. Callers check `has_images` first: image runs don't
    /// re-project and need a full re-render.
    pub(crate) fn set_camera(&self, queue: &wgpu::Queue, cam: &Camera) {
        *self.shown.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = *cam;
        self.camera_rev.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        for d in &self.draws {
            let (uniforms, origin, clip, square) = match d {
                SceneDraw::Mesh { uniforms, origin, clip, square, .. } => (uniforms, origin, clip, *square),
                SceneDraw::Points { uniforms, origin, clip, .. }
                | SceneDraw::Extrusion { uniforms, origin, clip, .. }
                | SceneDraw::Tiles { uniforms, origin, clip, .. } => (uniforms, origin, clip, None),
                SceneDraw::Backdrop { uniforms, .. } => {
                    if let Some(t) = &self.tilt {
                        let u = BackdropUniforms::new(cam, self.size, self.ppp, self.clear, t);
                        queue.write_buffer(uniforms, 0, bytemuck::bytes_of(&u));
                    }
                    continue;
                }
                SceneDraw::TileMeshes { tiles, zoom } => {
                    zoom.store(camera_zoom(cam).to_bits(), std::sync::atomic::Ordering::Relaxed);
                    for t in tiles {
                        let u = TileMeshUniforms::new(cam, t.made_at, self.size, self.ppp, &t.tile, self.tilt.as_ref());
                        queue.write_buffer(&t.uniforms, 0, bytemuck::bytes_of(&u));
                    }
                    continue;
                }
                SceneDraw::Image { .. } | SceneDraw::LiveTiles { .. } => continue,
            };
            let u = CmdUniforms::new(cam, self.size, self.ppp, *origin, self.tilt.as_ref(), *clip).in_square(square);
            queue.write_buffer(uniforms, 0, bytemuck::bytes_of(&u));
        }
    }
}

/// Draws the scene inside egui's render pass (painter's algorithm; no depth).
pub(crate) struct SceneCallback {
    pub renderer: Arc<GpuMapRenderer>,
    pub buffers: Arc<SceneBuffers>,
    /// The offscreen MSAA target, persistent across frames (recreated on size changes).
    pub target: Arc<std::sync::Mutex<Option<SceneTarget>>>,
    /// The part of the cached picture in the current view. Keeping the callback's viewport
    /// fixed avoids egui clamping oversized/shifted viewports to the window and stretching it.
    pub uv: egui::Rect,
    /// The scene's live tile layers placed for this frame.
    pub live: Option<LiveFrame>,
    /// Asked to draw again when pictures are left to upload.
    pub repaint: Option<egui::Context>,
}

/// The draw loop, shared by the egui paint callback and the offscreen parity harness.
fn paint_draws(renderer: &GpuMapRenderer, draws: &[SceneDraw], rp: &mut wgpu::RenderPass<'_>) {
    for d in draws {
        match d {
            SceneDraw::Mesh { vertices, indices, index_count, bind, square: None, .. } => {
                rp.set_pipeline(&renderer.mesh_pipeline);
                rp.set_bind_group(0, bind, &[]);
                rp.set_vertex_buffer(0, vertices.slice(..));
                rp.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
                rp.draw_indexed(0..*index_count, 0, 0..1);
            }
            // A tile's mesh: its square marks the stencil, the mesh draws only there, and the
            // square clears it again for what comes next.
            SceneDraw::Mesh { vertices, indices, index_count, bind, square: Some(_), .. } => {
                rp.set_bind_group(0, bind, &[]);
                rp.set_pipeline(&renderer.mesh_square_pipeline);
                rp.set_stencil_reference(MESH_SQUARE_BIT);
                rp.draw(0..6, 0..1);
                rp.set_pipeline(&renderer.mesh_in_square_pipeline);
                rp.set_vertex_buffer(0, vertices.slice(..));
                rp.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
                rp.draw_indexed(0..*index_count, 0, 0..1);
                rp.set_pipeline(&renderer.mesh_square_pipeline);
                rp.set_stencil_reference(0);
                rp.draw(0..6, 0..1);
            }
            SceneDraw::Points { instances, count, bind, .. } => {
                rp.set_pipeline(&renderer.point_pipeline);
                rp.set_bind_group(0, bind, &[]);
                rp.set_vertex_buffer(0, instances.slice(..));
                rp.draw(0..TEMPLATE_VERTS as u32, 0..*count);
            }
            SceneDraw::Extrusion { vertices, indices, index_count, bind, shadows, .. } => {
                rp.set_pipeline(if *shadows { &renderer.shadow_pipeline } else { &renderer.extrude_pipeline });
                rp.set_bind_group(0, bind, &[]);
                rp.set_vertex_buffer(0, vertices.slice(..));
                rp.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
                rp.draw_indexed(0..*index_count, 0, 0..1);
            }
            SceneDraw::Backdrop { bind, .. } => {
                rp.set_pipeline(&renderer.backdrop_pipeline);
                rp.set_bind_group(0, bind, &[]);
                rp.draw(0..6, 0..1);
            }
            SceneDraw::Image { texture, opacity, .. } => {
                rp.set_pipeline(&renderer.image_pipeline);
                rp.set_bind_group(0, &texture.bind, &[]);
                rp.set_bind_group(1, opacity, &[]);
                rp.draw(0..6, 0..1);
            }
            SceneDraw::TileMeshes { tiles, zoom, .. } => {
                let zoom = f32::from_bits(zoom.load(std::sync::atomic::Ordering::Relaxed));
                // Each tile's square marks the stencil with its number, its mesh draws only
                // there, and the squares clear it again for what comes next (a byte holds 255).
                for batch in tiles.chunks(255) {
                    let squares = |rp: &mut wgpu::RenderPass<'_>, mark: bool| {
                        rp.set_pipeline(&renderer.tile_square_pipeline);
                        for (i, t) in batch.iter().enumerate() {
                            rp.set_stencil_reference(if mark { i as u32 + 1 } else { 0 });
                            rp.set_bind_group(0, &t.bind, &[]);
                            rp.draw(0..6, 0..1);
                        }
                    };
                    squares(rp, true);
                    rp.set_pipeline(&renderer.tile_mesh_pipeline);
                    for (i, t) in batch.iter().enumerate() {
                        rp.set_stencil_reference(i as u32 + 1);
                        rp.set_bind_group(0, &t.bind, &[]);
                        rp.set_vertex_buffer(0, t.vertices.slice(..));
                        rp.set_index_buffer(t.indices.slice(..), wgpu::IndexFormat::Uint32);
                        for run in t.mesh.shown(zoom) {
                            rp.draw_indexed(run, 0, 0..1);
                        }
                    }
                    squares(rp, false);
                }
            }
            SceneDraw::LiveTiles { n } => renderer.live.lock().unwrap_or_else(|e| e.into_inner()).paint(*n, rp),
            SceneDraw::Tiles { vertices, textures, bind, .. } => {
                rp.set_pipeline(&renderer.tile_pipeline);
                rp.set_bind_group(0, bind, &[]);
                rp.set_vertex_buffer(0, vertices.slice(..));
                for (first, texture, _) in textures {
                    rp.set_bind_group(1, texture, &[]);
                    rp.draw(*first..first + 6, 0..1);
                }
            }
        }
    }
}

impl CallbackTrait for SceneCallback {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _screen_descriptor: &egui_wgpu::ScreenDescriptor,
        egui_encoder: &mut wgpu::CommandEncoder,
        _callback_resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let w = (self.buffers.size[0] * f64::from(self.buffers.ppp)).round() as u32;
        let h = (self.buffers.size[1] * f64::from(self.buffers.ppp)).round() as u32;
        let mut guard = self.target.lock().unwrap_or_else(|e| e.into_inner());
        if guard.as_ref().map(|t| t.size) != Some([w, h]) {
            *guard = SceneTarget::new(device, &self.renderer, [w, h]);
        }
        if let Some(f) = &self.live {
            let backlog =
                self.renderer.live.lock().unwrap_or_else(|e| e.into_inner()).update(device, queue, &f.layers, &f.camera, self.buffers.size);
            self.renderer.live_backlog.store(backlog.uploads, std::sync::atomic::Ordering::Relaxed);
            // The view asked for this frame before these uploads were known: the next is asked here.
            if backlog.uploads
                && let Some(ctx) = &self.repaint
            {
                ctx.request_repaint();
            }
        }
        if let Some(tgt) = guard.as_mut() {
            queue.write_buffer(
                &tgt.blit_uniforms,
                0,
                bytemuck::cast_slice(&[self.uv.min.x, self.uv.min.y, self.uv.width(), self.uv.height()]),
            );
            let cam_rev = self.buffers.camera_rev.load(std::sync::atomic::Ordering::Relaxed);
            let buf_ptr = Arc::as_ptr(&self.buffers) as usize;
            let unchanged = self.live.is_none()
                && tgt.rendered.as_ref().is_some_and(|(w, ptr, rev)| *ptr == buf_ptr && *rev == cam_rev && w.strong_count() > 0);
            if unchanged {
                #[cfg(test)]
                LAST_PREPARE.set(PrepareStats { skipped: true, reused_under: false, reused_over: false });
            } else {
                record_scene_cached(device, &self.renderer, &self.buffers, self.live.is_some(), tgt, egui_encoder);
                tgt.rendered = self.live.is_none().then(|| (Arc::downgrade(&self.buffers), buf_ptr, cam_rev));
            }
        }
        Vec::new()
    }

    fn paint(&self, _info: egui::PaintCallbackInfo, rp: &mut wgpu::RenderPass<'static>, _res: &CallbackResources) {
        let guard = self.target.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tgt) = guard.as_ref() {
            rp.set_pipeline(&self.renderer.blit_pipeline);
            rp.set_bind_group(0, &tgt.resolve_bind, &[]);
            rp.set_bind_group(1, &tgt.blit_bind, &[]);
            rp.draw(0..6, 0..1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_engine::geom::Coord;
    use rustgis_engine::render::gpu_scene::{MeshVertex, PointInstance};

    fn assert_matches_to_screen(cam: Camera, w: f64, h: f64, p: Coord, origin: [f64; 2]) {
        let m = view_proj(&cam, w, h, origin);
        let (vx, vy) = ((p.x - origin[0]) as f32, (p.y - origin[1]) as f32);
        let cx = f64::from(m[0][0] * vx + m[3][0]);
        let cy = f64::from(m[1][1] * vy + m[3][1]);
        let (gx, gy) = ((cx + 1.0) * 0.5 * w, (1.0 - cy) * 0.5 * h);
        let (ex, ey) = cam.to_screen(p, w, h);
        assert!((gx - ex).abs() < 0.01 && (gy - ey).abs() < 0.01, "gpu ({gx},{gy}) vs cpu ({ex},{ey})");
    }

    /// A command drawn `px` times as large (a long band's, `CmdClip::px`) widens its strokes and
    /// markers in the uniforms, so its mesh, which the CPU side keeps, is drawn as it is.
    #[test]
    fn a_commands_pixel_factor_sizes_its_strokes_and_markers() {
        let cam = Camera { center: Coord::new(0.0, 0.0), res: 10.0, bearing: 0.0, pitch: 0.0 };
        let plain = CmdUniforms::new(&cam, [800.0, 600.0], 2.0, [0.0, 0.0], None, CmdClip::ALL);
        let large = CmdUniforms::new(&cam, [800.0, 600.0], 2.0, [0.0, 0.0], None, CmdClip { px: 2.5, ..CmdClip::ALL });
        assert!((large.params[0] - plain.params[0] * 2.5).abs() < 1e-6, "strokes");
        assert!(
            (large.viewport[0] * 2.5 - plain.viewport[0]).abs() < 1e-3 && (large.viewport[1] * 2.5 - plain.viewport[1]).abs() < 1e-3,
            "markers"
        );
        assert_eq!(large.params[1..], plain.params[1..]);
        assert_eq!(large.viewport[2..], plain.viewport[2..]);
    }

    #[test]
    fn matches_to_screen() {
        // World view, a city zoom, and a custom-projection's units (e.g. UTM metres).
        assert_matches_to_screen(Camera::world(), 1280.0, 720.0, Coord::new(2_611_702.0, 8_565_456.0), [0.0, 2_000_000.0]);
        let city = Camera { center: Coord::new(2_000_000.0, 6_000_000.0), res: 150.0, bearing: 0.0, pitch: 0.0 };
        assert_matches_to_screen(city, 1280.0, 720.0, Coord::new(2_013_400.0, 5_991_100.0), [2_000_000.0, 6_000_000.0]);
        let utm = Camera { center: Coord::new(500_000.0, 4_600_000.0), res: 25.0, bearing: 0.0, pitch: 0.0 };
        assert_matches_to_screen(utm, 800.0, 600.0, Coord::new(500_312.0, 4_599_511.0), [500_000.0, 4_600_000.0]);
    }

    #[test]
    fn origin_off_center_shifts_clip() {
        // A vertex 100 units right of the origin, origin 1000 units right of the camera:
        // clip.x = (100 + 1000) * 2/(res*w) = 1100 * 0.002.
        let cam = Camera { center: Coord::new(0.0, 0.0), res: 10.0, bearing: 0.0, pitch: 0.0 };
        let m = view_proj(&cam, 100.0, 100.0, [1000.0, 0.0]);
        let clip_x = f64::from(m[0][0] * 100.0 + m[3][0]);
        assert!((clip_x - 2.2).abs() < 1e-5);
    }

    #[test]
    fn marker_displacement_is_pixels_to_clip() {
        // 4 px radius at a 1280x720 viewport: 8 px of NDC width-2 → 8/1280*2.
        let [dx, dy] = marker_displace([1.0, -1.0], 4.0, [1280.0, 720.0]);
        assert!((dx - 0.00625).abs() < 1e-6);
        assert!(dy > 0.0, "template y is screen-down, clip y is up");
    }

    #[test]
    fn marker_templates_match_cpu_shapes() {
        let t = marker_templates();
        // Circle: 24 fan triangles = 72 vertices filling the slot, on the unit ring or centre.
        assert!(t[1][0].abs() + t[1][1].abs() > 0.9, "circle starts on the unit ring");
        // Square: 4 triangles = 12 vertices, then centre padding.
        let sq = &t[TEMPLATE_VERTS..TEMPLATE_VERTS + 12];
        assert!(sq.iter().any(|p| p[0] == 0.9 && p[1] == 0.9));
        assert!(t[TEMPLATE_VERTS + 12..2 * TEMPLATE_VERTS].iter().all(|p| *p == [0.0; 4]), "padding stays at the centre");
        // Star's top point (y-down): (0, -1.2).
        let star = &t[4 * TEMPLATE_VERTS..5 * TEMPLATE_VERTS];
        assert!(star.iter().any(|p| (p[1] + 1.2).abs() < 1e-6), "star top point");
    }

    /// GPU tests run one at a time because Mesa EGL can stall when entered concurrently.
    fn one_at_a_time() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A headless wgpu render state (the egui_kittest recipe). `None` on hosts without any
    /// adapter — CI without a GPU skips these tests.
    fn headless_render_state() -> Option<RenderState> {
        headless_render_state_on(wgpu::Backends::all())
    }

    /// `backends` selects the wgpu backends; the web app is GL-forced (`apps/rustgis-web`),
    /// so the suite also runs the world sample over GL.
    fn headless_render_state_on(backends: wgpu::Backends) -> Option<RenderState> {
        let setup = egui_wgpu::WgpuSetup::CreateNew({
            let mut s = egui_wgpu::WgpuSetupCreateNew::without_display_handle();
            s.instance_descriptor.backends = backends;
            s
        });
        let instance = pollster::block_on(setup.new_instance());
        pollster::block_on(egui_wgpu::RenderState::create(
            &egui_wgpu::WgpuConfiguration { wgpu_setup: setup, ..Default::default() },
            &instance,
            None,
            egui_wgpu::RendererOptions::PREDICTABLE,
        ))
        .ok()
    }

    /// A one-tile red MBTiles archive at `path`.
    fn red_mbtiles(path: &std::path::Path) {
        let mut red = rustgis_engine::render::Pixmap::new(256, 256).unwrap();
        red.data_mut().as_chunks_mut::<4>().0.fill([255, 0, 0, 255]);
        let c = rusqlite::Connection::open(path).unwrap();
        c.execute_batch(
            "CREATE TABLE metadata (name text, value text); CREATE TABLE tiles (zoom_level integer, tile_column integer, tile_row integer, tile_data blob);
             INSERT INTO metadata VALUES ('name', 'Red'), ('format', 'png'), ('minzoom', '0'), ('maxzoom', '0');",
        )
        .unwrap();
        c.execute("INSERT INTO tiles VALUES (0, 0, 0, ?1)", [red.encode_png().unwrap()]).unwrap();
    }

    /// `at` linked into `protected`, as another process may: a symbolic link to a file there on
    /// Unix, a junction to the folder (which any user can make) on Windows.
    fn link_into(protected: &std::path::Path, at: &std::path::Path) {
        #[cfg(unix)]
        {
            std::fs::write(protected.join("settings.json"), "{}").unwrap();
            std::os::unix::fs::symlink(protected.join("settings.json"), at).unwrap();
        }
        #[cfg(windows)]
        {
            let made = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(at).arg(protected).output().unwrap();
            assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
        }
    }

    /// Removes a link made by [`link_into`] before its folder, so nothing is removed through it.
    fn unlink(at: &std::path::Path) {
        #[cfg(unix)]
        let _ = std::fs::remove_file(at);
        #[cfg(windows)]
        let _ = std::fs::remove_dir(at);
    }

    /// A live tile layer is placed, and its tiles read, for each frame under the open guard its
    /// layer kept, as the map's scene hands it on: an archive an agent's run added, with a file
    /// SQLite keeps beside it linked into a protected folder since, says why it draws nothing.
    #[test]
    fn a_live_layers_archive_is_read_under_the_guard_its_layer_kept() {
        use rustgis_engine::{
            data::open_guard::{Guard, with_guard},
            map::{Map, TileKind, TileLayer},
            render::{self, Backend, RenderOutput, View},
        };
        let dir = std::env::temp_dir().join(format!("rustgis-live-guard-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (protected, ordinary) = (dir.join("protected"), dir.join("ordinary"));
        std::fs::create_dir_all(&protected).unwrap();
        std::fs::create_dir_all(&ordinary).unwrap();
        // Resolved, as the guard's roots are.
        let protected = protected.canonicalize().unwrap();
        let path = ordinary.join("red.mbtiles");
        red_mbtiles(&path);
        let guard = Guard::new(vec![protected.clone()], std::slice::from_ref(&path), "run it yourself in RustGIS");
        let mut m = Map::new("Map");
        m.graticule = false;
        m.tiles.push(with_guard(Some(guard), || TileLayer::new("Red", TileKind::MbTiles, path.display().to_string())));
        let url = m.tiles[0].url.clone();
        let view = View { width: 128.0, height: 128.0, pixels_per_point: 1.0, camera: Camera::world(), sky: false };
        // The scene the map view draws, once the archive's metadata is in: the layer left live.
        let mut live = Vec::new();
        for _ in 0..100 {
            let Some(RenderOutput::Gpu(scene)) = render::render_backend(&mut m, &view, Backend::GpuLive) else { panic!("gpu scene") };
            live = scene.cmds.iter().filter_map(live_layer).collect();
            if !live.is_empty() {
                break;
            }
            render::rustgis_tiles::cache::wait(std::time::Duration::from_millis(100));
        }
        assert_eq!(live.len(), 1, "the layer is left live");
        // Linked since, and the archive read again from scratch, as a frame of a later scene.
        let journal = ordinary.join("red.mbtiles-journal");
        link_into(&protected, &journal);
        render::rustgis_tiles::cache::reload_archive(&url);
        let scene = SceneBuffers {
            draws: Vec::new(),
            clear: [0.0; 4],
            size: [128.0, 128.0],
            ppp: 1.0,
            has_images: false,
            has_tiles: false,
            tilt: None,
            shown: std::sync::Mutex::new(Camera::world()),
            camera_rev: std::sync::atomic::AtomicU64::new(0),
            live,
            tiles_live: true,
            reach: 0.0,
            live_archive_revision: render::rustgis_tiles::cache::archive_revision([url.as_str()]),
        };
        let mut errors = Vec::new();
        for _ in 0..100 {
            let (frame, pending, declined) = scene.live_frame(Camera::world()).unwrap();
            errors = frame.tile_errors;
            // Said why, or drawn (its metadata read, and its tile in).
            if !errors.is_empty() || !(pending || declined || frame.layers.iter().all(Vec::is_empty)) {
                break;
            }
            render::rustgis_tiles::cache::wait(std::time::Duration::from_millis(100));
        }
        unlink(&journal);
        rustgis_engine::data::mbtiles::close(&path);
        let _ = std::fs::remove_dir_all(&dir);
        let refused = format!("{} is in, or links into, RustGIS's own settings, data or plugin folders", journal.display());
        assert!(errors.iter().any(|e| e.contains(&refused)), "{errors:?}");
    }

    /// A live layer's frame says the elevation tiles that drew nothing once they have all come,
    /// under the kind a drawing of the whole map says them under (#5269).
    #[test]
    #[expect(clippy::disallowed_methods, reason = "a thread the system refuses fails the test, as it should")]
    fn a_live_layers_frame_says_its_elevation_gaps() {
        use rustgis_engine::{
            data::loss::LossCode,
            map::{TileKind, TileLayer},
            render,
        };
        use std::io::{Read, Write};
        // No other test's fetcher answers for the server below.
        let _turn = crate::fetching::turn();
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.local_addr().unwrap());
        let style = serde_json::json!({"version": 8,
            "sources": {"dem": {"type": "raster-dem", "maxzoom": 0, "tiles": [format!("{base}/{{z}}/{{x}}/{{y}}.png")]}},
            "layers": [{"id": "dem", "type": "raster", "source": "dem"}]})
        .to_string();
        std::thread::spawn(move || {
            // The style and its one elevation tile.
            for mut stream in server.incoming().take(2).flatten() {
                let (mut request, mut part) = (Vec::new(), [0; 2048]);
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    let Ok(n @ 1..) = stream.read(&mut part) else { break };
                    request.extend_from_slice(&part[..n]);
                }
                let (status, body) =
                    if request.starts_with(b"GET /style.json ") { ("200 OK", style.as_str()) } else { ("500 Internal Server Error", "") };
                let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        let layer = TileLayer::new("Relief", TileKind::Style, format!("{base}/style.json"));
        let scene = SceneBuffers {
            draws: Vec::new(),
            clear: [0.0; 4],
            size: [128.0, 128.0],
            ppp: 1.0,
            has_images: false,
            has_tiles: false,
            tilt: None,
            shown: std::sync::Mutex::new(Camera::world()),
            camera_rev: std::sync::atomic::AtomicU64::new(0),
            live: vec![(layer.name.clone(), render::tile_spec(&layer), 1.0, layer.open_guard.clone(), 3)],
            tiles_live: true,
            reach: 0.0,
            live_archive_revision: render::rustgis_tiles::cache::archive_revision([]),
        };
        let mut said = Vec::new();
        for _ in 0..200 {
            let (frame, pending, _) = scene.live_frame(Camera::world()).unwrap();
            said = frame.elevation;
            if !said.is_empty() {
                assert!(!pending);
                break;
            }
            render::rustgis_tiles::cache::wait(std::time::Duration::from_millis(100));
        }
        let [(kind, note)] = said.as_slice() else { panic!("{said:?}") };
        assert!(kind.ends_with("\x003\0Relief"), "{kind:?}");
        assert_eq!(note.loss, Some(LossCode::DroppedRasterTiles));
        assert!(note.text.starts_with("Relief: 1 raster tile in view"), "{}", note.text);
    }

    #[test]
    fn live_archive_pixels_cannot_outlive_their_scenes_credits() {
        use rustgis_engine::{
            map::{TileKind, TileLayer},
            render,
        };
        let layer = TileLayer::new("Archive", TileKind::PmTiles, "/live-scene-revision.pmtiles");
        let revision = render::rustgis_tiles::cache::archive_revision([layer.url.as_str()]);
        let scene = SceneBuffers {
            draws: Vec::new(),
            clear: [0.0; 4],
            size: [128.0, 128.0],
            ppp: 1.0,
            has_images: false,
            has_tiles: false,
            tilt: None,
            shown: std::sync::Mutex::new(Camera::world()),
            camera_rev: std::sync::atomic::AtomicU64::new(0),
            live: vec![(layer.name.clone(), render::tile_spec(&layer), 1.0, layer.open_guard.clone(), 0)],
            tiles_live: true,
            reach: 0.0,
            live_archive_revision: revision,
        };
        render::rustgis_tiles::cache::reload_archive(&layer.url);
        let (frame, pending, declined) = scene.live_frame(Camera::world()).unwrap();
        assert!(declined && !pending && frame.layers.is_empty(), "redraw the scene instead of placing new pixels under its old credits");
    }

    #[test]
    fn commands_over_device_limits_are_declined() {
        let limits = wgpu::Limits { max_buffer_size: 1024, max_texture_dimension_2d: 2048, ..Default::default() };
        let mesh = |nv: usize, ni: usize| DrawCmd::Mesh {
            origin: [0.0, 0.0],
            vertices: Arc::new(vec![
                MeshVertex { position: [0.0, 0.0], normal: [0.0, 0.0], color: [0.0; 4], stroke_px: 0.0, _pad: 0.0 };
                nv
            ]),
            indices: Arc::new(vec![0u32; ni]),
            square: None,
        };
        assert!(cmd_fits(&limits, &mesh(4, 6)), "small mesh fits");
        assert!(!cmd_fits(&limits, &mesh(100, 6)), "a vertex buffer over max_buffer_size declines");
        assert!(!cmd_fits(&limits, &mesh(4, 300)), "an index buffer over max_buffer_size declines");
        assert!(
            !cmd_fits(
                &limits,
                &DrawCmd::Image { pixmap: Arc::new(rustgis_engine::render::Pixmap::new(2049, 2).expect("pixmap")), opacity: 1.0 }
            ),
            "an image over max_texture_dimension_2d declines"
        );
        // 0x0 and size-mismatched images are now unconstructible (Pixmap always holds w*h*4):
        // the type does the work.
        assert!(
            cmd_fits(
                &limits,
                &DrawCmd::Image { pixmap: Arc::new(rustgis_engine::render::Pixmap::new(2, 2).expect("pixmap")), opacity: 1.0 }
            ),
            "a valid 2x2 image fits"
        );
    }

    /// A buffer made with its contents holds them, padded as wgpu pads it, empty ones included
    /// (#1777: made without `create_buffer_init`, which panics when the card has no room).
    #[test]
    fn buffers_are_made_with_their_contents() {
        let _serial = one_at_a_time();
        let Some(rs) = headless_render_state() else { return };
        let usage = wgpu::BufferUsages::COPY_SRC;
        let made = buffer_init(&rs.device, &wgpu::util::BufferInitDescriptor { label: None, contents: &[1, 2, 3, 4, 5], usage });
        assert_eq!(made.size(), 8);
        assert_eq!(buffer_init(&rs.device, &wgpu::util::BufferInitDescriptor { label: None, contents: &[], usage }).size(), 0);
        let back = rs.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 8,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = rs.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        enc.copy_buffer_to_buffer(&made, 0, &back, 0, 8);
        rs.queue.submit(Some(enc.finish()));
        let slice = back.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        rs.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None }).unwrap();
        rx.recv().unwrap().unwrap();
        assert_eq!(&slice.get_mapped_range().unwrap()[..], &[1, 2, 3, 4, 5, 0, 0, 0]);
        // A buffer that can't be made (here a usage wgpu refuses, as it refuses one the card has
        // no room for) comes back invalid, without the panic; its error is captured here, as the
        // device's handler would otherwise be given it.
        let scope = rs.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let refused = wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::VERTEX;
        let _ = buffer_init(&rs.device, &wgpu::util::BufferInitDescriptor { label: None, contents: &[1, 2, 3, 4], usage: refused });
        assert!(pollster::block_on(scope.pop()).is_some(), "the error is reported");
    }

    #[test]
    fn gpu_renderer_constructs_and_uploads_headless() {
        let _serial = one_at_a_time();
        let Some(rs) = headless_render_state() else { return };
        let r = GpuMapRenderer::new(&rs);
        // A tiny scene uploads: one triangle, one marker instance, one CPU image.
        let v =
            |x: f32, y: f32| MeshVertex { position: [x, y], normal: [0.0, 0.0], color: [1.0, 0.0, 0.0, 1.0], stroke_px: 0.0, _pad: 0.0 };
        let scene = GpuScene {
            clear: [0.0, 0.0, 0.0, 1.0],
            cmds: vec![
                DrawCmd::Mesh {
                    origin: [0.0, 0.0],
                    vertices: Arc::new(vec![v(0.0, 0.0), v(100.0, 0.0), v(0.0, 100.0)]),
                    indices: Arc::new(vec![0, 1, 2]),
                    square: None,
                },
                DrawCmd::Points {
                    origin: [0.0, 0.0],
                    instances: Arc::new(vec![PointInstance {
                        position: [10.0, 10.0],
                        color: [0.0, 1.0, 0.0, 1.0],
                        radius_px: 4.0,
                        shape: 0,
                    }]),
                },
                DrawCmd::Image { pixmap: Arc::new(rustgis_engine::render::Pixmap::new(1, 1).expect("pixmap")), opacity: 1.0 },
            ],
            labels: vec![],
            unplaced: vec![],
            attribution: vec![],
            tiles_pending: false,
            data_pending: false,
            tile_errors: vec![],
            absent: vec![],
            partial: vec![],
            pending_in_place: vec![],
            tilt: None,
            clips: vec![],
        };
        let sb =
            SceneBuffers::from_scene(&rs.device, &rs.queue, &r, &scene, Camera::world(), [400.0, 300.0], 1.0).expect("fits the device");
        assert_eq!(sb.draws.len(), 3);
        // The next scene sharing the layers' data and pictures (layers that look as they did)
        // draws from the buffers and textures this one uploaded; new data, as a restyled layer's,
        // is uploaded again.
        let buffers = |sb: &SceneBuffers| -> Vec<usize> {
            sb.draws
                .iter()
                .flat_map(|d| match d {
                    SceneDraw::Mesh { vertices, indices, .. } => vec![Arc::as_ptr(vertices) as usize, Arc::as_ptr(indices) as usize],
                    SceneDraw::Points { instances, .. } => vec![Arc::as_ptr(instances) as usize],
                    SceneDraw::Image { texture, .. } => vec![Arc::as_ptr(texture) as usize],
                    _ => vec![],
                })
                .collect()
        };
        let again = GpuScene { cmds: scene.cmds.iter().filter_map(share).collect(), ..scene };
        let next = SceneBuffers::from_scene(&rs.device, &rs.queue, &r, &again, Camera::world(), [400.0, 300.0], 1.0).expect("fits");
        assert_eq!(buffers(&next), buffers(&sb), "shared");
        let copied = GpuScene {
            cmds: again
                .cmds
                .iter()
                .filter_map(|c| match c {
                    DrawCmd::Mesh { origin, vertices, indices, square } => Some(DrawCmd::Mesh {
                        origin: *origin,
                        vertices: Arc::new(vertices.to_vec()),
                        indices: Arc::new(indices.to_vec()),
                        square: *square,
                    }),
                    _ => share(c),
                })
                .collect(),
            ..again
        };
        let last = SceneBuffers::from_scene(&rs.device, &rs.queue, &r, &copied, Camera::world(), [400.0, 300.0], 1.0).expect("fits");
        let (was, now) = (buffers(&next), buffers(&last));
        assert!(was[0] != now[0] && was[1] != now[1] && was[2] == now[2] && was[3] == now[3], "only the mesh is uploaded again");
        // A picture placed at another opacity is the same texture; a new picture is uploaded.
        let placed = GpuScene {
            cmds: copied
                .cmds
                .iter()
                .filter_map(|c| match c {
                    DrawCmd::Image { pixmap, .. } => Some(DrawCmd::Image { pixmap: pixmap.clone(), opacity: 0.4 }),
                    _ => None,
                })
                .chain(std::iter::once(DrawCmd::Image {
                    pixmap: Arc::new(rustgis_engine::render::Pixmap::new(1, 1).expect("pixmap")),
                    opacity: 1.0,
                }))
                .collect(),
            ..copied
        };
        let again = SceneBuffers::from_scene(&rs.device, &rs.queue, &r, &placed, Camera::world(), [400.0, 300.0], 1.0).expect("fits");
        let now = buffers(&again);
        assert_eq!(now.first(), was.get(3), "the same texture at another opacity");
        assert_ne!(now.get(1), was.get(3), "a new picture uploaded");
    }

    #[test]
    fn cached_scene_target_skips_idle_and_reuses_under_and_over_runs() {
        let _serial = one_at_a_time();
        let Some(rs) = headless_render_state() else { return };
        let r = Arc::new(GpuMapRenderer::new(&rs));
        let (w, h) = (64u32, 64u32);
        let cam = Camera { center: Coord::new(0.0, 0.0), res: 1.0, bearing: 0.0, pitch: 0.0 };
        let quad = |x0: f32, y0: f32, x1: f32, y1: f32, color: [f32; 4]| {
            let v = |x: f32, y: f32| MeshVertex { position: [x, y], normal: [0.0, 0.0], color, stroke_px: 0.0, _pad: 0.0 };
            DrawCmd::Mesh {
                origin: [0.0, 0.0],
                vertices: Arc::new(vec![v(x0, y0), v(x1, y0), v(x1, y1), v(x0, y1)]),
                indices: Arc::new(vec![0, 1, 2, 0, 2, 3]),
                square: None,
            }
        };
        let make_scene = |cmds: Vec<DrawCmd>| GpuScene {
            clear: [0.1, 0.2, 0.3, 1.0],
            cmds,
            labels: vec![],
            unplaced: vec![],
            attribution: vec![],
            tiles_pending: false,
            data_pending: false,
            tile_errors: vec![],
            absent: vec![],
            partial: vec![],
            pending_in_place: vec![],
            tilt: None,
            clips: vec![],
        };
        let read_tex = |tex: &wgpu::Texture| -> Vec<u8> {
            let bytes_per_row = (w * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
            let buf = rs.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("readback"),
                size: u64::from(bytes_per_row * h),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut enc = rs.device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
            enc.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo { texture: tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                wgpu::TexelCopyBufferInfo {
                    buffer: &buf,
                    layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(bytes_per_row), rows_per_image: Some(h) },
                },
                wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            );
            rs.queue.submit([enc.finish()]);
            let slice = buf.slice(..);
            let (tx, rx) = std::sync::mpsc::channel();
            slice.map_async(wgpu::MapMode::Read, move |res| {
                let _ = tx.send(res);
            });
            rs.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None }).unwrap();
            rx.recv().unwrap().unwrap();
            let raw = slice.get_mapped_range().unwrap();
            let mut out = Vec::with_capacity((w * h * 4) as usize);
            for row in 0..h as usize {
                let start = row * bytes_per_row as usize;
                out.extend_from_slice(&raw[start..start + (w * 4) as usize]);
            }
            out
        };
        let run_prepare = |tgt: &Arc<std::sync::Mutex<Option<SceneTarget>>>, bufs: &Arc<SceneBuffers>| -> (PrepareStats, Vec<u8>) {
            let cb = SceneCallback {
                renderer: Arc::clone(&r),
                buffers: Arc::clone(bufs),
                target: Arc::clone(tgt),
                uv: egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                live: None,
                repaint: None,
            };
            let mut enc = rs.device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
            let mut resources = egui_wgpu::CallbackResources::new();
            let desc = egui_wgpu::ScreenDescriptor { size_in_pixels: [w, h], pixels_per_point: 1.0 };
            let _ = cb.prepare(&rs.device, &rs.queue, &desc, &mut enc, &mut resources);
            rs.queue.submit([enc.finish()]);
            let stats = LAST_PREPARE.get();
            let pixels = {
                let guard = tgt.lock().unwrap();
                read_tex(&guard.as_ref().unwrap().resolve_tex)
            };
            (stats, pixels)
        };
        let cold_pixels = |bufs: &SceneBuffers| -> Vec<u8> {
            let fresh = SceneTarget::new(&rs.device, &r, [w, h]).unwrap();
            let mut enc = rs.device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
            record_scene(&r, &bufs.draws, bufs.clear, &fresh, &mut enc);
            rs.queue.submit([enc.finish()]);
            read_tex(&fresh.resolve_tex)
        };

        let bottom_a = quad(-28.0, -28.0, 28.0, 28.0, [0.8, 0.1, 0.1, 1.0]);
        let mid = quad(-18.0, -18.0, 18.0, 18.0, [0.1, 0.7, 0.2, 0.8]);
        let top_a = quad(-10.0, -10.0, 10.0, 10.0, [0.1, 0.2, 0.9, 1.0]);
        let tgt = Arc::new(std::sync::Mutex::new(None));

        // Initial draw.
        let s0 = make_scene(vec![share(&bottom_a).unwrap(), share(&mid).unwrap(), share(&top_a).unwrap()]);
        let b0 = Arc::new(SceneBuffers::from_scene(&rs.device, &rs.queue, &r, &s0, cam, [f64::from(w), f64::from(h)], 1.0).unwrap());
        let (st, px) = run_prepare(&tgt, &b0);
        assert_eq!(st, PrepareStats { skipped: false, reused_under: false, reused_over: false });
        assert_eq!(px, cold_pixels(&b0));

        // Idle repaint of the exact same SceneBuffers skips record_scene.
        let (st, px2) = run_prepare(&tgt, &b0);
        assert!(st.skipped, "idle repaint must skip record_scene");
        assert_eq!(px2, px);

        // Restyle bottom layer twice: first builds `over`, second reuses `over`.
        let mut _held = Some(b0);
        for color in [[0.2, 0.8, 0.1, 1.0], [0.9, 0.7, 0.1, 1.0]] {
            let bottom = quad(-28.0, -28.0, 28.0, 28.0, color);
            let s = make_scene(vec![bottom, share(&mid).unwrap(), share(&top_a).unwrap()]);
            let b = Arc::new(SceneBuffers::from_scene(&rs.device, &rs.queue, &r, &s, cam, [f64::from(w), f64::from(h)], 1.0).unwrap());
            let (st, px) = run_prepare(&tgt, &b);
            let expected = cold_pixels(&b);
            let max_diff = px.iter().zip(&expected).map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(0);
            assert!(max_diff <= 1, "bottom restyle differed by {max_diff}");
            if color[0] > 0.5 {
                assert!(st.reused_over, "second bottom restyle should reuse cached over texture");
            }
            _held = Some(b);
        }

        // Restyle top layer: keep the previous SceneBuffers alive across upload (as `app.map.gpu_frame`
        // does) so `LayerBuffers` shares the unchanged layers' buffers.
        let bottom_keep = quad(-28.0, -28.0, 28.0, 28.0, [0.9, 0.7, 0.1, 1.0]);
        for (i, color) in [[0.8, 0.2, 0.8, 1.0], [0.2, 0.9, 0.9, 1.0], [0.5, 0.5, 0.2, 1.0]].into_iter().enumerate() {
            let top = quad(-10.0, -10.0, 10.0, 10.0, color);
            let s = make_scene(vec![share(&bottom_keep).unwrap(), share(&mid).unwrap(), top]);
            let b = Arc::new(SceneBuffers::from_scene(&rs.device, &rs.queue, &r, &s, cam, [f64::from(w), f64::from(h)], 1.0).unwrap());
            let (st, px) = run_prepare(&tgt, &b);
            let expected = cold_pixels(&b);
            let max_diff = px.iter().zip(&expected).map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(0);
            assert!(max_diff <= 1, "top restyle differed by {max_diff}");
            if i == 2 {
                assert!(st.reused_under, "subsequent top restyle should reuse cached under texture");
            }
            _held = Some(b);
        }
    }

    /// A command sharing `cmd`'s data.
    fn share(cmd: &DrawCmd) -> Option<DrawCmd> {
        cmd.share()
    }

    // ---- CPU↔GPU pixel parity: render the same map through both backends and compare ----

    use rustgis_engine::data::{Dataset, Geometry, GeometryType};
    use rustgis_engine::map::{Map, Marker, Renderer, Rgba, Symbol};
    use rustgis_engine::render::{self, Backend, RenderOutput, View};

    fn world_view() -> View {
        View { width: 640.0, height: 400.0, pixels_per_point: 1.0, camera: Camera::world(), sky: false }
    }

    /// Renders the GpuScene into an offscreen texture and reads it back (premultiplied RGBA,
    /// the same bytes the CPU pixmap holds). `None` on hosts without a GPU adapter.
    fn gpu_render_offscreen_on(map: &mut Map, view: &View, backends: wgpu::Backends) -> Option<Vec<u8>> {
        let rs = headless_render_state_on(backends)?;
        let r = GpuMapRenderer::new(&rs);
        // As the map view draws: raster tile layers live, placed for the frame (#635).
        let Some(RenderOutput::Gpu(scene)) = render::render_backend(map, view, Backend::GpuLive) else { panic!("gpu-compatible scene") };
        let bufs = SceneBuffers::from_scene(
            &rs.device,
            &rs.queue,
            &r,
            &scene,
            view.camera,
            [view.width, view.height],
            view.pixels_per_point as f32,
        )?;
        let (w, h) = view.pixel_size();
        if w == 0 || h == 0 {
            return None;
        }
        // The production path: MSAA offscreen pass, resolved to a plain texture.
        let tgt = SceneTarget::new(&rs.device, &r, [w, h])?;
        if let Some((f, _, _)) = bufs.live_frame(view.camera) {
            // Every picture uploaded, however many frames the pacing would take.
            while r.live.lock().unwrap().update(&rs.device, &rs.queue, &f.layers, &f.camera, bufs.size).uploads {}
        }
        let mut enc = rs.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("parity") });
        record_scene(&r, &bufs.draws, bufs.clear, &tgt, &mut enc);
        // Buffer copies need 256-aligned rows; pad and strip on readback.
        let row_bytes = (w * 4).div_ceil(256) * 256;
        let buf = rs.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("parity"),
            size: u64::from(row_bytes * h),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        enc.copy_texture_to_buffer(
            tgt.resolve_tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row_bytes), rows_per_image: Some(h) },
            },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        rs.queue.submit(Some(enc.finish()));
        let slice = buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        rs.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None }).ok()?;
        rx.recv().ok()?.ok()?;
        let data = slice.get_mapped_range().ok()?;
        let mut out = vec![0u8; (w * h * 4) as usize];
        for y in 0..h as usize {
            let src = y * row_bytes as usize;
            out[y * w as usize * 4..(y + 1) * w as usize * 4].copy_from_slice(data.get(src..src + w as usize * 4)?);
        }
        drop(data);
        buf.unmap();
        Some(out)
    }

    /// Pixels differing by >16 whose 3×3 neighbourhood in the CPU render is FLAT (max − min
    /// < 4 per channel). Edge pixels legitimately differ between analytic AA (CPU) and 4× MSAA
    /// (GPU) — worst on 1-2 px features at world zoom; a mismatch in a flat area is a
    /// structural bug (wrong colour, missing content, bad z-order).
    fn structural_outliers(cpu: &[u8], gpu: &[u8], w: usize, h: usize) -> usize {
        let mut out = 0;
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) * 4;
                let worst = (0..4).map(|c| cpu[i + c].abs_diff(gpu[i + c])).max().unwrap_or(0);
                if worst <= 16 {
                    continue;
                }
                let mut lo = [255u8; 4];
                let mut hi = [0u8; 4];
                for dy in y.saturating_sub(1)..=(y + 1).min(h - 1) {
                    for dx in x.saturating_sub(1)..=(x + 1).min(w - 1) {
                        let j = (dy * w + dx) * 4;
                        for c in 0..4 {
                            lo[c] = lo[c].min(cpu[j + c]);
                            hi[c] = hi[c].max(cpu[j + c]);
                        }
                    }
                }
                if (0..4).all(|c| hi[c] - lo[c] < 4) {
                    out += 1;
                }
            }
        }
        out
    }

    /// Mean per-byte absolute difference and the fraction of pixels whose worst channel
    /// differs by more than 16.
    fn diff_stats(a: &[u8], b: &[u8]) -> (f64, f64) {
        assert_eq!(a.len(), b.len());
        let mut sum = 0u64;
        let mut over = 0usize;
        for (px, py) in a.chunks(4).zip(b.chunks(4)) {
            let mut worst = 0u8;
            for c in 0..4 {
                let d = px[c].abs_diff(py[c]);
                sum += u64::from(d);
                worst = worst.max(d);
            }
            if worst > 16 {
                over += 1;
            }
        }
        (sum as f64 / a.len() as f64, over as f64 / (a.len() / 4) as f64)
    }

    fn assert_parity(name: &str, build: impl Fn() -> Map, view: &View) {
        assert_parity_on(name, build, view, wgpu::Backends::all());
    }

    fn assert_parity_on(name: &str, build: impl Fn() -> Map, view: &View, backends: wgpu::Backends) {
        assert_parity_within(name, build, view, backends, 0);
    }

    /// [`assert_parity_on`], allowing `outliers` structural mismatches: a tilted view's CPU
    /// frame is warped from flat bands (resampled, so a thin line's colour spreads), its GPU one
    /// drawn in perspective directly.
    fn assert_parity_within(name: &str, build: impl Fn() -> Map, view: &View, backends: wgpu::Backends, outliers: usize) {
        let _serial = one_at_a_time();
        let mut gm = build();
        let Some(gpu) = gpu_render_offscreen_on(&mut gm, view, backends) else { return }; // no adapter: skip
        let mut cm = build();
        let cpu = render::render(&mut cm, view).expect("cpu render");
        // PARITY_DUMP=/tmp/dir writes {name}-{cpu,gpu,diff}.png for eyeballing failures.
        if let Some(dir) = std::env::var_os("PARITY_DUMP") {
            let (w, h) = view.pixel_size();
            let dump = |suffix: &str, data: &[u8]| {
                let p = std::path::Path::new(&dir).join(format!("{}-{suffix}.png", name.replace(' ', "_")));
                let _ = image::save_buffer(&p, data, w, h, image::ColorType::Rgba8);
            };
            dump("cpu", cpu.pixmap.data());
            dump("gpu", &gpu);
            let mut diff: Vec<u8> = cpu.pixmap.data().iter().zip(&gpu).map(|(a, b)| a.abs_diff(*b).saturating_mul(8)).collect();
            for px in diff.chunks_mut(4) {
                px[3] = 255; // opaque, or the PNG previews as blank
            }
            dump("diff", &diff);
        }
        // Raw mean: same image overall. Structural: no mismatches away from edges — the CPU
        // anti-aliases analytically, the GPU via 4× MSAA, and on 1-2 px features their
        // coverage quantization legitimately differs (edge pixels are excluded by the
        // flatness test); wrong colours, missing content and bad z-order fail here.
        let (mean_raw, _) = diff_stats(cpu.pixmap.data(), &gpu);
        let (w, h) = view.pixel_size();
        let structural = structural_outliers(cpu.pixmap.data(), &gpu, w as usize, h as usize);
        assert!(mean_raw < 1.5 && structural <= outliers, "{name}: raw mean {mean_raw:.2}/255, {structural} structural outliers");
    }

    fn world_map() -> Map {
        let mut m = Map::new("Map");
        for (name, text) in [
            ("Countries", render::sample_data::COUNTRIES),
            ("Rivers", render::sample_data::RIVERS),
            ("Lakes", render::sample_data::LAKES),
            ("Cities", render::sample_data::CITIES),
        ] {
            if let Some(d) = render::world_dataset(name, text) {
                m.add_dataset(d);
            }
        }
        m
    }

    #[test]
    fn parity_world_sample() {
        assert_parity("world sample", world_map, &world_view());
    }

    /// The full camera matrix puts a point where `Camera::try_to_screen` does, turned and
    /// tilted, and its clip depth leaves out what is behind the eye.
    #[test]
    fn view_proj_matches_turned_and_tilted_cameras() {
        let (w, h) = (800.0, 500.0);
        let center = Coord::new(1_000_000.0, 6_000_000.0);
        let origin = [center.x + 1234.5, center.y - 777.0];
        for (bearing, pitch) in [(30.0, 0.0), (-120.0, 0.0), (0.0, 60.0), (45.0, 75.0), (170.0, 85.0)] {
            let cam = Camera { center, res: 300.0, bearing, pitch };
            let m = view_proj(&cam, w, h, origin);
            let clip = |p: Coord| -> [f64; 4] {
                let v = [(p.x - origin[0]) as f32, (p.y - origin[1]) as f32, 0.0, 1.0];
                std::array::from_fn(|r| f64::from((0..4).map(|c| m[c][r] * v[c]).sum::<f32>()))
            };
            for (dx, dy) in [(0.0, 0.0), (40_000.0, 30_000.0), (-60_000.0, 90_000.0), (20_000.0, -50_000.0)] {
                let p = Coord::new(center.x + dx, center.y + dy);
                let c = clip(p);
                match cam.try_to_screen(p, w, h) {
                    Some((sx, sy)) => {
                        assert!(c[2] >= 0.0 && c[2] <= c[3], "{bearing}/{pitch}: {c:?}");
                        let (gx, gy) = ((c[0] / c[3] + 1.0) / 2.0 * w, (1.0 - c[1] / c[3]) / 2.0 * h);
                        assert!((gx - sx).abs() < 0.05 && (gy - sy).abs() < 0.05, "{bearing}/{pitch}: ({gx}, {gy}) vs ({sx}, {sy})");
                    }
                    None => assert!(c[2] < 0.0, "{bearing}/{pitch}: behind the eye, clipped: {c:?}"),
                }
            }
        }
    }

    #[test]
    fn parity_turned_world_sample() {
        let view = View { camera: Camera { bearing: 35.0, ..Camera::world() }, ..world_view() };
        assert_parity("turned world sample", world_map, &view);
    }

    /// Structural mismatches a tilted view may have: 0.1 % of the 640 × 400 view, along thin
    /// lines and the coarse far bands near the horizon, which the CPU warps (resampling them)
    /// and the GPU draws in perspective directly.
    const TILTED_OUTLIERS: usize = 256;

    #[test]
    fn parity_tilted_world_sample() {
        let camera = Camera { center: Coord::new(1_100_000.0, 5_500_000.0), res: 6_000.0, bearing: 20.0, pitch: 60.0 };
        assert_parity_within("tilted world sample", world_map, &View { camera, ..world_view() }, wgpu::Backends::all(), TILTED_OUTLIERS);
    }

    #[test]
    fn parity_steep_world_sample_shows_the_sky() {
        // Past about 72° the horizon comes into view: the backdrop draws the sky above it and
        // fogs the water toward it, as the CPU warp does.
        let camera = Camera { center: Coord::new(1_100_000.0, 5_500_000.0), res: 6_000.0, bearing: -15.0, pitch: 80.0 };
        assert_parity_within("steep world sample", world_map, &View { camera, ..world_view() }, wgpu::Backends::all(), TILTED_OUTLIERS);
    }

    /// A tilted view's point layer stands its markers up once, over the bands: the bands draw
    /// none of them (as meshes or as a picture).
    #[test]
    fn a_tilted_view_draws_its_markers_once_upright() {
        let mut m = world_map();
        let camera = Camera { center: Coord::new(1_100_000.0, 5_500_000.0), res: 6_000.0, bearing: 20.0, pitch: 60.0 };
        let Some(RenderOutput::Gpu(scene)) = render::render_backend(&mut m, &View { camera, ..world_view() }, Backend::Gpu) else {
            panic!("a GPU scene")
        };
        let points: Vec<usize> =
            scene.cmds.iter().enumerate().filter(|(_, c)| matches!(c, DrawCmd::Points { .. })).map(|(i, _)| i).collect();
        assert_eq!(points.len(), 1, "one set of markers");
        assert!(points.iter().all(|i| scene.clips.get(*i).is_some_and(|c| c.upright)));
        assert!(!scene.cmds.iter().any(|c| matches!(c, DrawCmd::Image { .. })), "no pictures");
    }

    /// Blocks standing apart, lit, casting shadows, in a tilted view: the GPU's depth-tested
    /// roofs and walls match the CPU's far-to-near ones.
    fn blocks_map() -> Map {
        blocks_map_from(0.0)
    }

    /// [`blocks_map`] with its blocks standing `base` metres up.
    fn blocks_map_from(base: f64) -> Map {
        use rustgis_engine::data::{Dataset, Geometry, GeometryType};
        let mut m = Map::new("Map");
        let mut ds = Dataset::new("blocks", GeometryType::Polygon, vec![]);
        for (x, y) in [(9.0, 47.0), (11.5, 47.5), (10.0, 49.5), (12.5, 50.0), (8.0, 50.5)] {
            let ring =
                vec![Coord::new(x, y), Coord::new(x + 1.0, y), Coord::new(x + 1.0, y + 0.8), Coord::new(x, y + 0.8), Coord::new(x, y)];
            ds.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
        }
        let id = m.add_dataset(ds);
        if let Some(l) = m.layer_mut(id) {
            l.extrusion = Some(rustgis_engine::map::effects::Extrusion { height: 60_000.0, base, shadows: true, ..Default::default() });
        }
        m
    }

    #[test]
    fn parity_tilted_extrusions() {
        let camera =
            Camera { center: rustgis_engine::geom::lonlat_to_merc(Coord::new(10.5, 47.0)), res: 2_500.0, bearing: 25.0, pitch: 60.0 };
        let view = View { camera, ..world_view() };
        let mut m = blocks_map();
        let Some(RenderOutput::Gpu(scene)) = render::render_backend(&mut m, &view, Backend::Gpu) else { panic!("a GPU scene") };
        let solid =
            |shadows: bool| scene.cmds.iter().filter(|c| matches!(c, DrawCmd::Extrusion { shadows: s, .. } if *s == shadows)).count();
        assert_eq!((solid(false), solid(true)), (1, 1), "the blocks and their shadows");
        assert_parity_within("tilted extrusions", blocks_map, &view, wgpu::Backends::all(), TILTED_OUTLIERS);
    }

    #[test]
    fn parity_tilted_extrusions_standing_on_a_base() {
        let camera =
            Camera { center: rustgis_engine::geom::lonlat_to_merc(Coord::new(10.5, 47.0)), res: 2_500.0, bearing: 25.0, pitch: 60.0 };
        let view = View { camera, ..world_view() };
        assert_parity_within("raised extrusions", || blocks_map_from(40_000.0), &view, wgpu::Backends::all(), TILTED_OUTLIERS);
    }

    /// A turned or tilted view that needs pictures drawn on the CPU (here a see-through layer,
    /// drawn apart and laid over) isn't a GPU scene: it comes back drawn on the CPU.
    #[test]
    fn a_tilted_view_needing_pictures_is_drawn_on_the_cpu() {
        let mut m = world_map();
        if let Some(l) = m.layers.iter_mut().find(|l| l.name == "Countries") {
            l.transparency = 50.0;
        }
        let camera = Camera { center: Coord::new(1_100_000.0, 5_500_000.0), res: 6_000.0, bearing: 20.0, pitch: 60.0 };
        assert!(matches!(render::render_backend(&mut m, &View { camera, ..world_view() }, Backend::Gpu), Some(RenderOutput::Cpu(_))));
        let mut m = world_map();
        assert!(matches!(render::render_backend(&mut m, &View { camera, ..world_view() }, Backend::Gpu), Some(RenderOutput::Gpu(_))));
    }

    #[test]
    fn parity_polar_projection() {
        // A bounded-area projection maps the far hemisphere to non-finite coordinates; both
        // backends break the affected rings there rather than bridging them (ring_path vs
        // decimate_runs). Regression: this failed with 1206 structural outliers when the GPU
        // bridged the gaps.
        assert_parity(
            "polar projection",
            || {
                let mut m = world_map();
                m.projection = rustgis_engine::map::Projection::Custom("northPolar".into());
                m
            },
            &View {
                width: 640.0,
                height: 400.0,
                pixels_per_point: 1.0,
                camera: Camera { center: Coord::new(0.0, 0.0), res: 15_000.0, bearing: 0.0, pitch: 0.0 },
                sky: false,
            },
        );
    }

    #[test]
    fn parity_world_sample_gl() {
        // The web build forces wgpu's GL backend (WebGL2): same scene, GL adapter.
        assert_parity_on("world sample (GL)", world_map, &world_view(), wgpu::Backends::GL);
    }

    fn world_map_midnight() -> Map {
        let mut m = world_map();
        m.basemap = rustgis_engine::map::Basemap::Midnight;
        m
    }

    #[test]
    fn parity_midnight_world_sample() {
        assert_parity("midnight world sample", world_map_midnight, &world_view());
    }

    #[test]
    fn parity_polygon_with_hole() {
        assert_parity(
            "polygon with hole",
            || {
                let mut m = Map::new("Map");
                let mut d = Dataset::new("holes", GeometryType::Polygon, vec![]);
                let ring = |x0: f64, y0: f64, x1: f64, y1: f64| {
                    vec![Coord::new(x0, y0), Coord::new(x1, y0), Coord::new(x1, y1), Coord::new(x0, y1)]
                };
                d.push(Some(Geometry::Polygon(vec![vec![ring(-60.0, -20.0, 0.0, 40.0), ring(-40.0, 0.0, -20.0, 20.0)]])), vec![]);
                m.add_dataset(d);
                m
            },
            &world_view(),
        );
    }

    #[test]
    fn parity_markers_all_shapes() {
        assert_parity(
            "all marker shapes",
            || {
                let mut m = Map::new("Map");
                for (i, marker) in Marker::ALL.into_iter().enumerate() {
                    let mut d = Dataset::new(format!("p{i}"), GeometryType::Point, vec![]);
                    d.push(Some(Geometry::Point(Coord::new(i as f64 * 25.0 - 50.0, 20.0))), vec![]);
                    let id = m.add_dataset(d);
                    if let Some(l) = m.layer_mut(id) {
                        l.renderer = Renderer::Single(Symbol {
                            fill: Rgba::rgb(0xE0, 0x7B, 0x39),
                            stroke: Rgba::rgb(255, 255, 255),
                            stroke_width: 1.5,
                            size: 12.0,
                            marker,
                        });
                    }
                }
                m
            },
            &world_view(),
        );
    }

    #[test]
    fn parity_lines_and_selection() {
        assert_parity(
            "lines and selection",
            || {
                let mut m = Map::new("Map");
                let mut d = Dataset::new("rivers", GeometryType::Polyline, vec![]);
                d.push(Some(Geometry::Line(vec![vec![Coord::new(-100.0, 0.0), Coord::new(-50.0, 20.0), Coord::new(0.0, 0.0)]])), vec![]);
                d.push(Some(Geometry::Line(vec![vec![Coord::new(0.0, -20.0), Coord::new(50.0, -10.0)]])), vec![]);
                let id = m.add_dataset(d);
                if let Some(l) = m.layer_mut(id) {
                    l.selection = vec![0];
                }
                m
            },
            &world_view(),
        );
    }

    /// A vector tile style drawn as meshes (#596): the GPU draws what the CPU draws, each tile
    /// clipped to its square.
    #[test]
    fn parity_vector_tile_meshes() {
        use rustgis_engine::geom::lonlat_to_merc;
        use rustgis_engine::map::{TileKind, TileLayer};
        use rustgis_engine::render::rustgis_tiles::mvt::{Feature, GeomKind, Layer, Tile, Value, encode};
        use rustgis_engine::render::rustgis_tiles::pmtiles::{NewArchive, TileType, write};
        let _turn = crate::fetching::turn();
        // Zoom 1: each tile's park, see-through, reaching past the tile into its buffer (as real
        // tiles do; drawn twice where tiles overlap unless each is clipped to its square), a road
        // and a dashed path in it.
        let feature = |kind, geometry: Vec<Vec<[f32; 2]>>, class: &str| Feature {
            id: None,
            kind,
            geometry,
            props: vec![("class".into(), Value::String(class.into()))],
        };
        let tile = |x: u32, y: u32| {
            let o = (x * 500 + y * 300) as f32;
            Tile {
                layers: vec![
                    Layer {
                        name: "parks".into(),
                        extent: 4096,
                        features: vec![feature(
                            GeomKind::Polygon,
                            vec![vec![[-200.0, -200.0], [4296.0, -200.0], [4296.0, 4296.0], [-200.0, 4296.0], [-200.0, -200.0]]],
                            "park",
                        )],
                    },
                    Layer {
                        name: "roads".into(),
                        extent: 4096,
                        features: vec![
                            feature(GeomKind::LineString, vec![vec![[300.0, 600.0 + o], [3800.0, 3500.0 - o]]], "major"),
                            feature(GeomKind::LineString, vec![vec![[300.0 + o, 3900.0], [3800.0, 200.0 + o]]], "path"),
                        ],
                    },
                    Layer {
                        name: "pois".into(),
                        extent: 4096,
                        features: vec![feature(GeomKind::Point, vec![vec![[2048.0, 2048.0]]], "cafe")],
                    },
                ],
            }
        };
        let dir = std::env::temp_dir().join(format!("rustgis-parity-meshes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("t.pmtiles");
        let new = NewArchive {
            tile_type: TileType::Mvt,
            gzipped_tiles: false,
            bounds: [-180.0, -85.0, 180.0, 85.0],
            metadata: serde_json::json!({"vector_layers": [{"id": "parks"}, {"id": "roads"}, {"id": "pois"}]}),
        };
        let tiles: Vec<(u8, u32, u32, Vec<u8>)> =
            [(0, 0), (1, 0), (0, 1), (1, 1)].iter().map(|&(x, y)| (1, x, y, encode(&tile(x, y)))).collect();
        std::fs::write(&path, write(tiles, &new).expect("an archive")).expect("written");
        let style = r##"[
            {"id": "bg", "type": "background", "paint": {"background-color": "#f0eee8"}},
            {"id": "park", "type": "fill", "source": "x", "source-layer": "parks", "paint": {"fill-color": "#2a7f2a", "fill-opacity": 0.5}},
            {"id": "major", "type": "line", "source": "x", "source-layer": "roads", "filter": ["==", "class", "major"],
                "layout": {"line-join": "round", "line-cap": "round"}, "paint": {"line-color": "#e92", "line-width": 10}},
            {"id": "path", "type": "line", "source": "x", "source-layer": "roads", "filter": ["==", "class", "path"],
                "paint": {"line-color": "#333", "line-width": 3, "line-dasharray": [4, 3]}},
            {"id": "poi", "type": "circle", "source": "x", "source-layer": "pois",
                "paint": {"circle-color": "#c00", "circle-radius": 8, "circle-stroke-color": "#fff", "circle-stroke-width": 2}}
        ]"##;
        let build = || {
            let mut m = Map::new("Map");
            m.graticule = false;
            let mut t = TileLayer::new("Parks", TileKind::PmTiles, path.display().to_string());
            t.max_zoom = 1;
            t.style_layers = style.into();
            m.tiles.push(t);
            m
        };
        // The four tiles about the corner where they meet, between levels, at one and two pixels a
        // point.
        let center = lonlat_to_merc(Coord::new(4.0, -3.0));
        for (res, ppp, w, h) in [(30_000.0, 1.0, 900.0, 600.0), (20_000.0, 2.0, 600.0, 400.0)] {
            let view =
                View { width: w, height: h, pixels_per_point: ppp, camera: Camera { center, res, bearing: 0.0, pitch: 0.0 }, sky: false };
            let mut m = build();
            for _ in 0..500 {
                if render::render(&mut m, &view).is_some_and(|r| !r.tiles_pending) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: legacy polling for vector tile rendering
            }
            let Some(RenderOutput::Gpu(scene)) = render::render_backend(&mut m, &view, Backend::Gpu) else { panic!("gpu scene") };
            assert!(scene.cmds.iter().any(|c| matches!(c, DrawCmd::TileMeshes { .. })), "meshes at {res}");
            assert!(!scene.cmds.iter().any(|c| matches!(c, DrawCmd::Image { .. } | DrawCmd::Tiles { .. })), "no pictures at {res}");
            // Dashes and round caps end on different pixels by tiny-skia's analytic coverage and
            // the GPU's samples: a few outliers.
            assert_parity_within(&format!("vector tile meshes {res}"), build, &view, wgpu::Backends::all(), 40);
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Fills that repeat an image of the style's sprite (#596): the GPU repeats it as the CPU does,
    /// from the same place whatever the tile, between levels and near the most zoom, where a tile's
    /// corner is millions of pixels from the map's origin.
    #[test]
    fn parity_vector_tile_patterns() {
        use rustgis_engine::geom::lonlat_to_merc;
        use rustgis_engine::map::{TileKind, TileLayer};
        use rustgis_engine::render::rustgis_tiles::cache;
        use rustgis_engine::render::rustgis_tiles::mvt::{Feature, GeomKind, Layer, Tile, Value, encode};
        let _turn = crate::fetching::turn();
        cache::set_fetcher(|url, done| {
            let Some(path) = url.strip_prefix("https://patterns.test/") else { return done(Err("404".into())) };
            let square = |x: f32, class: &str| Feature {
                id: None,
                kind: GeomKind::Polygon,
                geometry: vec![vec![[x, -200.0], [x + 2300.0, -200.0], [x + 2300.0, 4296.0], [x, 4296.0], [x, -200.0]]],
                props: vec![("class".into(), Value::String(class.into()))],
            };
            let answer = match path {
                "style.json" | "coarse.json" => Ok(serde_json::json!({"version": 8, "sprite": "https://patterns.test/sprite",
                    "sources": {"x": {"type": "vector", "tiles": ["https://patterns.test/{z}/{x}/{y}.pbf"],
                        "maxzoom": if path == "style.json" { 18 } else { 6 }}},
                    "layers": [
                        {"id": "bg", "type": "background", "paint": {"background-color": "#f0eee8"}},
                        {"id": "land", "type": "fill", "source": "x", "source-layer": "land",
                            "paint": {"fill-pattern": ["get", "class"], "fill-opacity": 0.8}}]})
                .to_string()
                .into_bytes()),
                "sprite.json" => Ok(serde_json::json!({
                    "waves": {"x": 0, "y": 0, "width": 40, "height": 24, "pixelRatio": 1},
                    "marsh": {"x": 40, "y": 0, "width": 30, "height": 30, "pixelRatio": 2}})
                .to_string()
                .into_bytes()),
                // Soft waves that meet at the edges, unlike either way round: an image out of place or
                // turned over shows, and the CPU path's squares, placed at whole pixels, don't.
                "sprite.png" => {
                    let wave = |at: u32, side: u32, turn: f32| (at as f32 / side as f32 * std::f32::consts::TAU + turn).cos();
                    let picture = image::RgbaImage::from_fn(70, 30, |x, y| {
                        let (u, w, h, blue) = if x < 40 { (x, 40, 24, 200) } else { (x - 40, 30, 30, 40) };
                        let shade = |v: f32| (150.0 + 40.0 * v) as u8;
                        image::Rgba([shade(wave(u, w, 0.7)), shade(wave(y, h, 2.1)), blue, shade(wave(y, h, 0.3))])
                    });
                    let mut png = std::io::Cursor::new(Vec::new());
                    picture.write_to(&mut png, image::ImageFormat::Png).map(|()| png.into_inner()).map_err(|e| e.to_string())
                }
                _ if path.ends_with(".pbf") => {
                    let land =
                        Layer { name: "land".into(), extent: 4096, features: vec![square(-200.0, "waves"), square(2100.0, "marsh")] };
                    Ok(encode(&Tile { layers: vec![land] }))
                }
                _ => Err("404".into()),
            };
            done(answer);
        });
        let map = |style: &str| {
            let mut m = Map::new("Map");
            m.graticule = false;
            m.tiles.push(TileLayer::new("Land", TileKind::Style, format!("https://patterns.test/{style}")));
            m
        };
        let build = || map("style.json");
        let half = rustgis_engine::render::rustgis_tiles::template::HALF_WORLD;
        // At a level, with the view on its pixels: elsewhere the CPU path's squares are rounded to
        // whole ones, and its images' place with them.
        for (zoom, style) in [(2.0f64, "style.json"), (17.0, "style.json"), (17.0, "coarse.json")] {
            let res = half / 256.0 / zoom.exp2();
            let at = lonlat_to_merc(Coord::new(151.2, -33.86));
            let center = Coord::new((at.x / res).round() * res, (at.y / res).round() * res);
            let camera = Camera { center, res, bearing: 0.0, pitch: 0.0 };
            let view = View { width: 500.0, height: 360.0, pixels_per_point: 1.0, camera, sky: false };
            let mut m = map(style);
            for _ in 0..500 {
                if render::render(&mut m, &view).is_some_and(|r| !r.tiles_pending) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: tiles, a style and its sprite on their way
            }
            let Some(RenderOutput::Gpu(scene)) = render::render_backend(&mut m, &view, Backend::Gpu) else { panic!("gpu scene") };
            let sheets: Vec<_> = scene
                .cmds
                .iter()
                .filter_map(|c| if let DrawCmd::TileMeshes { tiles } = c { Some(tiles) } else { None })
                .flatten()
                .map(|t| t.mesh.patterns.clone())
                .collect();
            // Eleven levels past its tiles, too far to place the images' pixels: average colours.
            if style == "coarse.json" {
                assert!(!sheets.is_empty() && sheets.iter().all(Option::is_none));
                continue;
            }
            let sheets: Vec<_> = sheets.into_iter().map(|s| s.expect("its images")).collect();
            assert!(sheets.len() > 1 && sheets.iter().all(|s| Arc::ptr_eq(s, &sheets[0]) && s.images.len() == 2), "one sheet at {zoom}");
            assert_parity_within(&format!("vector tile patterns {zoom}"), build, &view, wgpu::Backends::all(), 0);
        }
    }

    /// Where a repeated image falls on the ground is the same from either of two tiles that meet,
    /// however far from the map's origin, and stays put while the camera zooms from the scene's
    /// resolution.
    #[test]
    fn a_repeated_image_meets_across_tiles_and_keeps_its_place_in_a_zoom() {
        use rustgis_engine::render::rustgis_tiles::{mvt, shapes, sprite, template};
        let image = sprite::Image { pixmap: Arc::new(render::Pixmap::new(37, 23).expect("a picture")), ratio: 1.5 };
        let land = mvt::Feature {
            id: None,
            kind: mvt::GeomKind::Polygon,
            geometry: vec![vec![[0.0, 0.0], [9.0, 0.0], [9.0, 9.0]]],
            props: Vec::new(),
        };
        let tile = mvt::Tile { layers: vec![mvt::Layer { name: "l".into(), extent: 4096, features: vec![land] }] };
        let pattern = Some(shapes::Pattern { name: "a".into(), opacity: [1.0; 2] });
        let shape = shapes::Shape { feature: Some((0, 0)), paint: shapes::Paint::Fill { color: [[0.0; 4]; 2], pattern } };
        let run = shapes::Run { layer: 0, min_zoom: 0.0, max_zoom: 24.0, extent: 4096, shapes: vec![shape] };
        let images = std::collections::BTreeMap::from([("a".to_string(), image)]);
        let mesh = Arc::new(rustgis_engine::render::tile_mesh::tessellate(&tile, &[run], 19, &images));
        let span = template::TileId::span(19);
        let at =
            |i: f64| MeshTile { mesh: mesh.clone(), origin: [template::HALF_WORLD - i * span, -9.0 * span], clip: [0.0; 4], level: 19 };
        let made_at = 0.21;
        // The image's pixel at `x`, `y` map units east and south of a tile's corner, as the shader has it.
        let texel = |tile: &MeshTile, res: f64, (x, y): (f64, f64)| {
            let p = TileMeshUniforms::patterns(res, made_at, 2.0, tile)[0];
            let along = |i: usize, map: f64| f64::from(p.phase[i]) + map / (res / 2.0) * f64::from(p.phase[2]);
            [along(0, x).rem_euclid(37.0), along(1, y).rem_euclid(23.0)]
        };
        let apart = |a: [f64; 2], b: [f64; 2]| {
            let round = |d: f64, side: f64| d.rem_euclid(side).min((-d).rem_euclid(side));
            round(a[0] - b[0], 37.0).max(round(a[1] - b[1], 23.0))
        };
        let (west, east) = (at(4.0), at(3.0));
        let here = texel(&west, made_at, (span + 5.0, 7.0));
        assert!(apart(here, texel(&east, made_at, (5.0, 7.0))) < 0.01, "{here:?}");
        for res in [0.11, 0.2, 0.4] {
            assert!(apart(here, texel(&west, res, (span + 5.0, 7.0))) < 0.01, "at {res}");
        }
        // Its own size in points at the scene's resolution.
        let next = texel(&west, made_at, (span + 5.0 + made_at, 7.0));
        assert!((apart(here, next) - 1.5).abs() < 0.01, "{here:?} {next:?}");
    }

    /// A map of raster tiles (#568): the GPU places each tile as its own texture, and draws
    /// what the CPU draws, at a tile's own size and zoomed between levels, and see-through.
    #[test]
    fn parity_raster_tiles() {
        use rustgis_engine::geom::lonlat_to_merc;
        use rustgis_engine::map::{TileKind, TileLayer};
        use rustgis_engine::render::rustgis_tiles;
        let _turn = crate::fetching::turn();
        // A tile of soft gradients, so a tile drawn at the wrong place or scale shows.
        rustgis_tiles::cache::set_fetcher(|url, done| {
            if !url.starts_with("https://parity.test/") {
                done(Err("404".into()));
                return;
            }
            let mut png = std::io::Cursor::new(Vec::new());
            // Blocks of 8 pixels, light and dark: drawn larger, sharp edges or blended ones.
            let blocks = url.contains("/blocks/");
            let tile = image::RgbaImage::from_fn(256, 256, |x, y| match blocks {
                true if (x / 8 + y / 8) % 2 == 0 => image::Rgba([230, 220, 90, 255]),
                true => image::Rgba([30, 60, 140, 255]),
                false => image::Rgba([40 + (x / 2) as u8, 60 + (y / 2) as u8, 140, 255]),
            });
            match tile.write_to(&mut png, image::ImageFormat::Png) {
                Ok(()) => done(Ok(png.into_inner())),
                Err(e) => done(Err(e.to_string())),
            }
        });
        // `nearest`: tiles of blocks no finer than zoom 2, drawn about three times their size,
        // each pixel a block (#2804).
        let build = |opacity: f32, nearest: bool| {
            move || {
                let mut m = Map::new("Map");
                m.graticule = false;
                let url = if nearest { "https://parity.test/blocks/{z}/{x}/{y}.png" } else { "https://parity.test/{z}/{x}/{y}.png" };
                let mut t = TileLayer::new("Tiles", TileKind::Raster, url);
                t.opacity = opacity;
                if nearest {
                    t.max_zoom = 2;
                    t.resampling = rustgis_engine::map::raster::Resampling::Nearest;
                }
                m.tiles.push(t);
                m
            }
        };
        let center = lonlat_to_merc(Coord::new(12.3, 45.6));
        // Zoom 4 at its own size, and zoom 3 drawn between levels.
        for (res, opacity, nearest) in [(9783.939620500, 1.0, false), (13_000.0, 1.0, false), (13_000.0, 0.6, false), (13_000.0, 1.0, true)]
        {
            let view = View {
                width: 320.0,
                height: 200.0,
                pixels_per_point: 1.0,
                camera: Camera { center, res, bearing: 0.0, pitch: 0.0 },
                sky: false,
            };
            let mut m = build(opacity, nearest)();
            let png = render::render_png(&mut m, &view).expect("tiles fetched");
            if nearest {
                let mut smooth = build(opacity, nearest)();
                smooth.tiles[0].resampling = rustgis_engine::map::raster::Resampling::Bilinear;
                assert_ne!(png, render::render_png(&mut smooth, &view).expect("tiles fetched"), "nearest draws as bilinear");
            }
            let Some(RenderOutput::Gpu(scene)) = render::render_backend(&mut m, &view, Backend::Gpu) else { panic!("gpu scene") };
            assert!(!scene.cmds.iter().any(|c| matches!(c, DrawCmd::Image { .. })), "no picture of the view at {res}");
            assert!(scene.cmds.iter().any(|c| matches!(c, DrawCmd::Tiles { .. })), "tiles at {res}");
            // The map view's scenes leave them live, placed for each frame (#635).
            let Some(RenderOutput::Gpu(scene)) = render::render_backend(&mut m, &view, Backend::GpuLive) else { panic!("gpu scene") };
            assert!(scene.cmds.iter().any(|c| matches!(c, DrawCmd::LiveTiles { .. })), "live tiles at {res}");
            assert!(!scene.cmds.iter().any(|c| matches!(c, DrawCmd::Tiles { .. } | DrawCmd::Image { .. })), "only live tiles at {res}");
            assert_parity(&format!("raster tiles {res} {opacity} {nearest}"), build(opacity, nearest), &view);
        }
    }

    /// Owned GPU resources are destroyed when the last holder drops them.
    #[test]
    fn owned_resources_are_destroyed_once_dropped() {
        // In the browser a dropped wgpu resource keeps its GPU memory until the garbage
        // collector runs: every scene's images and meshes are destroyed when it goes instead.
        use std::sync::atomic::{AtomicU32, Ordering};
        struct Counted(Arc<AtomicU32>);
        impl Destroy for Counted {
            fn destroy(&self) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }
        let n = Arc::new(AtomicU32::new(0));
        let shared = Arc::new(Owned::new(Counted(n.clone())));
        let held = shared.clone();
        drop(shared);
        assert_eq!(n.load(Ordering::Relaxed), 0, "destroyed while a scene still draws it");
        drop(held);
        assert_eq!(n.load(Ordering::Relaxed), 1);
    }

    /// A tile picture is uploaded once, and drawn again from its texture by the next scenes.
    #[test]
    fn tile_textures_are_kept_across_scenes() {
        let _serial = one_at_a_time();
        let Some(rs) = headless_render_state() else { return };
        let r = GpuMapRenderer::new(&rs);
        let mut pm = rustgis_engine::render::Pixmap::new(4, 4).expect("pixmap");
        pm.data_mut().chunks_mut(4).for_each(|p| p.copy_from_slice(&[200, 30, 30, 255]));
        let picture = Arc::new(Payload::Image(pm));
        let quad =
            TileQuad { picture: picture.clone(), rect: [0.0, 0.0, 100.0, 100.0], uv: [0.0, 0.0, 1.0, 1.0], opacity: 1.0, nearest: false };
        let scene = |q: &TileQuad| GpuScene {
            clear: [0.0; 4],
            cmds: vec![DrawCmd::Tiles { origin: [0.0, 0.0], tiles: vec![q.clone()] }],
            labels: vec![],
            unplaced: vec![],
            attribution: vec![],
            tiles_pending: false,
            data_pending: false,
            tile_errors: vec![],
            absent: vec![],
            partial: vec![],
            pending_in_place: vec![],
            tilt: None,
            clips: vec![],
        };
        let upload = |s: &GpuScene| SceneBuffers::from_scene(&rs.device, &rs.queue, &r, s, Camera::world(), [400.0, 300.0], 1.0);
        let first = upload(&scene(&quad)).expect("fits");
        assert!(first.has_tiles && !first.has_images, "tiles move with the camera");
        let _second = upload(&scene(&quad)).expect("fits");
        // Drawn nearest by another layer (#2804): the same texture, sampled another way.
        let _nearest = upload(&scene(&TileQuad { nearest: true, ..quad.clone() })).expect("fits");
        let textures = r.tile_textures.lock().expect("textures");
        assert_eq!(textures.by_picture.len(), 1, "one texture for the picture, however it's sampled");
        drop(textures);
        // Once the tile cache lets the picture go, so does the GPU.
        drop((quad, picture, first, _second));
        let other = rustgis_engine::render::Pixmap::new(4, 4).expect("pixmap");
        let q = TileQuad {
            picture: Arc::new(Payload::Image(other)),
            rect: [0.0, 0.0, 1.0, 1.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            opacity: 1.0,
            nearest: false,
        };
        let _third = upload(&scene(&q)).expect("fits");
        assert_eq!(r.tile_textures.lock().expect("textures").by_picture.len(), 1);
    }

    /// Live tile pictures are uploaded once and drawn again from the pool, a few new ones a
    /// frame; the pool stays within its budget, reusing the pictures unused longest but never
    /// one the frame draws, and a picture the tile cache lets go frees its layer (#635).
    #[test]
    fn live_tile_pictures_are_pooled_paced_and_bounded() {
        let _serial = one_at_a_time();
        let Some(rs) = headless_render_state() else { return };
        let picture = |c: u8| {
            let mut pm = rustgis_engine::render::Pixmap::new(256, 256).expect("pixmap");
            pm.data_mut().chunks_mut(4).for_each(|p| p.copy_from_slice(&[c, 30, 30, 255]));
            Arc::new(Payload::Image(pm))
        };
        let quad = |p: &Arc<Payload>| TileQuad {
            picture: p.clone(),
            rect: [0.0, 0.0, 10.0, 10.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            opacity: 1.0,
            nearest: false,
        };
        // Two chunks of 64 pictures of 256 pixels.
        let chunk = 64 * 256 * 256 * 4;
        let mut live =
            crate::tilelayer::LiveTiles::new(&rs.device, wgpu::TextureFormat::Rgba8Unorm, 4, DEPTH_FORMAT).with_budget(2 * chunk);
        let cam = Camera::world();
        let pictures: Vec<_> = (0..100).map(|i| picture(i as u8)).collect();
        let layer: Vec<TileQuad> = pictures.iter().map(quad).collect();
        // Paced: a few a frame, then nothing left to upload.
        let mut frames = 0;
        while live.update(&rs.device, &rs.queue, std::slice::from_ref(&layer), &cam, [400.0, 300.0]).uploads {
            frames += 1;
            assert!(frames < 100, "uploads never finish");
        }
        assert!(frames >= 100 / 32, "{frames} frames");
        assert_eq!(live.pictures(), 100);
        assert_eq!(live.capacity(), 128);
        assert_eq!(live.bytes(), 2 * chunk);
        // Drawn again: nothing new is uploaded.
        assert!(!live.update(&rs.device, &rs.queue, std::slice::from_ref(&layer), &cam, [400.0, 300.0]).uploads);
        // Sixty new pictures: the budget is spent, so the 28 free layers and then 32 of those not
        // drawn this frame take them; the pool doesn't grow.
        let more: Vec<_> = (0..60).map(|i| picture((200 + i) as u8)).collect();
        let next: Vec<TileQuad> = more.iter().map(quad).chain(layer.iter().take(10).cloned()).collect();
        while live.update(&rs.device, &rs.queue, std::slice::from_ref(&next), &cam, [400.0, 300.0]).uploads {}
        assert_eq!(live.bytes(), 2 * chunk, "within the budget");
        assert_eq!(live.capacity(), 128);
        assert_eq!(live.pictures(), 128);
        // A frame drawing more pictures than the pool holds draws those it has room for.
        let many: Vec<_> = (0..140).map(|i| picture(i as u8)).collect();
        let crowd: Vec<TileQuad> = many.iter().map(quad).collect();
        for _ in 0..20 {
            live.update(&rs.device, &rs.queue, std::slice::from_ref(&crowd), &cam, [400.0, 300.0]);
        }
        assert_eq!(live.bytes(), 2 * chunk, "within the budget");
        // Pictures the cache lets go free their layers for new ones, without growing the pool.
        drop((pictures, layer, more, next, crowd, many));
        let fresh: Vec<_> = (0..50).map(|i| picture(i as u8)).collect();
        let fresh_layer: Vec<TileQuad> = fresh.iter().map(quad).collect();
        while live.update(&rs.device, &rs.queue, std::slice::from_ref(&fresh_layer), &cam, [400.0, 300.0]).uploads {}
        assert_eq!(live.bytes(), 2 * chunk);
    }

    /// With the budget spent on one tile size, another size takes the budget of a chunk the
    /// frame doesn't draw from, rather than drawing nothing (#635).
    #[test]
    fn live_tiles_of_another_size_take_back_budget() {
        let _serial = one_at_a_time();
        let Some(rs) = headless_render_state() else { return };
        let picture = |side: u32, c: u8| {
            let mut pm = rustgis_engine::render::Pixmap::new(side, side).expect("pixmap");
            pm.data_mut().chunks_mut(4).for_each(|p| p.copy_from_slice(&[c, 30, 30, 255]));
            Arc::new(Payload::Image(pm))
        };
        let quad = |p: &Arc<Payload>| TileQuad {
            picture: p.clone(),
            rect: [0.0, 0.0, 10.0, 10.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            opacity: 1.0,
            nearest: false,
        };
        let chunk = 16u64 << 20;
        let mut live =
            crate::tilelayer::LiveTiles::new(&rs.device, wgpu::TextureFormat::Rgba8Unorm, 4, DEPTH_FORMAT).with_budget(2 * chunk);
        let cam = Camera::world();
        let small: Vec<_> = (0..128).map(|i| picture(256, i as u8)).collect();
        let small_layer: Vec<TileQuad> = small.iter().map(quad).collect();
        while live.update(&rs.device, &rs.queue, std::slice::from_ref(&small_layer), &cam, [400.0, 300.0]).uploads {}
        assert_eq!((live.pictures(), live.bytes()), (128, 2 * chunk), "the budget spent on 256-pixel tiles");
        // A frame of 512-pixel tiles only: one 256-pixel chunk goes, a 512-pixel one takes its place.
        let big: Vec<_> = (0..10).map(|i| picture(512, i as u8)).collect();
        let big_layer: Vec<TileQuad> = big.iter().map(quad).collect();
        while live.update(&rs.device, &rs.queue, std::slice::from_ref(&big_layer), &cam, [400.0, 300.0]).uploads {}
        assert_eq!(live.pictures(), 64 + 10, "the 512-pixel tiles drawn");
        assert_eq!(live.bytes(), 2 * chunk, "within the budget");
        // And the other way round, while the frame draws the big ones too: the small ones that no
        // longer fit wait, nothing the frame draws is taken.
        let both: Vec<TileQuad> = big_layer.iter().cloned().chain(small_layer.iter().cloned()).collect();
        for _ in 0..10 {
            live.update(&rs.device, &rs.queue, std::slice::from_ref(&both), &cam, [400.0, 300.0]);
        }
        assert_eq!(live.bytes(), 2 * chunk);
        assert!(live.pictures() >= 10 + 64);
    }

    #[test]
    fn parity_transparent_layer_interleaves() {
        assert_parity(
            "transparent layer interleave",
            || {
                let mut m = Map::new("Map");
                // Drawn bottom-up: last in the list first.
                let ring = |x0: f64| {
                    vec![vec![vec![Coord::new(x0, 0.0), Coord::new(x0 + 30.0, 0.0), Coord::new(x0 + 30.0, 30.0), Coord::new(x0, 30.0)]]]
                };
                let mut d = Dataset::new("a", GeometryType::Polygon, vec![]);
                d.push(Some(Geometry::Polygon(ring(-60.0))), vec![]);
                m.add_dataset(d);
                let mut d = Dataset::new("b", GeometryType::Polygon, vec![]);
                d.push(Some(Geometry::Polygon(ring(-20.0))), vec![]);
                let id = m.add_dataset(d);
                if let Some(l) = m.layer_mut(id) {
                    l.transparency = 50.0; // offscreen-composited → a CPU image command
                }
                let mut d = Dataset::new("c", GeometryType::Polygon, vec![]);
                d.push(Some(Geometry::Polygon(ring(20.0))), vec![]);
                m.add_dataset(d);
                m
            },
            &world_view(),
        );
    }
}
