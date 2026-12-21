// A kept extrusion mesh placed for the moving tilted map's camera (see tilt_place.rs): each
// vertex's ground point and height, from the camera the mesh was built for, go through one
// matrix to clip space. Colours are egui's (sRGB bytes, premultiplied), drawn as egui draws a
// mesh, so a placed mesh looks as the one egui paints when it lands.

struct Place {
    // Column-major: (ground u, ground v, height, 1) to clip space.
    m: mat4x4<f32>,
};
@group(0) @binding(0) var<uniform> place: Place;

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    // Screen-linear, as egui draws a mesh (clip w = 1): a wall's foot-to-top shading comes out
    // as the CPU-placed mesh's.
    @location(0) @interpolate(linear) color: vec4<f32>,
};

@vertex
fn vs_main(@location(0) ground: vec2<f32>, @location(1) up: f32, @location(2) color: vec4<f32>) -> VertexOutput {
    var out: VertexOutput;
    out.position = place.m * vec4<f32>(ground, up, 1.0);
    out.color = color;
    return out;
}

// 0-1 linear from 0-1 sRGB gamma, as egui's own shader.
fn linear_from_gamma_rgb(srgb: vec3<f32>) -> vec3<f32> {
    let cutoff = srgb < vec3<f32>(0.04045);
    let lower = srgb / vec3<f32>(12.92);
    let higher = pow((srgb + vec3<f32>(0.055)) / vec3<f32>(1.055), vec3<f32>(2.4));
    return select(higher, lower, cutoff);
}

@fragment
fn fs_gamma(in: VertexOutput) -> @location(0) vec4<f32> {
    return in.color;
}

@fragment
fn fs_linear(in: VertexOutput) -> @location(0) vec4<f32> {
    return vec4<f32>(linear_from_gamma_rgb(in.color.rgb), in.color.a);
}
