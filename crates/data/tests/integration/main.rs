//! Consolidated integration tests (one binary per crate to cut link time in CI).

mod ambiguous_shapefile_zip;
mod date_properties;
#[cfg(not(target_arch = "wasm32"))]
mod extent_query_properties;
#[cfg(not(target_arch = "wasm32"))]
mod planetary_crs;
#[cfg(not(target_arch = "wasm32"))]
mod projection_methods;
mod raster_write_round_trip;
mod reprojection_round_trip;
mod shapefile_encoding;
mod utm_vs_proj;
#[cfg(not(target_arch = "wasm32"))]
mod view_memory;
mod xlsx_export;
mod zip_geotiff;
