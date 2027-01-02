//! Consolidated layout integration tests.

#[path = "../common/mod.rs"]
mod common;
mod layout_scale_font;
use common::raster_fixture::dem_b64;
use common::*;
use rustgis_engine::{Project, Session, sample};
use serde_json::{Value, json};

mod layout_documents;
mod layout_export;
mod publication_and_legend;

mod layout_align;
mod layout_bivariate;
mod layout_chart_notices;
mod layout_colorbar;
mod layout_credits;
mod layout_curved_lines;
mod layout_definition_query;
mod layout_edge;
/// An element's name is its own, and addresses it (#4352).
mod layout_element_names;
/// An extent indicator's fill (#4019).
mod layout_extent_fill;
mod layout_extents;
mod layout_files;
mod layout_frame_scale;
mod layout_frame_selected;
mod layout_frame_theme;
mod layout_grid_halo;
mod layout_grid_labels_outside;
mod layout_grid_step;
mod layout_grid_step_y;
mod layout_grid_type_steps;
mod layout_halo_damage;
mod layout_import_reads;
mod layout_legend_class_details;
/// Class details read from the fields of the layer (#5196).
mod layout_legend_class_fields;
mod layout_legend_counts;
mod layout_legend_font;
mod layout_legend_frame;
mod layout_legend_halo;
mod layout_legend_heat;
mod layout_legend_line_patch;
mod layout_legend_patch;
mod layout_legend_patch_shape;
mod layout_legend_patches;
mod layout_legend_row;
mod layout_legend_scaling;
mod layout_legend_sizes;
mod layout_legend_subtitle;
mod layout_legend_wrap;
mod layout_line_length;
mod layout_map_graticule;
mod layout_multi_grid;
mod layout_north_font;
mod layout_north_halo;
mod layout_north_svg;
/// Layout elements past the page's edge (#3389).
mod layout_off_page;
mod layout_open;
mod layout_panel_cut;
mod layout_panel_figures;
mod layout_picture_clip;
mod layout_profiles;
mod layout_publication_crs;
mod layout_publication_locators;
mod layout_publication_moves;
mod layout_publication_parts;
mod layout_publication_slides;
mod layout_publication_sources;
mod layout_publication_veiled;
mod layout_removed_layer;
mod layout_removed_map;
mod layout_repair_losses;
mod layout_report_text;
mod layout_rotation;
mod layout_scale_box;
mod layout_scale_division;
mod layout_scale_halo;
mod layout_sections;
mod layout_series_margin;
mod layout_slid_labels;
mod layout_table;
mod layout_text_halo;
mod layout_text_hatch;
mod layout_text_justify;
mod layout_text_literal;
mod layout_text_markup;
mod layout_text_outline;
mod layout_title;
mod layout_typed_values;
