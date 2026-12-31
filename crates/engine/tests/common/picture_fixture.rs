//! Test pictures and the layouts that hold them.

#[cfg(not(target_arch = "wasm32"))]
use super::Session;
#[cfg(not(target_arch = "wasm32"))]
use serde_json::json;

/// A `w` x `h` PNG, each pixel the opaque colour `colours` gives it, as base64: made when the test
/// runs, for a picture whose declared size alone decides what it is answered.
#[cfg(not(target_arch = "wasm32"))]
pub fn png_b64(w: u32, h: u32, colours: impl Fn(u32, u32) -> [u8; 3]) -> String {
    use base64::Engine as _;
    let mut pm = tiny_skia::Pixmap::new(w, h).unwrap();
    for (i, px) in pm.pixels_mut().iter_mut().enumerate() {
        let i = i as u32;
        let [r, g, b] = colours(i % w, i / w);
        *px = tiny_skia::ColorU8::from_rgba(r, g, b, 255).premultiply();
    }
    base64::engine::general_purpose::STANDARD.encode(pm.encode_png().unwrap())
}

/// A GIF image as base64: read by the desktop's decoder (the engine's `gif` feature), not taken as
/// a marker.
#[cfg(not(target_arch = "wasm32"))]
pub fn gif_base64() -> String {
    use base64::Engine;
    let mut gif = Vec::new();
    image::RgbaImage::from_pixel(8, 4, image::Rgba([30, 200, 30, 255]))
        .write_to(&mut std::io::Cursor::new(&mut gif), image::ImageFormat::Gif)
        .unwrap();
    base64::engine::general_purpose::STANDARD.encode(&gif)
}

/// Removed however the test ends.
#[cfg(not(target_arch = "wasm32"))]
pub struct Dir(pub std::path::PathBuf);

#[cfg(not(target_arch = "wasm32"))]
impl Drop for Dir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

/// A folder of the test's own, removed however it ends, and a session with a layout "L".
#[cfg(not(target_arch = "wasm32"))]
pub fn picture_world(test: &str) -> (Dir, Session) {
    let dir = Dir(std::env::temp_dir().join(format!("rustgis-{test}-{}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    let mut s = super::world();
    s.run("layout.new", &json!({"name": "L"})).unwrap();
    (dir, s)
}
