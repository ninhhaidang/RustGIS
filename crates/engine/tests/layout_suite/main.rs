//! Consolidated layout integration tests.

#[path = "../common/mod.rs"]
mod common;
use common::*;
use rustgis_engine::{Project, Session, sample};
use serde_json::{Value, json};

mod layout_colorbar;
mod layout_definition_query;
mod layout_extents;
mod layout_files;
mod layout_grid_halo;
mod layout_grid_labels_outside;
mod layout_grid_step;
mod layout_grid_step_y;
mod layout_grid_type_steps;
mod layout_halo_damage;
mod layout_import_reads;
mod layout_legend_counts;
mod layout_legend_font;
mod layout_legend_halo;
mod layout_legend_patch;
mod layout_legend_patch_shape;
mod layout_legend_row;
mod layout_legend_sizes;
mod layout_legend_subtitle;
mod layout_line_length;
mod layout_multi_grid;
mod layout_north_font;
mod layout_north_halo;
mod layout_north_svg;
mod layout_open;
mod layout_panel_cut;
mod layout_panel_figures;
mod layout_profiles;
mod layout_publication_crs;
mod layout_publication_locators;
mod layout_publication_parts;
mod layout_report_text;
mod layout_rotation;
mod layout_scale_box;
mod layout_scale_halo;
mod layout_sections;
mod layout_table;
mod layout_text_halo;
mod layout_text_hatch;
mod layout_text_outline;
mod layout_typed_values;
