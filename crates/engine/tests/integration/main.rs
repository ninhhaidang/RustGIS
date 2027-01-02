//! Consolidated integration tests (one binary per crate to cut link time in CI).

#[path = "../common/mod.rs"]
mod common;
mod imagery_workflows;
mod mesh_exports;
mod prepared_workflows;
mod source_diagnostics;
mod source_services;
mod tile_exports;
mod vector_export_notices;

mod automation_and_log;
mod checkpoints;
mod command_limits;
mod connections_and_sources;
mod layer_references;
#[expect(clippy::disallowed_methods, reason = "a thread the system refuses fails the test, as it should")]
#[path = "../../../../tests/support/ogc_server.rs"]
mod ogc_server;
#[cfg(not(target_arch = "wasm32"))]
#[path = "../common/process_fixture.rs"]
mod process_fixture;
mod project_documents;
#[path = "../common/range_server_fixture.rs"]
mod range_server_fixture;
mod reports_and_presentations;
mod service_catalogues;
mod workflow_commands;
mod workflow_validation;

mod antimeridian_edit;
mod change_notices;
mod command_params;
mod credit_passed_on;
mod cut_reshape_trace;
mod define_projection;
mod field_time_zone;
mod geojson_crs;
mod geometry_calculator;
mod kml_duplicate_data;
mod layer_new;
mod link_choice;
mod map_system_places;
#[path = "../common/map_system_scan.rs"]
mod map_system_scan;
mod measurement_units;
mod move_shared_vertex;
mod never_silent_reading;
mod never_silent_roundtrip;
mod number_export_notices;
mod old_sidecar;
#[cfg(not(target_arch = "wasm32"))]
mod package_by_address;
#[cfg(not(target_arch = "wasm32"))]
mod package_text_case;
mod planetary_export;
mod polar_edits;
mod portable_projects;
#[cfg(target_os = "linux")]
mod private_ca;
mod project_save;
mod project_save_roundtrip;
mod raster_crs_notices;
mod read_routes;
mod reading_loss_gdal;
mod reading_loss_table;
mod recovery_paths;
mod snap_boxes;
mod snapping_modes;
mod snapping_point_types;
mod source_details;
#[path = "../common/symbology_dem.rs"]
mod symbology_dem;
mod table_selection;
mod unplaced_gp;
mod unread_settings;
mod value_edit_copies;
mod vertex_snap_identity;
mod workflows;
mod xlsx_places;
mod zip_columns;
