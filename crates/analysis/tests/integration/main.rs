//! Consolidated integration tests (one binary per crate to cut link time in CI).

mod check_geometry;
mod compare_repairs;
mod contour;
mod dissolve_lines;
mod flowpath;
mod geometry_conversions;
mod join_field;
mod kept_systems;
mod merge;
mod overlay_systems;
mod polar;
mod repair_geometry;
mod spatial_join_merge;
mod summary_fields;
mod tabulate_intersection;
