//! Layout files (`.rgislayout`) written and read with a format header, so an older RustGIS
//! refuses what it can't keep (#2277).

use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

/// A session with one layout, and that layout as a bare file: no `format`, no `requires`.
fn with_layout() -> (Session, Value) {
    let mut s = crate::common::new_session(Project::default());
    s.run("layout.new", &json!({"page": "a4", "template": "map"})).unwrap();
    let bare = serde_json::to_value(&s.project.layouts[0]).unwrap();
    (s, bare)
}

/// The bare layout under a header.
fn headed(bare: &Value, format: u64, requires: Value) -> String {
    let mut v = bare.clone();
    v["format"] = json!(format);
    v["requires"] = requires;
    v.to_string()
}

#[test]
fn a_layout_file_needing_an_unknown_capability_is_refused_by_name() {
    let (mut s, bare) = with_layout();
    let text = headed(&bare, 2, json!(["layout-element-hologram"]));
    let err = s.run("layout.import", &json!({"text": text})).unwrap_err();
    assert!(err.contains("layout-element-hologram"), "{err}");
    assert!(err.contains("this layout needs"), "{err}");
    assert_eq!(s.project.layouts.len(), 1, "nothing imported");
}

#[test]
fn a_layout_file_of_a_newer_format_is_refused() {
    let (mut s, bare) = with_layout();
    let err = s.run("layout.import", &json!({"text": headed(&bare, 3, json!([]))})).unwrap_err();
    assert!(err.contains("format 3"), "{err}");
    assert_eq!(s.project.layouts.len(), 1, "nothing imported");
}

#[test]
fn a_layout_file_whose_requires_isnt_a_list_of_names_is_refused() {
    let (mut s, bare) = with_layout();
    for requires in [json!(5), json!(["layout-element-background", 1])] {
        let err = s.run("layout.import", &json!({"text": headed(&bare, 2, requires)})).unwrap_err();
        assert!(err.contains("as something other than names"), "{err}");
    }
    assert_eq!(s.project.layouts.len(), 1, "nothing imported");
}

#[test]
fn legacy_and_headed_layout_files_with_known_capabilities_open() {
    let (mut s, bare) = with_layout();
    // A file as every release so far writes it.
    s.run("layout.import", &json!({"text": bare.to_string()})).unwrap();
    // A header listing what this RustGIS knows.
    let text = headed(&bare, 2, json!(["layout-element-background"]));
    s.run("layout.import", &json!({"text": text})).unwrap();
    assert_eq!(s.project.layouts.len(), 3);
    assert_eq!(s.project.layouts[2].elements.len(), s.project.layouts[0].elements.len());
}

#[test]
fn a_layout_file_read_from_its_path_is_checked_too() {
    let (mut s, bare) = with_layout();
    let path = std::env::temp_dir().join(format!("rustgis-layout-files-{}.rgislayout", std::process::id()));
    std::fs::write(&path, headed(&bare, 2, json!(["layout-element-hologram"]))).unwrap();
    let refused = s.run("layout.import", &json!({"path": path.display().to_string()}));
    std::fs::write(&path, bare.to_string()).unwrap();
    let opened = s.run("layout.import", &json!({"path": path.display().to_string()}));
    let _ = std::fs::remove_file(&path);
    assert!(refused.unwrap_err().contains("layout-element-hologram"));
    opened.unwrap();
    assert_eq!(s.project.layouts.len(), 2);
}

#[test]
fn a_layout_file_requiring_scale_bar_details_opens() {
    let (mut s, bare) = with_layout();
    s.run("layout.import", &json!({"text": headed(&bare, 2, json!(["layout-scale-bar-details"]))})).unwrap();
    assert_eq!(s.project.layouts.len(), 2);
}

#[test]
fn a_layout_file_requiring_legend_fit_opens() {
    let (mut s, bare) = with_layout();
    s.run("layout.import", &json!({"text": headed(&bare, 2, json!(["layout-legend-fit"]))})).unwrap();
    assert_eq!(s.project.layouts.len(), 2);
}

#[test]
fn a_layout_file_requiring_picture_source_opens() {
    let (mut s, bare) = with_layout();
    s.run("layout.import", &json!({"text": headed(&bare, 2, json!(["layout-picture-source"]))})).unwrap();
    assert_eq!(s.project.layouts.len(), 2);
}

#[test]
fn a_layout_file_requiring_text_block_opens() {
    let (mut s, bare) = with_layout();
    s.run("layout.import", &json!({"text": headed(&bare, 2, json!(["layout-text-block"]))})).unwrap();
    assert_eq!(s.project.layouts.len(), 2);
}

/// What `layout.save` writes for the layout at `layout`, as text and as a value.
fn saved_file(s: &mut Session, layout: usize, tag: &str) -> (String, Value) {
    let path = std::env::temp_dir().join(format!("rustgis-layout-save-{}-{tag}.rgislayout", std::process::id()));
    let ran = s.run("layout.save", &json!({"layout": layout, "path": path.display().to_string()}));
    let text = std::fs::read_to_string(&path);
    let _ = std::fs::remove_file(&path);
    ran.unwrap();
    let text = text.unwrap();
    let value = serde_json::from_str(&text).unwrap();
    (text, value)
}

/// A saved layout file requires what its elements use, as the fixture that holds only that layout
/// requires: the eleven capabilities, two of them at once, and none. Imported into a project without
/// the layout, it is the same layout, and saved again it is the same file.
#[test]
fn a_saved_layout_file_requires_what_its_elements_use_and_reads_back_the_same() {
    for (name, fixture) in [
        ("background", include_str!("../../../../schema/fixtures/layout_element_background.rgis")),
        ("ink", include_str!("../../../../schema/fixtures/layout_element_ink.rgis")),
        ("wrap", include_str!("../../../../schema/fixtures/layout_element_wrap.rgis")),
        ("text-block", include_str!("../../../../schema/fixtures/layout_text_block.rgis")),
        ("data", include_str!("../../../../schema/fixtures/layout_chart_data.rgis")),
        ("look", include_str!("../../../../schema/fixtures/layout_chart_look.rgis")),
        ("classes", include_str!("../../../../schema/fixtures/layout_chart_classes.rgis")),
        ("stack", include_str!("../../../../schema/fixtures/layout_chart_stack.rgis")),
        ("facing", include_str!("../../../../schema/fixtures/layout_chart_facing.rgis")),
        ("outline", include_str!("../../../../schema/fixtures/layout_chart_outline.rgis")),
        ("treemap", include_str!("../../../../schema/fixtures/layout_chart_treemap.rgis")),
        ("percent", include_str!("../../../../schema/fixtures/layout_chart_percent.rgis")),
        ("range", include_str!("../../../../schema/fixtures/layout_chart_range.rgis")),
        ("range-groups", include_str!("../../../../schema/fixtures/layout_chart_range_groups.rgis")),
        ("border", include_str!("../../../../schema/fixtures/layout_frame_border.rgis")),
        ("frame-picture-text-shadow", include_str!("../../../../schema/fixtures/layout_frame_picture_text_shadow.rgis")),
        ("layer-shape", include_str!("../../../../schema/fixtures/layout_frame_layer_shape.rgis")),
        ("shape-buffer", include_str!("../../../../schema/fixtures/layout_frame_shape_buffer.rgis")),
        ("shape-selected", include_str!("../../../../schema/fixtures/layout_frame_shape_selected.rgis")),
        ("section", include_str!("../../../../schema/fixtures/layout_section.rgis")),
        ("profile", include_str!("../../../../schema/fixtures/layout_profile.rgis")),
        ("section-line", include_str!("../../../../schema/fixtures/layout_section_line.rgis")),
        ("profile-fills", include_str!("../../../../schema/fixtures/layout_profile_fills.rgis")),
        ("profile-highlight", include_str!("../../../../schema/fixtures/layout_profile_highlight.rgis")),
        ("bivariate", include_str!("../../../../schema/fixtures/layout_bivariate.rgis")),
        ("bivariate-shares", include_str!("../../../../schema/fixtures/layout_bivariate_shares.rgis")),
        ("legend-text", include_str!("../../../../schema/fixtures/layout_legend_text.rgis")),
        ("legend-fit", include_str!("../../../../schema/fixtures/layout_legend_fit.rgis")),
        ("legend-class-labels", include_str!("../../../../schema/fixtures/layout_legend_class_labels.rgis")),
        ("legend-hidden-classes", include_str!("../../../../schema/fixtures/layout_legend_hidden_classes.rgis")),
        ("legend-headings", include_str!("../../../../schema/fixtures/layout_legend_headings.rgis")),
        ("legend-class-titles", include_str!("../../../../schema/fixtures/layout_legend_class_titles.rgis")),
        ("legend-patches", include_str!("../../../../schema/fixtures/layout_legend_patches.rgis")),
        ("legend-counts", include_str!("../../../../schema/fixtures/layout_legend_counts.rgis")),
        ("legend-subtitle", include_str!("../../../../schema/fixtures/layout_legend_subtitle.rgis")),
        ("legend-patch-size", include_str!("../../../../schema/fixtures/layout_legend_patch_size.rgis")),
        ("legend-patch-shape", include_str!("../../../../schema/fixtures/layout_legend_patch_shape.rgis")),
        ("legend-line-patch", include_str!("../../../../schema/fixtures/layout_legend_line_patch.rgis")),
        ("legend-scaling", include_str!("../../../../schema/fixtures/layout_legend_scaling.rgis")),
        ("legend-wrap", include_str!("../../../../schema/fixtures/layout_legend_wrap.rgis")),
        ("legend-font", include_str!("../../../../schema/fixtures/layout_legend_font.rgis")),
        ("legend-level-style", include_str!("../../../../schema/fixtures/layout_legend_level_style.rgis")),
        ("legend-halo", include_str!("../../../../schema/fixtures/layout_legend_halo.rgis")),
        ("grid-halo", include_str!("../../../../schema/fixtures/layout_grid_halo.rgis")),
        ("grid-labels-outside", include_str!("../../../../schema/fixtures/layout_grid_labels_outside.rgis")),
        ("grid-step-y", include_str!("../../../../schema/fixtures/layout_grid_step_y.rgis")),
        ("multi-grid", include_str!("../../../../schema/fixtures/layout_multi_grid.rgis")),
        ("legend-level-size", include_str!("../../../../schema/fixtures/layout_legend_level_size.rgis")),
        ("legend-nested-sizes", include_str!("../../../../schema/fixtures/layout_legend_nested_sizes.rgis")),
        ("extent-indicators", include_str!("../../../../schema/fixtures/layout_extent_indicators.rgis")),
        ("extent-numbers", include_str!("../../../../schema/fixtures/layout_extent_numbers.rgis")),
        ("map-graticule", include_str!("../../../../schema/fixtures/layout_map_graticule.rgis")),
        ("extent-fill", include_str!("../../../../schema/fixtures/layout_extent_fill.rgis")),
        ("legend-order", include_str!("../../../../schema/fixtures/layout_legend_order.rgis")),
        ("legend-column-breaks", include_str!("../../../../schema/fixtures/layout_legend_column_breaks.rgis")),
        ("legend-one-row", include_str!("../../../../schema/fixtures/layout_legend_one_row.rgis")),
        ("picture-source", include_str!("../../../../schema/fixtures/layout_picture_source.rgis")),
        ("picture-clip", include_str!("../../../../schema/fixtures/layout_picture_clip.rgis")),
        ("scale-grid-text", include_str!("../../../../schema/fixtures/layout_scale_grid_text.rgis")),
        ("page-color", include_str!("../../../../schema/fixtures/layout_page_color.rgis")),
        ("plain", include_str!("../../../../schema/fixtures/layout_no_data.rgis")),
    ] {
        let project = Project::from_json(fixture).unwrap();
        // What the fixture was written with, not what this RustGIS works out for it.
        let expected = serde_json::from_str::<Value>(fixture).unwrap().get("requires").cloned();
        let layout = serde_json::to_value(&project.layouts[0]).unwrap();
        let mut s = crate::common::new_session(project.clone());
        let (text, file) = saved_file(&mut s, 0, name);
        assert_eq!(file["format"], json!(rustgis_engine::project::FORMAT), "{name}");
        assert_eq!(file.get("requires").cloned(), expected, "{name}");
        // Read into the same project without its layout, then saved again.
        let mut bare = project;
        bare.layouts.clear();
        let mut s = crate::common::new_session(bare);
        s.run("layout.import", &json!({"text": text})).unwrap();
        assert_eq!(serde_json::to_value(&s.project.layouts[0]).unwrap(), layout, "{name}");
        let (again, _) = saved_file(&mut s, 0, &format!("{name}-again"));
        assert_eq!(again, text, "{name}");
    }
}

/// A layout file holds one layout and no commands: what another layout of the project uses, or a
/// saved command, is the project's to require, not the file's.
#[test]
fn a_layout_file_requires_nothing_for_other_layouts_or_saved_commands() {
    let mut document: Value = serde_json::from_str(include_str!("../../../../schema/fixtures/layout_element_background.rgis")).unwrap();
    document["tasks"] = json!([{"name": "Task", "steps": [{"title": "Wrap", "command": "layout.addElement", "params": {"kind": "text", "text": "A", "wrap": true}}]}]);
    let mut s = crate::common::new_session(Project::from_json(&document.to_string()).unwrap());
    s.run("layout.new", &json!({"page": "a4", "template": "map"})).unwrap();
    // On the map view: an open layout is the project's own requirement (#3446).
    s.run("layout.close", &Value::Null).unwrap();
    let project = serde_json::to_value(&s.project).unwrap();
    assert_eq!(project["requires"], json!(["layout-element-wrap", "layout-element-background"]));
    let (_, background) = saved_file(&mut s, 0, "other-background");
    assert_eq!(background["requires"], json!(["layout-element-background"]));
    let (_, plain) = saved_file(&mut s, 1, "other-plain");
    assert_eq!(plain["format"], json!(rustgis_engine::project::FORMAT));
    assert!(plain.get("requires").is_none(), "{plain}");
}

/// A layout file with a scale bar that has details requires `layout-scale-bar-details`, so an
/// older RustGIS refuses it instead of drawing a plain bar; a plain bar's file requires nothing.
#[test]
fn a_layout_file_with_scale_bar_details_says_so_in_its_header() {
    let (mut s, _) = with_layout();
    s.run("layout.addElement", &json!({"kind": "scaleBar"})).unwrap();
    let (_, plain) = saved_file(&mut s, 0, "plain-bar");
    assert_eq!(plain["format"], json!(rustgis_engine::project::FORMAT));
    assert!(plain.get("requires").is_none(), "{plain}");
    s.run("layout.new", &json!({"page": "a4", "template": "map"})).unwrap();
    s.run("layout.addElement", &json!({"kind": "scaleBar", "subdivisions": 4})).unwrap();
    assert!(s.project.layouts[1].elements.iter().any(|e| e.kind.scale_bar_uses_details()));
    let (text, detailed) = saved_file(&mut s, 1, "detailed-bar");
    assert_eq!(detailed["requires"], json!(["layout-scale-bar-details"]));
    // This RustGIS reads it back.
    s.run("layout.import", &json!({"text": text})).unwrap();
    assert!(s.project.layouts[2].elements.iter().any(|e| e.kind.scale_bar_uses_details()));
}

/// A layout file with a legend that fits its box, leaves its layer names off or has more than
/// three columns requires `layout-legend-fit`, so an older RustGIS refuses it instead of drawing the
/// legend as set by hand, named and in three columns; a plain legend's file requires nothing.
#[test]
fn a_layout_file_with_a_fitted_legend_says_so_in_its_header() {
    let (mut s, _) = with_layout();
    let legend = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "legend").unwrap().id;
    let (_, plain) = saved_file(&mut s, 0, "plain-legend");
    assert_eq!(plain["format"], json!(rustgis_engine::project::FORMAT));
    assert!(plain.get("requires").is_none(), "{plain}");
    s.run("layout.update", &json!({"element": legend, "fit": "adjustColumns"})).unwrap();
    assert!(s.project.layouts[0].elements.iter().any(|e| e.kind.legend_uses_fit()));
    let (text, fitted) = saved_file(&mut s, 0, "fitted-legend");
    assert_eq!(fitted["requires"], json!(["layout-legend-fit"]));
    // This RustGIS reads it back.
    s.run("layout.import", &json!({"text": text})).unwrap();
    assert!(s.project.layouts[1].elements.iter().any(|e| e.kind.legend_uses_fit()));
}

/// A layout file with a picture that remembers its file requires `layout-picture-source`, so an
/// older RustGIS refuses it instead of saving the picture again without its file; one whose
/// pictures have no file requires nothing.
#[test]
fn a_layout_file_with_a_remembered_picture_says_so_in_its_header() {
    let (mut s, _) = with_layout();
    let image = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
    s.run("layout.addElement", &json!({"kind": "picture", "image": image})).unwrap();
    let (_, plain) = saved_file(&mut s, 0, "plain-picture");
    assert_eq!(plain["format"], json!(rustgis_engine::project::FORMAT));
    assert!(plain.get("requires").is_none(), "{plain}");
    // A picture an older file holds with no image, only its file, and one with both.
    let remembered = json!({"name": "Logos", "width": 200, "height": 100, "elements": [
        {"id": 1, "name": "North", "x": 5, "y": 5, "w": 40, "h": 20, "kind": {"Picture": {"image": "", "source": "/data/logos/north.png"}}},
        {"id": 2, "name": "Inset", "x": 50, "y": 5, "w": 20, "h": 20, "kind": {"Picture": {"image": image, "source": "/data/logos/inset.png"}}}
    ]});
    s.run("layout.import", &json!({"text": remembered.to_string()})).unwrap();
    let (text, kept) = saved_file(&mut s, 1, "remembered-picture");
    assert_eq!(kept["requires"], json!(["layout-picture-source"]));
    // This RustGIS reads it back.
    s.run("layout.import", &json!({"text": text})).unwrap();
    let sources: Vec<Option<&str>> = s.project.layouts[2].elements.iter().map(|e| e.kind.picture_source()).collect();
    assert_eq!(sources, [Some("/data/logos/north.png"), Some("/data/logos/inset.png")]);
}

/// A layout file with a text placed down its box, spaced or cased requires `layout-text-block`, so
/// an older RustGIS refuses it instead of drawing the text at the top, at the usual spacing and as
/// typed; a plain text's file requires nothing.
#[test]
fn a_layout_file_with_a_text_block_says_so_in_its_header() {
    let (mut s, _) = with_layout();
    s.run("layout.addElement", &json!({"kind": "text"})).unwrap();
    let (_, plain) = saved_file(&mut s, 0, "plain-text");
    assert_eq!(plain["format"], json!(rustgis_engine::project::FORMAT));
    assert!(plain.get("requires").is_none(), "{plain}");
    s.run("layout.new", &json!({"page": "a4", "template": "map"})).unwrap();
    s.run("layout.addElement", &json!({"kind": "text", "case": "upper"})).unwrap();
    assert!(s.project.layouts[1].elements.iter().any(|e| e.kind.text_uses_block()));
    let (text, cased) = saved_file(&mut s, 1, "cased-text");
    assert_eq!(cased["requires"], json!(["layout-text-block"]));
    // This RustGIS reads it back.
    s.run("layout.import", &json!({"text": text})).unwrap();
    assert!(s.project.layouts[2].elements.iter().any(|e| e.kind.text_uses_block()));
}
