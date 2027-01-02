//! RustGIS in the browser.
//!
//! Runs the same [`rustgis_ui_egui::RustGisApp`] as the desktop app through eframe's web runner
//! (WebGPU where available, WebGL2 otherwise). Build with `trunk build --release` from this
//! directory (output in `dist/web`).
//!
//! Differences from the desktop app: Open and Add Data use the browser's file picker (a
//! Shapefile's files are picked or dropped together, or zipped), files can be dropped on the page,
//! and Save and Export download. URL flags: `?webgl` forces WebGL2; `?blank` starts an empty project;
//! `?lang=de` sets the interface language; `?setup=<url>` starts with a setup;
//! `?project=<url>` opens a project by its web address;
//! `?embed` runs it inside another page (see `embed.rs`). A page that hosts the stock bundle can
//! supply Open and Save itself through `window.rustgisHost` (see `host.rs`).
//! The GeoLibre tools run in the browser through geolibre-rust's WASI runner, loaded on demand
//! (see `geolibre.rs`).
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

// Pure logic, tested natively; only the browser build uses it.
#[cfg(target_arch = "wasm32")]
mod arcgis;
#[cfg(target_arch = "wasm32")]
mod body;
#[cfg(target_arch = "wasm32")]
mod copernicus;
#[cfg_attr(not(target_arch = "wasm32"), expect(dead_code, reason = "native builds only test it"))]
mod embed;
#[cfg(target_arch = "wasm32")]
mod geolibre;
#[cfg(any(target_arch = "wasm32", test))]
mod host;
#[cfg(target_arch = "wasm32")]
mod host_js;
#[cfg(target_arch = "wasm32")]
mod parts;
#[cfg(any(target_arch = "wasm32", test))]
mod picker;
#[cfg(any(target_arch = "wasm32", test))]
mod request;
#[cfg(any(target_arch = "wasm32", test))]
#[cfg_attr(not(target_arch = "wasm32"), expect(dead_code, reason = "only the browser calls it; native tests check its keys"))]
mod signin_text;
#[cfg(target_arch = "wasm32")]
mod web;
#[cfg(target_arch = "wasm32")]
mod worker;

#[cfg(target_arch = "wasm32")]
fn main() {
    if web_sys::window().is_some() {
        web::start();
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    eprintln!("rustgis-web only runs in the browser: build it with `trunk build --release` in apps/rustgis-web");
}
