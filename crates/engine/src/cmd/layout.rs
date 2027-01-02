//! Home › Project (New Layout, Import Layout), Publish › Map Frames, Map Surrounds and Text, and
//! Publish › Output (Export Layout) and Save As (Layout File): page layouts.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::LazyLock;

use rustgis_data::error::ErrorCode;
use rustgis_geom::{Coord, Extent};
use rustgis_map::layout::{
    Anchor, Arrange, ArrowStyle, Background, CHART_BAR, CHART_BARS, CHART_OUTLINE, COLORBAR_TEXT_PT, ChartForm, ChartOrder, ChartOutline,
    ClassDetail, ClassDetails, ClassLabels, CoordFormat, ElementKind, ExtentIndicator, FeatureCounts, FontFamily, FrameShape,
    GRID_LABEL_PT, Grid, GridEdges, GridKind, GridStyle, Guides, HiddenClasses, LAYOUT_TEXT_SIZE, LEGEND_POINT_SCALE, LEGEND_ROW_GAP,
    LINE_SPACING, LabelPosition, LayerNames, LayerPatches, Layout, LegendFit, LegendHeading, LegendHeadings, LegendLevel, LegendLinePatch,
    LegendPatch, LegendPatchShape, LegendPatches, LegendScaling, LegendSizes, LegendStyles, LineDir, LineHead, MAX_CHART_BARS,
    MAX_CHART_DECIMALS, MAX_CHART_OUTLINE_WIDTH, MAX_COLORBAR_DECIMALS, MAX_COLORBAR_TICKS, MAX_GRID_WIDTH, MAX_GUIDES,
    MAX_LEGEND_CODE_CHARS, MAX_LEGEND_COLUMNS, MAX_LEGEND_LABEL_CHARS, MAX_LEGEND_LABELS, MAX_LEGEND_TEXT_CHARS, MAX_LINE_SPACING,
    MAX_SCALE_BEFORE_ZERO, MAX_SCALE_DECIMALS, MAX_SCALE_DIVISION_VALUE, MAX_SCALE_DIVISIONS, MAX_SCALE_SUBDIVISIONS, MAX_SECTIONS,
    MAX_TICK_MM, MAX_UNIT_LABEL_CHARS, MIN_ELEMENT_MM, MIN_LINE_SPACING, MIN_SCALE_DIVISION_VALUE, MapSeries, Orientation, PAGES,
    PatchForm, SCALE_BAR_TEXT_PT, SECTION_TICKS_KM, ScaleBarFit, ScaleBarStyle, ScaleLabelPosition, ScaleUnits, Section, SectionLine,
    Shadow, TABLE_TEXT_PT, TEXT_HALO_PT, TEXT_HATCH_SPACING, TEXT_HATCH_WIDTH, TEXT_OUTLINE_PT, TEXT_OUTLINE_WIDTH, TextAlign, TextCase,
    TextFill, TextHalo, TextHatch, TextOutline, TextVAlign, TickSide, UnitLabelPosition, fit_scale, line_angle, line_at_angle, line_length,
};
use rustgis_map::report::StatKind;
use rustgis_map::symbology::{Dash, MAX_DASH_STEP, MAX_DASH_STEPS};
use rustgis_map::{Map, Rgba};
use serde_json::{Value, json};

use super::{b, f, numbered, ps};
use crate::{CmdResult, CommandSpec as C, Session};

mod align;
mod bivariate;
use align::*;
pub(crate) use bivariate::BIVARIATE_ONLY_KEYS;
use bivariate::*;
mod chart;
mod checks;
use chart::*;
pub(crate) use checks::ElementChecks;
pub use checks::*;
mod elements;
pub use elements::add_element_reads_frame;
pub(crate) use elements::*;
mod export;
pub(in crate::cmd) use chart::say_chart_note;
pub(in crate::cmd) use export::chart_notice_lines_in;
pub use export::*;
mod files;
pub(crate) use files::*;
mod frame;
#[cfg(test)]
pub(crate) use frame::scale_box_auto;
use frame::*;
pub(crate) use frame::{frame_for_labels, frame_shape, frame_zoom_layers, frame_zoom_map, frame_zoom_target};
#[cfg(test)]
pub(crate) use text::text_fit_losses;
mod inputs;
pub(crate) use inputs::*;
mod legend;
#[cfg(test)]
pub(crate) use legend::LEGEND_LEVEL_KEYS;
use legend::*;
pub(in crate::cmd) use legend::{bar_settings_notice, say_unfitted_legends_in};
pub(crate) use legend::{
    legend_columns_param, legend_counts_param, legend_fit_param, legend_line_patch_param, legend_names_param, legend_one_row_param,
    legend_patch_height_param, legend_patch_shape_param, legend_patch_width_param, legend_scaling_param, legend_sizes_param,
    legend_styles_param, legend_subtitle_param, legend_wrap_width_param,
};
mod legend_fields;
use legend_fields::*;
mod picture;
pub(crate) use picture::gives_picture;
pub(in crate::cmd) use picture::say_pictures_not_drawn;
use picture::*;
pub(in crate::cmd) use picture::{PICTURE_ADDRESS, picture_named};
mod page;
use page::*;
pub(crate) mod preview;
pub use preview::*;
mod profile;
use profile::*;
mod publication;
pub use publication::*;
mod series;
pub use series::*;
mod text;
pub(crate) use text::*;
mod update;
use update::*;
mod view;
pub use view::*;

/// Most compressed page data a PDF export holds (less in the browser).
const PDF_BUDGET: usize = if cfg!(target_arch = "wasm32") { 256 << 20 } else { 1 << 30 };

/// Layout files: JSON with this extension.
pub const LAYOUT_EXTENSION: &str = "rgislayout";
/// Largest layout file read (64 MiB, pictures included).
pub(crate) const MAX_LAYOUT: u64 = 64 << 20;

pub fn commands() -> Vec<C> {
    vec![
        C::new("layout.new", "New Layout", "Home › Project", new_layout).roles(&[]).effects(crate::policy::Effects::NONE).params(
            r#"{"name"?: string, "page"?: "letter"|"legal"|"tabloid"|"a5"|"a4"|"a3"|"a2"|"a1"|"a0"|"slide-16x9"|"slide-4x3" (slide presets are landscape only), "orientation"?: "landscape"|"portrait", "width"?: mm, "height"?: mm, "template"?: "map" (frame, title, legend, north arrow, scale bar; the default)|"blank"}"#,
        ),
        C::new("layout.publication", "New Publication Layout", "Publish › Layout", publication).inputs(publication_inputs).roles(&[]).effects(crate::policy::Effects::NONE).param_effects(|p| {
            if p.get("coverage").is_some_and(|v| !v.is_null()) {
                crate::policy::Effects::NONE.with(crate::policy::Effect::Files)
            } else {
                crate::policy::Effects::NONE
            }
        }).params(
            concat!(
                r#"{"profile"?: "a4" (the default) | "letter"|"legal"|"tabloid"|"a5"|"a3"|"a2"|"a1"|"a0" (a sheet turned to portrait or landscape, whichever the area's map comes out larger on: its extent east to west against north to south, on the map's projection) | a size with its orientation: "a4-portrait"|"a4-landscape"|"letter-portrait"|"tabloid-landscape"|… for each of those sizes (a sheet: frame, title, subtitle, the map, a boxed footer, all scaled to the sheet)|"slide-16x9" (338.67 × 190.5 mm)|"slide-4x3" (254 × 190.5 mm) (fixed landscape slides, Panel by default, 30 pt titles and larger captions)|"figure-1col" (90 mm)|"figure-1.5col" (140 mm)|"figure-2col" (190 mm)|"thesis-full" (160 × 225 mm)|"thesis-half" (160 × 110 mm) (a figure: the map edge to edge, its title and sources left to the caption), "#,
                r#""extent"?: [west, south, east, north] in degrees that must fit (default: the map view), or in the map's coordinates with "crs", "#,
                r#""crs"?: the map's own coordinate system ("EPSG:32633" on a map in it, "EPSG:3857" on a Web Mercator map): "extent" is then a rectangle in it, framed as it is rather than as the box in degrees around it; refused for any other system, on the globe and on another body's map, "#,
                r#""name"?: string, "#,
                r#""title"?: text, "#,
                r#""subtitle"?: text, "#,
                r#""sources"?: text | [texts] (default on sheets: the visible layers' distinct credits, tile basemap and overlay attributions last, warning about visible layers without a credit; [] for none; any of the texts may hold a layer's figure as the layout's texts do: {count:Layer}, {sum:Layer:field}, {mean:…}, {min:…}, {max:…}, filled in when the page is drawn), "#,
                r#""reference"?: text | [texts] (default: the projection, datum and graticule; the projection and datum alone with "grid": "none"), "#,
                r#""note"?: text, "#,
                r#""author"?: text (default: "Made with RustGIS · {date}"; "" or [] for none), "#,
                r#""headings"?: [the sources' heading, the reference's heading, an editorial column's heading], "#,
                r#""language"?: "en" (the default)|"pt"|"es" (the language of the words the sheet writes by itself: the headings, the reference's lines, a UTM projection's name ("UTM fuso 24S"), the default credit, and {date} day first (04/12/2026) for pt and es, as layout.page's "date"; with pt and es the decimal mark is a comma unless "decimal" says otherwise; "headings", "reference", "author" and "decimal" given are kept as given; another language is refused with the list), "#,
                r#""scale"?: N (1:N, the main frame drawn at it, not rounded, centred on the extent's centre (the view's without an extent); an extent that doesn't fit at it is drawn cut, with a warning giving the scale it needs, and the map is never drawn smaller for the legend's room: a warning says when the legend has none; the answer's "scale" is N; default: the extent fitted at a round scale), "#,
                r#""locatorMap"?: a map's name in the project (the inset locator, with "locator": "inset", draws that map, its own layers and basemap, its shown layers whole, the main frame's area outlined on it; an unknown map is refused with the project's maps; default: the active map at a smaller scale around the area), "#,
                r#""locator"?: "globe" (a globe with the area outlined; the default on sheets, but for a map on the globe with no extent, the globe seen whole, which by default has no locator (one asked for by name is drawn) and no scale bar, the globe filling its frame) | "inset" (the surrounding region, the area outlined) | ["inset", "globe"] (both side by side, the globe outlining the inset) | "none" (the default on figures), "#,
                r#""decimal"?: "." (the default; "," with "language": "pt" or "es") | "," (graticule, scale bar and colorbar numbers and {scale} with a decimal comma: 0,05 and 1:6.300.000; a legend's Graduated Colors, Proportional Symbols and size-by numbers take the comma too), "#,
                r#""colorbar"?: "auto" (the default: the top visible raster with a colour scale, not drawn by classes, gets one, under the legend in its box; a raster drawn by classes has them in the legend's rows instead) | "none" (no colorbar, and the legend's box has no room for one), "#,
                r#""veil"?: true (the default: when no shape of the legend fits, a map that runs on past the extent, with a long legend, has what is outside the extent veiled and its surrounds grouped there, at up to half the scale on a sheet) | false (never veiled, and drawn at its scale; the map may still move aside), "#,
                r#""contextInLegend"?: false (the default: layers the placement takes as context around the data, polygons only outlined or, beside a layer drawn by classes or a raster, in one colour and running on past the frame, are left out of the legend, which a warning names) | true (the legend lists them), "#,
                r#""northArrow"?: "auto" (the default: none when the extent spans 20° or more on its longer side, where the graticule gives north, which a warning says) | "always" | "none" | {"show"?: "auto" | "always", "style"?, "fill"?, "outline"? as layout.update takes a north arrow's}, "#,
                r#""grid"?: "none" (no grid on the map frame, and no label strips inside it) | {a frame grid's options as layout.addElement takes them: type, crs, step, short, mgrs, color, width, labels, labelSize, style, tickLength, format, hemisphere, edges, labelOrientation, labelPosition (outside takes a ring from the frame on the labelled edges; not on an edge sheet), halo, haloColor, haloWidth; a graticule takes no crs, short or mgrs, a measured grid no format or hemisphere} over the default graticule (its step by the extent, labelled left and bottom, on a sheet all round); the label strips follow its labels, edges and labelSize (in points as given, not scaled with the sheet), a measured grid given no step keeps the one the frame draws, and the default reference and the answer's "grid" (type, crs, step, and stepY when given) give the step drawn, a step too fine for the frame as widened; without a grid the default reference names none and {grid} in a text reads "—", "#,
                r#""mapGraticule"?: true (default) | false (every map frame of the layout leaves out the map's own graticule, the map view keeping it; "grid" is the frame's own grid and is set apart), "#,
                r#""scaleBar"?: "none" | {a scale bar's options as layout.update takes them: style, units, divisions, color, fill, textSize, decimals, subdivisions, divisionsBeforeZero, labelPosition, unitLabel, unitLabelPosition, fit, divisionValue; textSize in points as given, not scaled with the sheet} (none on a globe shown whole, whatever is asked), "#,
                r#""legend"?: "none" (no legend; a colorbar keeps its box, and the answer's "legendColumns" is null) | {"title"?: text, "columns"?: 1 to 6 (that many; the placement picks 1 to 3 otherwise), "exclude"?: [layer names] (left out besides the context ones)}, "#,
                r#""legendBox"?: "auto" (the default: over the map, the legend has no box where the map shows nothing under it but its light plain paper or water, with no layer, context, basemap shape or graticule line there and no veil; the answer's "legendBox" says whether it has one) | "always", "#,
                r#""style"?: "classic" (the paper default: the title over the map, the footer under it) | "banner" (the title and subtitle in a band of the accent colour across the top) | "panel" (the slide default: the map at the left, a panel at the right with the title, locator, legend, sources and reference) | "editorial" (the title large in serif, a column at the right with the note, the locator and the legend) | "modular" (cards on a light page: the map, the locator and the legend each in one, the sources and reference in tinted ones) | "poster" (the page in the accent colour, the title in light text, the map in a light card, the footer in darker blocks) | "edge" (the map from one side of the page to the other with no border, a kicker and the title over it, the footer with no boxes under a thin rule) | "mosaic" (the classic sheet with its map area split into a key map, which takes the legend, scale bar, north arrow and locator, and a grid of detail maps that "panels" lists, each numbered as the key map numbers its outline) (a sheet's arrangement; figures leave it to the caption), "#,
                r#""panels"?: 1 to 6 [west, south, east, north] in degrees, or {"extent": [w, s, e, n] | "bookmark": a bookmark's name, "label"?: text (on the number's plate), "scale"?: N (1:N, centred on the extent)} (a mosaic sheet's detail maps, each fitted at a round scale unless given one; without "extent" the key map holds them all; "crs" doesn't apply to them), "#,
                r##""paper"?: "#RRGGBB" (an edge sheet's page colour, as layout.page's "color"; white by default; on a dark one its texts are light), "##,
                r#""kicker"?: text (an edge sheet's short line in spaced capitals over the title, in the accent colour), "#,
                r#""figures"?: up to three {"value": text, "label"?: text} (a sheet's headline figures: an edge sheet's in columns under the map, a panel sheet's stacked in its panel; a value may hold layer statistics such as {count:Layer}), "#,
                r#""accent"?: a colour as #RRGGBB (the style's colour: its band, panel tint, headings and rules, a poster's page), "#,
                r#""arrangement"?: "best" (the default: the favourite, each arrangement by name and each saved with layout.arrangement laid out, the one moving the least area off its corners kept, then the one leaving the least over the data, the favourite on a tie) | "favourite" (layout.arrangement's) | an arrangement by name (built in or saved) or corner by corner, as layout.arrangement takes (the corners the locator, north arrow, legend and scale bar are at home in; one covering what the map draws there still moves), "#,
                r#""coverage"?: "*.png" (writes the coverage grid the placement searched, as it settled on it, three pixels a cell: what the map draws dark, the free cells white, both tinted blue in the strips the graticule's labels keep, the surrounds placed over the map outlined in red; the answer gives its path)} → a new layout of the active map at a round scale (or "scale"), its texts wrapped to their boxes; {projection}, {datum} and {grid} in the texts are filled from the map"#,
            ),
        ),
        C::new("layout.arrangement", "Favourite Arrangement", "Publish › Layout", arrangement).roles(&[]).effects(crate::policy::Effects::NONE).param_effects(|p| {
            if ["save", "remove", "favourite"].iter().any(|k| p.get(*k).is_some_and(|v| !v.is_null())) {
                crate::policy::Effects::NONE.with(crate::policy::Effect::Reserved)
            } else {
                crate::policy::Effects::NONE
            }
        }).view().params(
            concat!(
                r#"{"favourite"?: "classic" (the locator top left, the north arrow top right, the legend bottom left, the scale bar bottom right) | "mirrored" | "legendRight" | "legendTop" | {"locator", "northArrow", "legend", "scaleBar": "top-left"|"top-right"|"bottom-left"|"bottom-right", each a corner of its own} | a saved arrangement's name, "#,
                r#""save"?: a name (1 to 40 characters, not a built-in one nor "best", "favourite", "custom" or "veil"; one saved under it already, case aside, is replaced) to save "arrangement" under (at most 20 saved), "#,
                r#""arrangement"?: what "save" saves: an arrangement by name, or a corner for each surround as "favourite" takes them (refused without "save"), "#,
                r#""remove"?: a saved arrangement's name (a favourite named after it keeps its corners, unless "favourite" gives another)} → the favourite arrangement of publication layouts and those saved by name (kept with the app's preferences), the favourite's corners, the arrangements by name and the saved ones' corners; a removal, then a save, then the favourite; with none of them given, they are only shown"#,
            ),
        ),
        C::new("layout.activate", "Open Layout", "Browser", |s, p| {
            let i = index(s, &by_name(p))?;
            s.active_layout = Some(i);
            Ok(json!({"layout": i}))
        }).inputs(named_object_inputs).roles(&[]).effects(crate::policy::Effects::NONE)
        .view()
        .params(r#"{"name": string | "layout": name|index}"#),
        C::new("layout.close", "Show Map", "Browser", |s, _| {
            s.active_layout = None;
            Ok(Value::Null)
        }).inputs(close_inputs).roles(&[]).effects(crate::policy::Effects::NONE)
        .view(),
        C::new("layout.remove", "Delete Layout", "Browser", |s, p| {
            let i = index(s, &by_name(p))?;
            s.project.layouts.remove(i);
            // Deleting another layout keeps the one open (a layout tab's close button).
            s.active_layout = match s.active_layout {
                Some(a) if a > i => Some(a - 1),
                Some(a) if a < i => Some(a),
                _ => None,
            };
            Ok(Value::Null)
        }).inputs(named_object_inputs).roles(&[]).effects(crate::policy::Effects::NONE)
        .params(r#"{"name"?: string, "layout"?: name|index (instead of name; default: the open layout)}"#),
        // The order of the layout tabs and the Browser's layouts (#2802); the open one stays open.
        C::new("layout.move", "Move Layout", "Browser", |s, p| {
            let from = index(s, &by_name(p))?;
            let to = super::move_item(s, |s| &mut s.project.layouts, from, p)?;
            s.active_layout = s.active_layout.map(|a| super::after_move(a, from, to));
            Ok(Value::Null)
        }).inputs(named_object_inputs).roles(&[]).effects(crate::policy::Effects::NONE)
        .params(r#"{"name"?: string, "layout"?: name|index (instead of name; default: the open layout), "to": index (0: first; past the end: last)}"#),
        C::new("layout.rename", "Rename Layout", "Browser", |s, p| {
            let name = ps(p, "newName").map(str::trim).filter(|n| !n.is_empty()).ok_or("newName is required")?;
            let i = index(s, &by_name(p))?;
            let name = super::within("newName", "a layout's name", name, super::MAX_NAME)?;
            // Unique among the other layouts, so names keep finding one layout.
            let unique = numbered(&name, |n| s.project.layouts.iter().enumerate().any(|(j, l)| j != i && l.name.eq_ignore_ascii_case(n)));
            if let Some(l) = s.project.layouts.get_mut(i) {
                l.name = unique.clone();
            }
            super::say_name_cut(s, "Rename Layout", "the name given", &name, &unique);
            Ok(json!({"name": unique}))
        }).inputs(named_object_inputs).roles(&[]).effects(crate::policy::Effects::NONE)
        .params(r#"{"name"?: string, "layout"?: name|index (instead of name; default: the open layout), "newName": string}"#),
        // A copy of a layout with all its elements (#288), right after it and open. Element ids
        // are per layout, so legends and scale bars stay on their frames, which show the same maps.
        C::new("layout.duplicate", "Duplicate Layout", "Browser", |s, p| {
            let i = index(s, &by_name(p))?;
            // A name given past the limit is refused, as layout.rename refuses it, not cut (#2639).
            let given = ps(p, "newName").map(str::trim).filter(|n| !n.is_empty());
            let given = given.map(|n| super::within("newName", "a layout's name", n, super::MAX_NAME)).transpose()?;
            let mut l = s.project.layouts.get(i).ok_or("open a layout first")?.clone();
            let (name, cut) = super::copy_name("Duplicate Layout", given.as_deref(), &l.name, |n| {
                s.project.layouts.iter().any(|x| x.name.eq_ignore_ascii_case(n))
            });
            l.name = name.clone();
            l.renew_instance_id();
            if s.project.layouts.len() >= crate::project::MAX_LAYOUTS {
                return Err(format!("a project holds at most {} layouts; remove one first", crate::project::MAX_LAYOUTS));
            }
            s.project.layouts.insert(i + 1, l);
            s.active_layout = Some(i + 1);
            if let Some(cut) = cut {
                s.notify(cut, false);
            }
            Ok(json!({"name": name, "layout": i + 1}))
        }).inputs(named_object_inputs).roles(&[]).effects(crate::policy::Effects::NONE)
        .params(r#"{"name"?: string, "layout"?: name|index (instead of name; default: the open layout), "newName"?: string (default: "<layout> copy")}"#),
        C::new("layout.page", "Page Size", "Publish › Page Setup", page).inputs(object_inputs).roles(&[]).effects(crate::policy::Effects::NONE).params(
            r##"{"layout"?, "page"?: page id (including "slide-16x9"|"slide-4x3", landscape only when named; saved pages keep dimensions, so an orientation-only edit can turn any page), "orientation"?: "landscape"|"portrait", "width"?: mm, "height"?: mm, "decimal"?: "."|"," (the decimal mark of the numbers its surrounds print), "date"?: "yyyy-mm-dd"|"dd/mm/yyyy" (how its texts' {date} reads; left out: as it was), "color"?: "#RRGGBB" (the page's colour, painted under every element in the view and every export; opaque only; null or #FFFFFF: white, the default; left out: as it was)}"##,
        ),
        C::new("layout.addFrame", "Map Frame", "Publish › Map Frames", add_frame).inputs(add_frame_inputs).roles(&[]).effects(crate::policy::Effects::NONE).params(
            r#"{"layout"?, "shape"?: "rectangle"|"circle"|"ellipse"|"polygon"|"lasso"|{"layer": polygon layer of its map, "where"?: filter, "selectedOnly"?: true to take only its selected features, following the selection, "buffer"?: mm, -100 to 100} (the layer's polygons that the filter picks among those its definition query keeps, as the frame draws them, grown by the buffer on the page or shrunk when it is negative: cut to them, its border along them, the page showing outside them; drawn as its rectangle, and said, when they can't shape it), "points"?: [[u, v], …] (polygon/lasso, 0..1 across the frame, at most 10000 points), "map"?: name, "theme"?: the name of one of the map's themes, whose layers the frame shows whatever the map view shows (default: those the map shows), "mapGraticule"?: bool (default true; false leaves the map's own graticule out of the frame, the map view keeping it), "x"?, "y"?, "w"?, "h"?: mm}"#,
        ),
        C::new("layout.addElement", "Add Element", "Publish › Map Surrounds", add_element).inputs(element_inputs).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files)).params(
            concat!(
                r##"{"layout"?, "##,
                r##""kind": "northArrow"|"scaleBar"|"legend"|"colorbar"|"bivariate" (the key of a layer coloured by two variables: a grid of its Unique Values classes' colours, each class value naming its two classes, x first, as in "1-3" or "Low|High", 2 to 6 on each axis; x grows to the right and y upward, an arrow along each; a combination with no class, or one switched off, is an empty outlined cell, and a class of missing values has none, which a notice says)|"text"|"dynamicText"|"picture"|"table"|"chart"|"rectangle" (a neatline framing the page unless any of x, y, w, h is given)|"ellipse"|"circle"|"line"|"arrow"|"extentIndicator"|"grid"|"section" (a section line over a map frame, named at both ends, A and A', up to 26 a frame; as a grid or an extentIndicator, it adds no element: the reply's "element" is its frame, the one layout.update changes it on with "section", and "section" its name)|"profile" (a raster's profile along a section line of the frame, beside the frame on the side the line runs along, lined up with it: each sample is read at its point of the page line, through the frame's projection, so the curve is straight across from the place it comes from; its box is the frame's side, which it follows when the frame is moved or resized; a tilted frame, one on the globe, or a raster read in place draws none, which a notice and exports say), "##,
                r##""frame"?: a map frame's id or name (default: the first map frame; an unknown name, or an element that isn't a map frame, is refused; read by a northArrow, scaleBar, legend, colorbar, bivariate, table, chart, grid, extentIndicator, section or profile; other kinds ignore it, and say so), "##,
                r##""of"?: frame id (extentIndicator: the frame to outline, with "color" and "width" in points of 1/96 inch, default red and 2, or for a frame's first one the look it kept from indicators removed; a frame outlines up to 16 others, and giving one it outlines already restyles that outline), "##,
                r##""text"? (a text's words; {count:Layer}, {sum:Layer:field}, {mean:Layer:field}, {min:Layer:field} and {max:Layer:field} show the layer's figure, as {scale} shows the scale: of the first map frame's map, over the features the layer's definition query keeps, with the layout's decimal mark; one with no figure shows as written and says why), "##,
                r##""size"?, "##,
                r##""color"?: "#RRGGBB"|"#RRGGBBAA" (text, dynamicText, line, arrow, rectangle, ellipse, circle: its outline; extentIndicator; grid; section, default #A8431F; scaleBar; legend, colorbar, bivariate, table, chart, profile: the ink of its text and lines, default #222222, a chart's bars and a colorbar's or bivariate key's colours keeping theirs, and a table drawn without its white cells; refused for other kinds), "##,
                r##""bold"?: bool (text), "##,
                r##""italic"?: bool, "##,
                r##""align"?: "left"|"center"|"right"|"justify" (text, dynamicText: "justify" spreads each line the wrap breaks off a paragraph to the box's width by widening its spaces, its last line and a line without a space at the left; it needs "wrap": true, without which every line stays at the left), "##,
                r##""letterSpacing"?: points, -5 to 50 (text, dynamicText), "##,
                r##""rotation"?: degrees clockwise about the box's centre, 90 reading top to bottom and -90 bottom to top, kept within -180 to 180 (every kind but a map frame, a line and an arrow, which take none, nor does a grid, extent indicator or section), "##,
                r##""anchor"?: {"frame": map frame id, "lon": degrees, "lat": degrees} (the centre of the element's box is drawn where that frame's map shows the point, so the element follows the map as the frame's centre, scale or bearing change; where the frame doesn't show the point the element isn't drawn; every kind but a map frame, a line, an arrow, a profile, a grid, an extent indicator or a section), "##,
                r##""wrap"?: bool (text, dynamicText: broken into lines at spaces to fit the box's width when drawn, after its dynamic text is filled in, a word wider than the box broken across lines; default false, lines breaking only at the text's own line breaks; refused for other kinds), "##,
                r##""halo"?: bool (grid: behind its labels and MGRS squares' names, default true, drawn as their usual white border; text, dynamicText: a halo behind its letters; scaleBar: behind its numbers and unit; northArrow: behind its N; kept as text in PDF and SVG; legend: behind all its texts, vector in PDF and SVG; default false), "haloColor"?: "#RRGGBB"|"#RRGGBBAA"|""|null (grid, text, dynamicText, scaleBar, northArrow, legend; ""/null: white or dark, whichever stands out from a text's or bar's "color", an arrow's "outline" or each level of a legend's texts), "haloWidth"?: points 0-10|null (grid, text, dynamicText, scaleBar, northArrow, legend: how far it reaches beyond the letters; default and null 1; held to its range; refused for other kinds), "##,
                r##""valign"?: "top"|"middle"|"bottom" (text, dynamicText: where its block of lines sits down its box; default top; a block taller than its box is drawn from the top, its last lines left out, which a warning says; refused for other kinds), "##,
                r##""lineSpacing"?: 0.5 to 3 (text, dynamicText: the distance between its lines, a multiple of the usual; default 1; refused outside that range, and for other kinds), "##,
                r##""case"?: "none"|"upper"|"lower" (text, dynamicText: drawn in upper or lower case once its dynamic text is filled in, its text kept as typed; default none; refused for other kinds), "##,
                r##""markup"?: bool (text, dynamicText: draws the parts of its text marked **bold**, *italic*, {color=#A8431F}...{/color} and {size=8}...{/size} (points, 2 to 400; a line is as tall as its largest part) in that look, without the marks; they nest, a mark without its other end is drawn as typed, and a backslash before * or \ draws it as it is; default false, marks drawn as typed; refused for other kinds), "##,
                r##""flowPolygon"?: [[u,v], …]|null (text or dynamicText, 3 to 128 corners of a simple polygon in 0..1 from the top left of the box; wraps automatically from the top, null restores rectangular text), "##,
                r##""literal"?: bool (text, dynamicText: draws {date}, {map} and the other dynamic text as typed instead of filling it in; default false; refused for other kinds), "##,
                r##""font"?: "sans"|"serif"|an installed font family's name, as labels.fonts lists them (text, dynamicText, a northArrow's N, a scaleBar's labels and a legend's texts; a family not installed here is drawn in its fallback, and a serif where none is installed in the sans, with a warning; refused for other kinds), "##,
                r##""fallback"?: "sans"|"serif" (a named font's, where it isn't installed; default its own class, else sans), "##,
                r##""title"?: legend title (default "Legend"; wrapped within the legend's box); chart: its own title ("" for none; default: its field, or the statistic of its field by the group); profile: written over its curve ("" for none; default its layer's name), "##,
                r##""subtitle"?: text (legend: one line under its title, at the rows' text size, up to 200 characters; "" for none, the default; refused for other kinds), "##,
                r##""allClasses"?: bool (legend: every class, not only those the frame draws), "##,
                r##""hideOther"?: bool (legend: leave out <all other values>), "##,
                r##""showNoData"?: bool (legend: include Graduated Colors’ missing-value symbol; default false), "##,
                r##""exclude"?: [layer names] (legend: layers it leaves out though the map draws them), "##,
                r##""layerOrder"?: [layer names] (legend: these layers first, in this order, the others after them as the map draws them; the map is not changed), "##,
                r##""columnBreaks"?: [layer names] (legend: each of these layers starts a column, 5 at most, so "columns" above 1 and the fits that add columns are refused beside them), "##,
                r##""oneRow"?: bool (legend: every entry side by side in one row, however many, the layers' names on a line over their classes; "columns" above 1, "columnBreaks" and the fits that add columns are refused beside it; default false), "##,
                r##""columns"?: 1..6 (legend: the columns its rows are laid in; default 1; with a fit that adds columns, the fewest it starts from), "##,
                r##""textSize"?: points, 4 to 100 (legend: the size of its layers' names, its classes' labels and subtitle drawn at 17/18 of it (8.5 at the default 9; a "labelSizeFactor" of 18/17 draws the labels at it), its title, rows, swatches and gaps following in proportion and a point symbol keeping the size the map draws it at unless pointSymbols or pointScale is set; default 9; scaleBar: its labels, the room over the bar and between them following, the bar keeping its size; default 8; table: its text, its rows and columns following; default 8; colorbar: its labels, the bar making room for them; default 8; bivariate: its titles and shares, the cells making room for the titles; default 8; refused outside that range, and for other kinds unless null, as showNoData is), "##,
                r##""xTitle"?, "yTitle"?: text (bivariate: what each axis shows, the y one read from bottom to top; up to 200 characters, broken to up to 3 lines along its axis; "" for none, the default), "##,
                r##""xClasses"?, "yClasses"?: [texts or numbers] (bivariate: the parts of the class values along an axis, low to high, each once, as ["Low", "Medium", "High"]; default, [] and null: numbers by value, other texts in the order the layer lists its classes, which a notice gives), "##,
                r##""shares"?: bool (bivariate: each cell's share of the key's classes, as a percentage, adding up to 100: of the features the layer's definition query, display filters and time window keep, wherever the frame looks; not written, which a notice says, for a layer read from its source a part at a time or with too many features to class by an expression; default false), "##,
                r##""classLabels"?: {"<layer>": {"<class label>": "<text>"}} (legend: its own text for a class, by the label the layer shows for it, up to 200 characters; the layer keeps its label; a layer or class it can't find is refused), "##,
                r##""hiddenClasses"?: {"<layer>": ["<class label>"]} (legend: classes it leaves out though the map draws them, by the label the layer shows for each, as classLabels names them; a layer with every class left out goes; a layer or class it can't find is refused), "##,
                r##""classDetails"?: {"<layer>": {"<class label>": {"code"?: "<text>", "title"?: "<text>", "text"?: "<text>"}}} | {"<layer>": {"code"?: "<field>", "title"?: "<field>", "text"?: "<field>"}} (legend: what it writes for a class, by the label the layer shows for it, as classLabels names them: the code in the middle of its patch, dark or light by the patch's colour, 20 characters at most; the title in bold in place of its label, so not with a classLabels text, 200 characters at most; the text under the title or label, smaller, broken to wrapWidth or without one only at its own line breaks and past 500 characters, 1000 characters at most; a code on a line or point row, or one its patch has no room for at half the label's size, isn't drawn, and nested sizes keep their labels alone, both said when the legend is drawn; with fields, a text each, the values of the first feature the frame draws of every class of Unique Values or Graduated Colors (by the definition query, the time window and the display filters at its scale), read once, when the command runs, so run it again after the data changes: an empty one leaves that part out, one past its limit is cut, one that other features of the class don't have is taken, a class without such a feature keeps what it had, and the features of <all other values> or No data aren't read, each said; a layer read from its file a part at a time, or with too many features to class by its expression, is refused), "##,
                r##""headings"?: [{"text": "<heading>", "layers"?: [layer names], "classes"?: {"<layer>": ["<class label>"]}}] (legend: each heading, bold and a little larger than a layer's name, starts a block of the layers it names and of the classes it names by the label their layer shows, as hiddenClasses names them, a class going under its heading over its layer's; within a block rows keep the map's order, what no heading names stays first, and a block isn't split across columns unless it is taller than one; 100 headings and 200 characters a text at most, naming 1000 layers and classes at most; a heading naming nothing, a layer or class it can't find, or one named twice, is refused; a name the headings hold already is kept when it no longer matches; what one names that the legend doesn't show is said when the legend is added or changed; not with oneRow or columnBreaks), "##,
                r##""patches"?: {"<layer>": {"fill"?: "#RRGGBB"|"#RRGGBBAA", "outline"?: "#RRGGBB"|"#RRGGBBAA", "width"?: 0..20 points, "shape"?: "box"|"line"}} or {"<layer>": {"<class label>": {…}}} (legend: a patch of its own for all of a layer's rows, or for a class by the label the layer shows for it. A key left out keeps what the row draws. Line rows: without "outline" the layer's stacked strokes stay. "width" is then the widest stroke's, and the other widths, the dashes and the offsets change in proportion. Offsets grow only as far as the row allows. Marks and arrows keep their size. With "outline" the row is one solid line in that colour. Area rows: without "fill" the stacked fills stay. With "fill" the row has one solid fill. Point rows: drawn plain, without stacked marks. "shape" draws a line or area row as a box or a line. A line drawn as a box has its strokes on the box's edge, without offsets, markers and arrows, and is clear inside without "fill". "shape" is refused for a point layer. A layer or class it can't find is refused. A layer drawn as a heat map or bins takes no patch, as its row is a colour bar), "##,
                r##""patchWidth"?: 4..100 points (1/96 inch), "patchHeight"?: 3..100 (legend: the points (1/96 inch) a line, polygon or raster class row's patch is wide and tall at the default text size, 16 and 9 unless set; they grow with textSize; a point symbol keeps the size the map draws it at unless pointSymbols or pointScale is set, and a legend of points only keeps the patch width's room before its labels; patchWidth also sizes the colour bar of a heat map or bins, patchHeight doesn't; refused for other kinds), "##,
                r##""patchShape"?: "rectangle"|"rounded"|"circle" (legend: the shape of a polygon, raster class or geometry-less row's patch, a rectangle unless set; rounded corners are a quarter of its shorter side, a circle is as wide as that side; refused for other kinds), "##,
                r##""linePatch"?: "zigzag" (default) | "straight" (legend: every line row's patch bent up and down within the patch's height, or one horizontal stroke across its width at its middle, with the layer's dashes, markers and stacked strokes at their offsets; refused for other kinds), "##,
                r##""pointSymbols"?: "map" (default) | "text", "pointScale"?: 0.5..4 (legend: how large its point symbols are, nested sizes too: as the map draws them, or that size times textSize / 9, so they grow and shrink with its text; pointScale multiplies either, 1 unless set; rows and the column of symbols grow with them, up to 2048 points; refused for other kinds), "##,
                r##""rowGap"?: 0.5..3 (legend: how many times the usual spacing its layers' and classes' rows take, 1 unless set: each row takes as much of a plain row's height more or less; closer rows stop where their texts or their symbols' ink would touch, in a usual legend at about 0.9; the title, headings, names over classes, legend pictures and columns keep theirs; refused for other kinds), "##,
                r##""wrapWidth"?: mm, 5..2000 (legend: a layer name or class label wider than this is broken into lines, at spaces and inside a longer word, its row growing by them; 0 for none, the default; a block of nested sizes and the subtitle stay as they are; refused for other kinds), "##,
                r##""titleBold"?: bool, "titleColor"?: "#RRGGBB"|"#RRGGBBAA", "layerNameBold"?: bool, "layerNameColor"?: "#RRGGBB"|"#RRGGBBAA", "labelBold"?: bool, "labelColor"?: "#RRGGBB"|"#RRGGBBAA" (legend: the weight and colour of its title, of its layers' names and of its classes' labels; unset, the title and the names over classes are bold, the rest regular, all in the legend's ink; refused for other kinds), "##,
                r##""titleSizeFactor"?, "layerNameSizeFactor"?, "labelSizeFactor"?: 0.5 to 3 (legend: how many times its usual size that level is drawn at, a larger one's rows growing with it; null gives it back; refused for other kinds), "##,
                r##""sizes"?: "rows" (default) | "nested" (legend: a point layer's rows of marker sizes drawn as one block, the markers one inside another on a common base, each led to its value; refused for other kinds), "##,
                r##""showCounts"?: bool (legend: each class row, and a one-symbol layer's row, ends in the number of features the layer's filters keep; default false; none for rasters, web layers, size and diagram rows, layers read in place other than from a local Shapefile, GeoPackage, FlatGeobuf or GeoParquet (each of those is read whole to count), or Unique Values by an expression over too many features and classes; refused for other kinds), "##,
                r##""showLayerNames"?: bool (legend: the name over each layer's classes and over a web layer's legend picture; default true; a layer drawn in one symbol, or as a heat map or bins, keeps its name; refused for other kinds), "##,
                r##""orientation"?: "horizontal"|"vertical" (colorbar; chart: bars running across, the default, or columns standing up, each label centred under its column), "##,
                r##""ticks"?: 2..21 (colorbar: labelled values, ends included; classes, unique values and a raster's stops are labelled at their own) or km, 0.001 to 10000, or null (section: tick marks every so many km of ground from its A end, on the frame and on its profile's curve, up to 100), "##,
                r##""tickSide"?: "below"|"above"|"right"|"left" (colorbar), "##,
                r##""reverse"?: bool (colorbar: high values first), "##,
                r##""fill"?: "#RRGGBBAA" (rectangle, ellipse, circle, northArrow; text, dynamicText: "solid" (its color, the default) | "none" (its outline alone, which it then needs) | {"hatch": {"angle"?: degrees counter-clockwise from the baseline, default 0, "spacing"?: 0.1–20 pt, "width"?: 0.05–5 pt}} (lines in its color inside the letters, spacing and width 0.9 and 0.35 pt at 30 pt and in step with its size until set, each kept when left out and null for its default; a spacing under the width is refused) | "hatch" (a level one) | null (solid); scaleBar: the alternating bar's light divisions, default white; profile: under its curve, default #D8C8A8, null for none; extentIndicator: inside its outline, null for none; refused for other kinds), "##,
                r##""width"?: outline width in points of 1/96 inch (rectangle, ellipse, circle; 0 for none) or line width in those points (line, grid; section, 0.1 to 20, default 1.5), "##,
                r##""radius"?: mm, 0 to 50 (rectangle: rounded corners; picture: its rounded clip's corners, default 3, refused with another clip), "##,
                r##""clip"?: "rectangle"|"circle"|"ellipse"|"rounded" (picture: the shape its image is cut to; "rectangle", the default, fits the whole image in its box as before; any other shape is covered by the image, centred and cut, never stretched: "circle" the largest circle centred in its box, "ellipse" the one filling it, "rounded" its box with its corners rounded by radius; PNG and the page leave what is under it showing outside the shape, PDF and SVG cut the image with a clip path; a background follows the shape, grown by its padding, its outline drawn over the image; refused for other kinds), "##,
                r##""dash"?: [points (1/96 inch), …] (line, arrow, section, and a rectangle's, ellipse's or circle's outline: dash, gap, … in turn, as layer.lineStrokes takes it, at most 8, each 0 to 500; an arrow's heads stay solid; [] or null for solid; refused, null too, for other kinds), "##,
                r##""dir"?: "horizontal"|"vertical"|"falling"|"rising" (line), "##,
                r##""head"?: "none"|"end"|"start"|"both" (line; default "end" for an arrow), "##,
                r##""points"?: [[x, y], …] (line, arrow: 2 to 32 points in mm on the page, the smooth curve through them from its start to its end, each head following it there; given without x, y, w, h, dir, angle or length; section of direction path: [[longitude, latitude], …] instead of "layer" and "where", the line's vertices, 2 to 10000), "##,
                r##""angle"?: degrees anticlockwise from pointing right, centred on the page unless x or y is given (line, arrow; it sets the box and the direction, so w, h and dir are not used with it), "##,
                r##""length"?: mm (line, arrow: how long it is, 0.1 to 5000; along angle with an angle, else along dir (horizontal by default), and without angle not given with w or h; a length under 1.3 that an angle can't draw within 0.025 mm of it, as it draws lines under 0.25 mm across level or upright, is refused; default, with neither, 40% of the page's shorter side and at least 10 mm, which a falling or rising line takes as its box's width, so the line is about 17% longer), "##,
                r##""image"?: base64, "##,
                r##""svg"?: SVG text (northArrow: drawn in place of the arrow and its N, which the SVG draws itself as paths, in fill and outline where it has param(fill) and param(outline), and turned with the map; refused when it has filters, text, images, links to other files or animation, or more than a marker's SVG may, or over 256 KiB of text; the style, font, fallback and halo are kept and have no effect while it has one, and giving them says so; refused for other kinds), "##,
                r##""path"?: picture file (picture: read, and remembered as its file, so a picture whose image goes missing names it and layout.update can read it again; an address is refused, and image and path together; northArrow: an SVG file, read as svg is, not remembered, svg and path together refused; refused in the browser, which has no file paths: give its image or svg; refused for other kinds), "##,
                r##""layer"?: name|id (table, chart; colorbar: a raster layer, or a vector layer drawn by Graduated Colors (a box per class, its bounds at the edges, classes switched off left out), default the top visible raster with a colour scale, not drawn by classes, which a legend lists; bivariate: a vector layer drawn by Unique Values, a field's or an expression's, without stacked strokes or fills, default the top visible one that fits; profile: a raster layer held whole, not read in place, default the top one shown), "##,
                r##""field"?: (chart: a numeric field, default the layer's first; any field when it groups and counts, default then the field it groups by), "##,
                r##""label"?: a field (chart: each bar's label when not grouped), "##,
                r##""group"?: a field (chart: a bar per value of this field, its statistic of field over that value's features; blank values make one "(blank)" bar; default none, a bar per feature), "##,
                r##""statistic"?: "sum" (the default)|"count" (features, numbers or not)|"mean"|"min"|"max" (chart, grouped), "##,
                r##""order"?: "descending" (the default: largest first)|"ascending"|"category" (by label, A to Z)|"layer" (as the features come)|"difference" (drawn as a range: the largest difference between a row's two values first; bars kept in it go largest first) (chart), "##,
                r##""bars"?: 1..100 (chart: the most bars drawn, default 20), "##,
                r##""other"?: bool (chart: the bars past "bars" gathered in a last Other bar, its statistic over their features, their sum when not grouped, last whatever the order; default false: left out, which a warning says, as it says features with no number left out), "##,
                r##""stack"?: a field (chart, grouped by another field, summing or counting: each bar split by this field's values, a stretch per value in the key over the bars, the values its bars show by their total, largest first (A to Z when ordered by category), past 8 values 7 and a grey Other, which a warning counts; in the palette diagrams take, or with classes in the colour each value's features share on the map, a value with several keeping its palette colour, which a warning counts; values written are the bar's total; default none), "##,
                r##""values"?: bool (chart: each bar's value written past its end, its thousands apart with commas; default false), "##,
                r##""decimals"?: "auto" (the default: a chart's values up to 2, the zeros they end in dropped; a scale bar's labels each the decimals it needs, as before)|0..6 (chart: its values' decimals)|0..3 (scaleBar: its labels' decimals, fixed, with the thousands set apart)|0..6 (colorbar: its labels' decimals, fixed, with the thousands set apart; "auto", its default, shortens classes' and values' labels), "##,
                r##""barColor"?: "#RRGGBB"|"#RRGGBBAA" (chart: its bars' colour, default #3B82C4), "##,
                r##""classes"?: bool (chart: each bar in the colour its features have on the map, by the layer's symbology classes: a bar per feature its feature's, a grouped bar the colour its features share; a bar whose features have several, which a warning counts, and an Other bar keep barColor; default false), "##,
                r##""labelAlign"?: "left" (the default)|"right" (chart: bars running across have their labels at the left of their column, or at its right against the bars), "##,
                r##""mirror"?: bool (chart: drawn as its mirror image, its text reading as ever: bars running across from the right, their labels at the right, or columns hanging from the top, their labels over them; beside a chart drawn the usual way the two face each other; default false), "##,
                r##""max"?: a number above 0|"auto" (chart: the value at the far end of its bars' room, so charts given the same one share a scale; a bar past it runs to that end, which a warning counts; default "auto", its bars' own; drawn as a range, any number, the end of its scale; profile: any number, the value at its top, above "min"; default the samples' most, rounded up), "##,
                r##""hideLabels"?: bool (chart: its labels left out, their room given to the bars; default false), "##,
                r##""barOutline"?: {"color"?: "#RRGGBB"|"#RRGGBBAA" (default #222222), "width"?: points (1/96 inch), 0 to 5 (default 0.5; 0 for none)} (chart: a line round each bar, or each stretch of a stacked one; default none), "##,
                r##""form"?: "bars" (the default)|"treemap"|"range" (chart: the shape its bars' values are drawn as, from the same data; "range" draws a row per bar running across, or with "orientation": "vertical" a column standing up, a line in barColor (default light grey #BDBDBD) from its value at a circle to its field2's at a diamond, in endColors, which a key under the title names (endNames), on a scale from the smallest value rounded down, or min, to the largest, or max, with values each value written outside its end; a row with only one of its two values is left out, which a warning counts; it takes field2 and, grouped, a sum, mean, min or max of each field, or grouped without field2 draws each group's least and greatest value of field, whatever its statistic, refused with neither field2 nor group or counting two fields; it doesn't read other, mirror, stack, classes or barOutline, which are kept for bars and a notice names; "treemap" draws a box per bar, its area in proportion to its value, laid out squarified, the largest first from the top left and an Other box last whatever its size, in the bar's colour (barColor, or with classes its features' colour), with its name wrapped at spaces and, with values, its value (or with percent its share) inside in black or white, whichever contrasts more; a box too small for its text keeps its colour and a key under the boxes gives its swatch, name and value, in columns, a line wider than the chart cut with "…"; a bar of zero or below gets no box, a box under a point across is drawn wider than its share, a key line cut short, and a key or title leaving the boxes no room (a placeholder), which warnings count as losses with the code dropped.chart-shape; it takes a bar per feature, or grouped bars only summing or counting, refused with a mean, min or max; it doesn't read order (always largest first), orientation, labelAlign, mirror, max, hideLabels or stack, which are kept for bars and a notice names) (label, group, statistic, order, bars, other, stack, field2, values, decimals, barColor, classes, labelAlign, mirror, max, hideLabels, barOutline, form, percent, endColors and endNames refused for other kinds unless null, as showNoData is, a scaleBar's decimals aside), "##,
                r##""percent"?: bool (chart drawn as a treemap, with values: each value written as its share of the whole, a percentage with the chart's decimals and the layout's decimal mark, of every value above zero, those past "bars" included, so leaving bars out doesn't make the others' shares larger; a share above zero written as 0 is written as less than the least one shown, "< 0.1%" with one decimal; bars, and a chart with values off, keep it unread, which a notice says; default false), "##,
                r##""field2"?: a numeric field (chart drawn as a range: each row's second value, at its diamond, per feature or grouped the same statistic of it as of field; "" for none; another form keeps it unread, which a notice says), "##,
                r##""endColors"?: ["#RRGGBB"|"#RRGGBBAA", "#RRGGBB"|"#RRGGBBAA"] (chart drawn as a range: the colours of its first and second ends, default green #2E8B57 and orange #E67E22; null for those), "##,
                r##""endNames"?: [first, second] (chart drawn as a range: the names its key gives its two ends, up to 100 characters each, "" for a field's own name; default null, both fields' names), "##,
                r##""rows"?, "##,
                r##""fields"?: [field names] (table: its columns, in this order; default [], every field in the layer's order), "##,
                r##""header"?: bool (table: the row of field names; default true), "##,
                r##""sort"?: field (table: its rows ordered by this field, empty values first, numbers by value, dates by instant, text ignoring case; default none, the layer's order), "##,
                r##""descending"?: bool (table: the largest value of "sort" first; default false), "##,
                r##""selectedOnly"?: bool (table: only the layer's selected features, none selected leaving it without rows; default false), "##,
                r##""inFrameOnly"?: bool (table: only the features inside its map frame that the frame's filters draw; default false), "##,
                r##""step"?: degrees, or a measured grid's units (metres) (0 picks one), "##,
                r##""stepY"?: degrees or metres (grid: the step between the lines across, latitudes or northings, when not that of "step", which then is the one between the lines up; 0 or more; 0 or null: the same as "step"; an MGRS grid has one), "##,
                r##""type"?: "graticule" (latitudes and longitudes, default) | "measured" (eastings and northings in a projected system; a change of type clears the steps not given with it, with a notice), "##,
                r##""crs"?: a measured grid's coordinate system: EPSG:25832, WKT or a PROJ string ("" or none: the map's when projected, else the UTM zone at the frame's centre), "##,
                r##""short"?: bool (a measured grid's labels as their kilometres' last two digits, 43 for 543000), "##,
                r##""mgrs"?: bool (a measured grid labelled as MGRS: each 100 km square named with its grid zone designation, 32T MT (past 84° N or 80° S by its polar half and letters, Z AH, with no zone), and the lines by their kilometres' last two digits; its crs a WGS 84 UTM zone by EPSG code, EPSG:32601–32660 or 32701–32760, or none: the map's when it is one, else the zone at the frame's centre, past 84° N or 80° S the UPS grid of that pole), "##,
                r##""labels"?: bool (grid) | {"<layer>": "<label>"} (legend: what it shows instead of a layer's name, as in layout.update; a layer the map hasn't is refused), "##,
                r##""style"?: "lines"|"ticks"|"linesAndTicks" (grid) or "classic"|"compass"|"triangle"|"star" (northArrow) or "alternating"|"stepped"|"line" (scaleBar), "##,
                r##""tickLength"?: mm, "##,
                r##""format"?: "decimal"|"dms", "##,
                r##""hemisphere"?: bool (N/S/E/W rather than a sign), "##,
                r##""edges"?: ["top","bottom","left","right"] (labelled edges), "##,
                r##""labelOrientation"?: "horizontal"|"vertical", "##,
                r##""labelSize"?: points, 4 to 100 (its labels, their room from the frame's edge and MGRS squares' names following; default 8; null gives it back; refused outside that range, and for other kinds unless null), "##,
                r##""off"?: bool (grid; options not given keep the grid's), "##,
                r##""index"?: 0 to 3 (grid: which of the frame's grids, drawn in order, default 0 the first; the number of grids it has adds one; "off" removes it and the later ones move up), "##,
                r##""name"?: a section's name, up to 20 characters, its frame's only one of that name (section, default the first free letter; a grid and an extent indicator refuse it, other kinds say they ignore it), "##,
                r##""direction"?: "horizontal" (the default)|"vertical"|"line"|"path" (section: horizontal and vertical run across the whole frame, straight on the page, named at its left and right ends or its top and bottom ones; line runs from "from" to "to" and path along one feature of a line layer, both straight in longitude/latitude between their places, named A and A' at their ends, drawn only when wholly inside the frame, and their profile is placed anywhere on the page; refused for other kinds), "##,
                r##""from"?: [longitude, latitude], "to"?: [longitude, latitude] (section of direction line: its A and A' ends), "##,
                r##""highlight"?: {"from": km, "to": km, "color"?: "#RRGGBB"|"#RRGGBBAA", "label"?: text} or null (profile: the stretch between two ground distances from the section's A end drawn in a colour of its own (default a translucent orange) under and on the curve, with the label over it; on layout.update the keys not given keep theirs, null removes it; default none), "##,
                r##""where"?: expression (matching one feature; section of direction path, with "layer": a line layer of the frame's map; the section keeps a copy of the feature's vertices, up to 10000, which editing the layer doesn't change), "##,
                r##""scale"?: "frame" or null (profile of a line or path section: its width is the section's ground length at its frame's scale, so map and profile share a horizontal scale, and w is not used), "##,
                r##""at"?: [longitude, latitude] (section: the place the line runs through and keeps to when the frame is moved, turned or rescaled, default the frame's centre; a line whose place is outside the frame isn't drawn, which a notice and exports say; refused for other kinds), "##,
                r##""section"?: a section line's name (profile: the line it follows, default the frame's first; refused for other kinds), "##,
                r##""band"?: 1-based (profile: the band read, default 1, its value whatever the raster holds), "##,
                r##""side"?: "bottom"|"top" (profile of a horizontal section line, default bottom)|"left"|"right" (of a vertical one, default right), "##,
                r##""gap"?: mm, 0 to 100 (profile: between the frame and it, default 3), "##,
                r##""thickness"?: mm, 10 to 300 (profile: across it, default 30), "##,
                r##""unit"?: text, one line, up to 100 characters (profile: after its value axis' numbers, such as "m"; default none), "##,
                r##""lineColor"?: "#RRGGBB"|"#RRGGBBAA" (profile: its curve, default #3C3228), "##,
                r##""lineWidth"?: points (1/96 inch), 0.1 to 10 (profile: its curve, default 1), "##,
                r##""min"?: number (chart drawn as a range: the start of its scale, "auto" or null for its smallest value rounded down; given with "max", which must be above it, ranges share a scale, a row past either drawn to that end, which a warning counts; another form keeps it unread, which a notice says; profile: the value at its base; with "max", which must be above it, two profiles share a scale; default the samples' least, rounded down), "##,
                r##""guides"?: bool (profile: lines at its value axis' numbers, default true), "##,
                r##""fills"?: {"layer": a polygon layer of the frame's map, "field"?: field, "labels"?: bool} or null (profile: the area under the curve split where the section line crosses the layer's polygons, each part in the colour the layer draws its polygon, without its patterns, "fill" elsewhere; "labels" writes in each part that holds it the value of "field", by default the polygon's class label in the legend; on layout.update the keys not given keep theirs, a new "layer" dropping "field"; null removes them; default none), "##,
                r##""exaggeration"?: number, 0.01 to 10000, or null (profile: its vertical scale against its horizontal one, the values taken as metres; the axis then runs from "min", or a round number under the samples, as high as the box holds, and "max" is not read; default the values fill the box), "##,
                r##""outline"?: "#RRGGBB" (northArrow, or a rectangle's, ellipse's or circle's outline instead of color; text, dynamicText: {"color"?: "#RRGGBB"|"#RRGGBBAA" (default its color), "width"?: points 0.1-5 (default 0.5)} | null, a line along its letters' edges, round-joined, kept as the text's stroke in PDF and SVG; none by default; refused for other kinds), "##,
                r##""units"?: "auto"|"kilometers"|"meters"|"miles"|"feet" (scaleBar; profile: its distance axis, from the section line's A end along the ground), "##,
                r##""divisions"?: 1..10, at most 10 with divisionsBeforeZero together, more refused (scaleBar, whose "color" is its lines, dark divisions and labels, default #222222), "##,
                r##""subdivisions"?: 0..10 (scaleBar: parts the first division after zero is cut into, not labelled; 0 or 1 leaves it whole), "##,
                r##""divisionsBeforeZero"?: 0..2 (scaleBar: whole divisions left of zero, labelled with negatives, counted toward the ten in all with "divisions", more refused), "##,
                r##""labelPosition"?: "above"|"below" (scaleBar: its division labels, default above) or "inside"|"outside" (grid: its coordinate labels inside the map frame, the default, or on the page around it), "##,
                r##""unitLabel"?: text, one line, up to 100 characters (scaleBar: the unit's name as printed, default its abbreviation; "" prints none), "##,
                r##""unitLabelPosition"?: "afterLabels"|"afterBar"|"above"|"below" (scaleBar: default afterLabels, after the last label), "##,
                r##""divisionValue"?: number|null (scaleBar: each division's length in the bar's units, metres with auto units, from 0.001 to 1e9: the bar has its divisions of exactly that length whatever its box's width, fit not read, and a bar longer than its box is drawn whole past its right edge with a warning giving the width it needs; null, the default, lets fit decide; refused for other kinds), "##,
                r##""fit"?: "adjustDivisionValue"|"adjustDivision"|"adjustWidth" (scaleBar: when round divisions don't fill the box: adjustDivisionValue, the default, divides the roundest length that fits, so a division may not be round; adjustDivision keeps a round division and adds or drops divisions, at most ten in all, the divisions before zero included, to fill the width; adjustWidth keeps the divisions and draws the bar only as wide as they need) or "manual"|"adjustSize"|"adjustColumns"|"adjustColumnsAndSize" (legend: manual, the default, keeps its size and columns and leaves out what its box doesn't hold; adjustSize shrinks its rows' text, down to 4 points, until they fit; adjustColumns adds columns, up to 6, until they fit, never more than fit across; adjustColumnsAndSize adds columns first, then shrinks the text; its title keeps its size; one that can't fit says so) (a value out of range or not one of the names is refused, and these are refused for other kinds, fit for any but a legend or a scale bar), "##,
                r##""x"?, "##,
                r##""y"?, "##,
                r##""w"?, "##,
                r##""h"?: mm, "##,
                r##""background"?: {"fill"?: "#RRGGBB"|"#RRGGBBAA" (default white), "outline"?: colour (default #222222), "width"?: the outline's points of 1/96 inch (default 0, none), "radius"?: mm, its corners (0 to 50), "padding"?: mm it reaches past the box on every side (0 to 50)} | null (a box drawn behind the element, turned with a turned text; none by default; a map frame takes none, so it is refused for grid, extentIndicator and section), "##,
                r##""shadow"?: {"dx"?, "dy"?, "blur"?, "color"?, "opacity"?, as in layout.update} | null (a soft shadow drawn just under the element; rectangle, ellipse, circle, picture, and text or dynamicText given a background in the same call; refused for other kinds; a map frame takes one with layout.update)}"##,
            ),
        ),
        C::new("layout.update", "Element Properties", "Publish › Element", update).inputs(update_inputs).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files)).params(
            concat!(
                r##"{"layout"?, "##,
                r##""element": id|name (a name is matched ignoring ASCII case; one that several elements of an older project share asks for the id), "##,
                r##""x"?, "##,
                r##""y"?, "##,
                r##""w"?, "##,
                r##""h"?: mm, "##,
                r##""name"?, "##,
                r##""visible"?, "##,
                r##""locked"?: bool (a locked element takes no other change until unlocked; "locked": false unlocks it and may come with changes), "##,
                r##""text"? (a text's words; {count:Layer}, {sum:Layer:field}, {mean:Layer:field}, {min:Layer:field} and {max:Layer:field} show the layer's figure, as {scale} shows the scale: of the first map frame's map, over the features the layer's definition query keeps, with the layout's decimal mark; one with no figure shows as written and says why), "##,
                r##""size"?, "##,
                r##""color"? (text, line, rectangle, ellipse: its outline; scaleBar: its lines, dark divisions and labels; legend, colorbar, bivariate, table, chart, profile: its ink, as in layout.addElement, null giving it the default again; refused for other elements), "##,
                r##""bold"?, "##,
                r##""italic"?, "##,
                r##""align"?: as in layout.addElement ("justify" too), "##,
                r##""letterSpacing"?, "##,
                r##""rotation"?: degrees clockwise, as in layout.addElement (refused for map frames, lines and arrows), "##,
                r##""anchor"?: {"frame"?, "lon"?, "lat"?}|null (as in layout.addElement: the keys given over those it has, null for none; refused for map frames, lines, arrows and profiles), "##,
                r##""wrap"?: bool (text, as in layout.addElement; refused for other elements), "##,
                r##""markup"?: bool (text, as in layout.addElement; refused for other elements), "##,
                r##""flowPolygon"?: [[u,v], …]|null (text or dynamicText, 3 to 128 corners of a simple polygon in 0..1 from the top left of the box; wraps automatically from the top, null restores rectangular text), "##,
                r##""literal"?: bool (text, as in layout.addElement; refused for other elements), "##,
                r##""halo"?: bool, "haloColor"?, "haloWidth"? (text, dynamicText, scaleBar, northArrow, legend, as in layout.addElement; turned off, its colour and width are kept; refused for other elements), "##,
                r##""valign"?, "##,
                r##""lineSpacing"?, "##,
                r##""case"? (text, as in layout.addElement; null leaves each as it is; refused for other elements), "##,
                r##""font"?: "sans"|"serif"|an installed font family's name (text, dynamicText, a northArrow's N, a scaleBar's labels, a legend's texts), "##,
                r##""fallback"?: "sans"|"serif" (text, dynamicText, a northArrow's N, a scaleBar's labels, a legend's texts, as in layout.addElement; refused for other elements), "##,
                r##""title"? (legend, colorbar; chart: its own title ("" for none; null giving it the title it is given again)), "##,
                r##""subtitle"?: text (legend, as in layout.addElement; "" takes it away, null leaves it as it is), "##,
                r##""allClasses"?: bool (legend), "##,
                r##""hideOther"?: bool (legend), "##,
                r##""showNoData"?: bool (legend; default false), "##,
                r##""exclude"?: [layer names] (legend; [] lists every layer again), "##,
                r##""layerOrder"?: [layer names] (legend, as in layout.addElement; [] returns to the map's order), "##,
                r##""columnBreaks"?: [layer names] (legend, as in layout.addElement; [] takes them off), "##,
                r##""labels"?: {"<layer>": "<label>"|null} (legend: what it shows instead of a layer's name, up to 200 characters, a longer one is refused; each entry replaces that layer's label, null or "" shows its name again, {} every layer's; a layer the map hasn't is refused), "##,
                r##""classLabels"?: {"<layer>": {"<class label>": "<text>"|null}|null} (legend, as in layout.addElement; each entry replaces that class's text, null or "" shows the layer's label again, a layer's null or {} all of its classes', {} every layer's), "##,
                r##""hiddenClasses"?: {"<layer>": ["<class label>"]|null} (legend, as in layout.addElement; each layer's list replaces the one it had, a layer's null or [] lists all of its classes again, {} every layer's), "##,
                r##""classDetails"?: {"<layer>": {"<class label>": {"code"?, "title"?, "text"?}|null}|null} | {"<layer>": {"code"?: "<field>", "title"?: "<field>", "text"?: "<field>"}} (legend, as in layout.addElement; a part not given stays, and null takes it off; null or {} takes off all a class has, a layer's null or {} all of its classes', {} every layer's), "##,
                r##""headings"?: [{"text", "layers"?, "classes"?}] (legend, as in layout.addElement; the list replaces the one it had, [] takes them off), "##,
                r##""patches"?: {"<layer>": {…}|{"<class label>": {…}|null}|null} (legend, as in layout.addElement; a layer's patch replaces what it had, a class's patch that class's; a layer's or class's null or {} gives back its symbol, {} every layer's; a layer drawn as a heat map or bins takes none, only null and {}, which take kept ones away), "##,
                r##""oneRow"?: bool (legend, as in layout.addElement), "##,
                r##""columns"?: 1..6 (legend), "##,
                r##""textSize"?: points, 4 to 100 (legend, scaleBar, table, colorbar, bivariate, as in layout.addElement, null giving each its default again; refused outside that range, and for other elements unless null), "##,
                r##""showLayerNames"?: bool (legend, as in layout.addElement; null leaves it as it is), "##,
                r##""patchWidth"?: 4..100 points (1/96 inch), "patchHeight"?: 3..100 (legend, as in layout.addElement; null leaves each as it is), "##,
                r##""patchShape"?: "rectangle"|"rounded"|"circle" (legend, as in layout.addElement; null leaves it as it is), "##,
                r##""linePatch"?: "zigzag"|"straight" (legend, as in layout.addElement; null gives the zigzag back), "##,
                r##""pointSymbols"?: "map"|"text", "pointScale"?: 0.5..4, "rowGap"?: 0.5..3 (legend, as in layout.addElement; null gives each its default back, one not given stays), "##,
                r##""wrapWidth"?: mm, 5..2000, or 0 for none (legend, as in layout.addElement; null leaves it as it is), "##,
                r##""titleBold"?, "titleColor"?, "layerNameBold"?, "layerNameColor"?, "labelBold"?, "labelColor"? (legend, as in layout.addElement; null gives a level its own again, one not given stays), "##,
                r##""titleSizeFactor"?, "layerNameSizeFactor"?, "labelSizeFactor"? (legend, as in layout.addElement; null gives a level its usual size, one not given stays), "##,
                r##""sizes"?: "rows"|"nested" (legend, as in layout.addElement; null leaves it as it is), "##,
                r##""showCounts"?: bool (legend, as in layout.addElement; null leaves it as it is), "##,
                r##""orientation"? (colorbar, chart), "##,
                r##""ticks"?, "##,
                r##""tickSide"?, "##,
                r##""reverse"?: (colorbar), "##,
                r##""xTitle"?, "yTitle"?, "xClasses"?, "yClasses"?, "shares"? (bivariate, as in layout.addElement, null giving the classes their usual order again; another "layer" drops an order that doesn't name its classes, which a notice says), "##,
                r##""style"?: (northArrow, scaleBar), "##,
                r##""fill"?, "##,
                r##""outline"? (northArrow, rectangle, ellipse, and a scaleBar's fill; a text's as in layout.addElement, an outline's keys not given keeping theirs and null taking it away, "fill": null making it solid, a hatch's keys not given keeping a hatched text's own; refused for other elements; for a rectangle or ellipse, color sets it when outline is not given; a scaleBar's fill is the alternating bar's light divisions), "##,
                r##""radius"?: mm (rectangle: rounded corners; picture: its rounded clip's corners, refused with another clip), "##,
                r##""clip"?: "rectangle"|"circle"|"ellipse"|"rounded" (picture: as in layout.addElement; its radius is kept when the clip changes, and rounded starts at 3 mm without one: a picture whose radius is 0 starts again at 3 mm when it is cut to rounded after another shape, so give "radius": 0 with it to keep square corners; null leaves it as it is; refused for other elements), "##,
                r##""width"?: points (1/96 inch; rectangle, ellipse, line), "##,
                r##""dash"?: [points (1/96 inch), …]|[]|null (line, rectangle, ellipse, as in layout.addElement; [] or null makes it solid; refused, null too, for other elements), "##,
                r##""dir"?, "##,
                r##""head"?, "##,
                r##""angle"?, "##,
                r##""length"? (line: turned or sized about its centre, then moved by any x or y; dir does not come with angle or length), "##,
                r##""units"?, "##,
                r##""divisions"? (scaleBar; at most 10 with divisionsBeforeZero together, more refused), "##,
                r##""subdivisions"?, "##,
                r##""divisionsBeforeZero"?, "##,
                r##""labelPosition"?, "##,
                r##""unitLabel"? (null: the unit's abbreviation again), "##,
                r##""unitLabelPosition"?, "divisionValue"?, "##,
                r##""fit"? (scaleBar or legend, as in layout.addElement, each by its own names; refused for other elements, a null unitLabel too), "##,
                r##""map"?, "##,
                r##""theme"?: the name of one of the frame's map's themes | null (map frame: shows the layers the theme records as shown, whatever the map view shows; null: those the map shows; refused for other elements), "##,
                r##""scale"? (map frame: its N of 1:N; profile: "frame" or null, as in layout.addElement), "##,
                r##""center"?: [lon, lat], "##,
                r##""bearing"?: degrees clockwise from north, "##,
                r##""pitch"?: degrees of tilt (0 to 85), "##,
                r##""grid"?: {grid options as in layout.addElement, "index" among them} | false (every grid) (map frame; a grid's "labelSize" and "halo" keys go in it, and is refused outside it unless null), "##,
                r##""extentIndicator"?: {"of"?: frame id, "color"?, "width"?: points (1/96 inch), "fill"?: "#RRGGBB"|"#RRGGBBAA"|null, "remove"?: bool} | false (map frame: restyles one of its extent indicators, or removes it with "remove": true; "of" is the id of the frame that indicator outlines and may be omitted when there is only one; false removes them all), "##,
                r##""extentNumbers"?: bool (map frame: numbers its extent indicators 1, 2, 3… in their order, each in its outline's colour at the outline's centre; none where that centre is off the frame or behind a globe's horizon, for an outline in a clear colour, or for a frame with no outline, one showing the whole globe; refused for other elements), "##,
                r##""mapGraticule"?: bool (map frame: false leaves its map's own graticule out, the map view keeping it; true draws it where the map has it on; refused for other elements), "##,
                r##""shape"?: "rectangle"|"circle"|"ellipse"|"polygon"|"lasso"|{"layer", "where"?, "selectedOnly"?, "buffer"?} (map frame: as layout.addFrame takes it), "points"?: [[x, y], …]|null (line, arrow: the curve's points, as in layout.addElement; null makes it straight again, from its first point to its last, unless a dir is given, and only then with w or h; a curved line takes no dir, angle or length; map frame: a polygon or lasso shape's corners, 0..1 across the frame, at most 10000 points, given with its "shape"), "border"?: {"color"?: "#RRGGBB"|"#RRGGBBAA", "width"?: points (1/96 inch), 0 to 20, 0 for none} | null (map frame: the outline along its shape, default #303030 and 0.8, the keys not given keeping theirs; null gives the default back; refused for other elements), "##,
                r##""section"?: {"name": the section line it changes, "newName"?, "direction"?, "at"?, "from"?, "to"?, "layer"?, "where"?, "points"?, "color"?, "width"?, "dash"? ([] or null for solid), "ticks"? (km or null), as in layout.addElement, the keys not given keeping theirs, "remove"?: true to remove it} (map frame; refused for other elements), "##,
                r##""layer"?: name|id (colorbar: a raster layer or a vector layer drawn by Graduated Colors; "" for the top visible raster with a colour scale, not drawn by classes; bivariate: a layer drawn by Unique Values as in layout.addElement), "##,
                r##""field"?, "##,
                r##""label"?, "##,
                r##""group"?, "##,
                r##""statistic"?, "##,
                r##""order"?, "##,
                r##""bars"?, "##,
                r##""other"?, "##,
                r##""stack"? (chart, as in layout.addElement: "" for a label, group or stack takes it away; on a new layer a label, group or stack field it hasn't is let go, a stack the chart can no longer draw (ungrouped, grouped by the stack field, or not summing or counting) too, and a field not named that it no longer measures gives way to the first numeric field, which warnings say; refused for other elements), "##,
                r##""values"?: bool, "##,
                r##""decimals"?: 0..6|"auto" (a scaleBar's 0..3|"auto" and a colorbar's, as in layout.addElement), "##,
                r##""barColor"? (null giving the default again), "##,
                r##""classes"?: bool, "##,
                r##""labelAlign"?: "left"|"right", "##,
                r##""mirror"?: bool, "##,
                r##""max"?: a number above 0|"auto"|null (null or "auto" giving it its bars' own again; profile: a number, or null for its samples' own), "##,
                r##""band"?, "##,
                r##""side"?, "##,
                r##""gap"?, "##,
                r##""thickness"?, "##,
                r##""unit"?, "##,
                r##""lineColor"?, "##,
                r##""lineWidth"?, "##,
                r##""min"?, "##,
                r##""guides"?, "exaggeration"?, "fills"?, "highlight"? (profile, as in layout.addElement: "section" its line's name, "layer" its raster, "fill", "min" and "max" null for none or its samples' own, "color" its ink; its x, y, w and h set its gap and thickness, along its frame it keeping the frame's; a profile of a line or path section keeps its own x, y, w and h), "##,
                r##""barOutline"?: {"color"?, "width"?: points (1/96 inch), 0 to 5, a wider one held to 5, the keys not given keeping the outline's}|null (null or a width of 0 for none), "##,
                r##""hideLabels"?: bool (chart, as in layout.addElement: null leaves each other one as it is; refused for other elements unless null), "##,
                r##""form"?: "bars"|"treemap"|"range" (chart, as in layout.addElement; a treemap whose statistic becomes a mean, min or max, or a range whose field2 is taken away or whose statistic becomes a count, is drawn as bars again, which a warning says; null leaves it as it is), "##,
                r##""percent"?: bool (chart, as in layout.addElement; null leaves it as it is), "##,
                r##""field2"?: a numeric field|"" (chart, as in layout.addElement; on another layer without it, or where it isn't a number, let go, which a warning says; null leaves it as it is), "##,
                r##""endColors"?: [color, color]|null (chart, as in layout.addElement; null gives a range its own), "##,
                r##""endNames"?: [first, second]|null (chart, as in layout.addElement; null gives a range its fields' names), "##,
                r##""rows"?, "##,
                r##""fields"?: [field names] (table, as in layout.addElement, of the layer it will show, plus any the table already shows of that layer and it has lost, spelled the same; [] returns to every field, null leaves them; another "layer" without them drops them), "##,
                r##""header"?: bool (table, as in layout.addElement; null leaves it as it is), "##,
                r##""sort"?: field|null (table, as in layout.addElement, of the layer it will show; null returns to the layer's order; another "layer" without it drops it), "##,
                r##""descending"?: bool, "selectedOnly"?: bool, "inFrameOnly"?: bool (table, as in layout.addElement; null leaves each as it is), "##,
                r##""image"?: base64 (picture: its new image, its file no longer remembered, which is said when it had one), "##,
                r##""svg"?: SVG text (northArrow: as in layout.addElement; null or blank removes it and brings the arrow back; refused for other elements), "##,
                r##""path"?: a PNG or JPEG file (picture: read again, its image replacing the one it has, and remembered as its file; a file missing, over 16 MB, not a PNG or JPEG, or one that can't be drawn is refused and the picture left as it was; image and path together are refused; refused in the browser, which has no file paths: give its image; northArrow: an SVG file read as svg is, svg and path together refused; null leaves each as it is; refused for other elements), "##,
                r##""background"?: {"fill"?, "outline"?, "width"?, "radius"?, "padding"?, as in layout.addElement, the keys not given keeping theirs} | null (removes it); a map frame takes none, "##,
                r##""shadow"?: {"dx"?: mm right, "dy"?: mm down (each -25 to 25; default 1.5 and 2), "blur"?: mm the edge spreads (0 to 12, default 3), "color"?: "#RRGGBB"|"#RRGGBBAA" (default black), "opacity"?: 0 to 1 (default 0.35)}, the keys not given keeping theirs | null (removes it) (a soft shadow drawn just under the element and turned with it, cast by a rectangle's or an ellipse's fill and outline, a map frame's shape and border (a circle, ellipse, polygon or a layer's polygons; its rectangle when they can't shape it), a picture's opaque pixels, and a text's background: a text without one is refused, and taking its background away with null takes its shadow too, and says so; in PNG at the export's resolution, in PDF and SVG as a picture of up to 300 dpi under its vectors; refused for other kinds)}"##,
            ),

        ),
        C::new("layout.guides", "Guides", "Publish › Page Setup", guides).inputs(object_inputs).roles(&[]).effects(crate::policy::Effects::NONE).params(
            r#"{"layout"?, "x"?: [mm] (vertical guides, from the page's left edge), "y"?: [mm] (horizontal guides, from its top edge), "clear"?: bool (remove every guide first)}"#,
        ),
        C::new("layout.duplicateElement", "Duplicate Element", "Publish › Element", duplicate_element).inputs(object_inputs).roles(&[]).effects(crate::policy::Effects::NONE).params(
            r#"{"layout"?, "element": id|name, "dx"?, "dy"?: mm (offset of the copy, default 5)}"#,
        ),
        C::new("layout.align", "Align Elements", "Publish › Element", align).inputs(elements_inputs).roles(&[]).effects(crate::policy::Effects::NONE).params(
            r#"{"layout"?, "elements": [id|name, …] (each counted once), "to": "left"|"centerH"|"right"|"top"|"middle"|"bottom", "relativeTo"?: "selection" (the default: the box all of them take up, which needs two or more) | "page"} → the elements, each by its turned box, lined up; hidden ones count too; one that is locked, follows a place on its frame's map or is a profile beside its frame is left out, only a locked one still marking the edge, and a notice says which (a profile still goes with its frame); a notice also says what the move takes past the page's edge"#,
        ),
        C::new("layout.distribute", "Distribute Elements", "Publish › Element", distribute).inputs(elements_inputs).roles(&[]).effects(crate::policy::Effects::NONE).params(
            r#"{"layout"?, "elements": [id|name, …] (three or more that can move), "axis": "horizontal"|"vertical", "by"?: "gaps" (the default: equal space between them) | "centers" (equal space between their centres)} → the first along the axis stays and the others are spaced after it up to the furthest edge of the row, by their turned boxes (equal centre spacing keeps the first and last); by gaps, boxes wider together than the row they span are refused (by centres they may overlap); hidden ones count too; elements that are locked, follow a place on their frame's map or are a profile beside its frame stay out of the row, and a notice says which, and what the move takes past the page's edge"#,
        ),
        C::new("layout.arrange", "Arrange Element", "Publish › Element", arrange).inputs(object_inputs).roles(&[]).effects(crate::policy::Effects::NONE).params(
            r#"{"layout"?, "element": id|name, "to": "front"|"forward"|"backward"|"back" (later elements are drawn over earlier ones: front puts it over every other, forward over the one above it, backward under the one below, back under every other)}"#,
        ),
        C::new("layout.removeElement", "Delete Element", "Publish › Element", |s, p| {
            let id = element_id(s, p)?;
            let named = maps_layouts_name(&s.project);
            let l = active(s, p)?;
            // A frame's surrounds go with it: a locked one keeps the frame too.
            if let Some(locked) = l.locked_in_removal(id).map(|e| e.id) {
                unlocked(l, locked)?;
            }
            // The elements that follow this frame keep the box they were set at, unanchored (#3925).
            let unanchored: Vec<String> = l
                .elements
                .iter()
                .filter(|e| e.id != id && e.kind.frame() != Some(id) && e.anchor.is_some_and(|a| a.frame == id))
                .map(|e| format!("\"{}\" ({})", e.name, e.id))
                .collect();
            if !l.remove(id) {
                return Err(format!("no element {id}"));
            }
            if !unanchored.is_empty() {
                let shown = unanchored.iter().take(10).cloned().collect::<Vec<_>>().join(", ");
                let more = unanchored.len().saturating_sub(10);
                let rest = if more > 0 { format!(" and {more} more") } else { String::new() };
                let note = format!("Delete Element: {shown}{rest} followed the frame, and now keep the place they were set at, no longer anchored");
                s.notify_loss(rustgis_data::loss::LossCode::DroppedAnchorUnlinked, note.into());
            }
            say_map_texts(s, &named);
            Ok(Value::Null)
        }).inputs(object_inputs).roles(&[]).effects(crate::policy::Effects::NONE)
        .params(r#"{"layout"?, "element": id|name}"#),
        C::new("layout.frameZoom", "Zoom Frame", "Publish › Map Frame", frame_zoom).inputs(frame_zoom_inputs).roles(&[]).effects(crate::policy::Effects::NONE).params(
            r#"{"layout"?, "element"?: frame id|name, "frame"?: (as element), "to"?: "view" (the map view's extent, bearing and pitch; the default)|"full"|"selection"|"layer", "layer"?: name|id}"#,
        )
        // A layer read in place measures the features its definition query shows.
        .read_ahead("Zoom Frame", true, |s, p, _| {
            Ok(crate::cmd::shown::ahead(s, "layout.frameZoom", p).into())
        }),
        C::new("layout.series", "Map Series", "Publish › Map Frames", series).inputs(series_inputs).roles(&[]).effects(crate::policy::Effects::NONE).params(
            r#"{"layout"?, "layer": index layer name|id, "nameField"?: string, "frame"?: a map frame's id or name, "margin"?: 0..5 (the fraction of the feature's extent on the map added on each side; 0 fits it to the frame edge to edge; 0.1 by default), "off"?: bool}"#,
        ),
        C::new("layout.seriesPage", "Map Series Page", "Publish › Map Frames", series_page).inputs(series_page_inputs).roles(&[]).effects(crate::policy::Effects::NONE).params(r#"{"layout"?, "page": number|"next"|"previous"}"#),
        C::new("layout.seriesRefresh", "Refresh Map Series", "Publish › Map Frames", |s, p| series_page(s, &json!({"layout": p.get("layout"), "page": "current"}))).inputs(series_page_inputs).roles(&[]).effects(crate::policy::Effects::NONE)
            .params(r#"{"layout"?}"#),
        C::new("layout.export", "Export Layout", "Publish › Output", |s, p| super::exports::write_here(s, p, "layout.export")).inputs(export_inputs).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
            .export("Export Layout", export::export_work)
            .view()
            .params(r#"{"layout"?, "path": "*.png|*.pdf|*.svg" (PNG/SVG: current page; SVG: each element a group of its own; text and shapes as SVG, map frames and surrounds as vectors, rasters and tiles in them as pictures at dpi), "dpi"?: 72..600, "allPages"?: bool (PDF only; default true: every map series page, up to 500; false: the current page), "georeference"?: bool (PDF only; default true: map frames carry their coordinates, a GeoPDF; false: none), "pdf"?: {"layers"?: bool (default true: each element, and in a map frame each layer and its labels, a PDF layer that vector editors open as a layer; false: none), "text"?: "fonts" (default: text in its faces, embedded as subsets, editable in a vector editor; a face that can't be is set in outlines, and said)|"outlines" (glyphs as outlines, as print shops ask)}}"#),
        C::new("layout.save", "Save Layout File", "Publish › Save As", |s, p| {
            super::exports::file_command(s, "layout.save", p, |s, out| {
                let l = active(s, p)?.clone();
                Ok(super::exports::Made::new(crate::project::layout_file_within(&l, &s.project.maps, out)?, json!({"path": out.path})))
            })
        }).inputs(object_inputs).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
        .view()
        .params(r#"{"layout"?, "path": "*.rgislayout"}"#),
        C::new("layout.import", "Import Layout", "Home › Project", |s, p| {
            let text = match (ps(p, "text"), ps(p, "path")) {
                (Some(t), _) => t.to_string(),
                (None, Some(path)) => {
                    let bytes = crate::project::read_file(std::path::Path::new(path), MAX_LAYOUT)?;
                    String::from_utf8(bytes).map_err(|_| format!("{path} isn't a RustGIS layout"))?
                }
                (None, None) => return Err("path or text is required".into()),
            };
            import(s, &text)
        }).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
        .params(r#"{"path"?: "*.rgislayout", "text"?: layout JSON}"#),
    ]
}

/// The layout named or numbered by `layout`, else the active one, else the only one.
fn index(input: &impl super::InputSource, p: &Value) -> Result<usize, String> {
    let context = input.input_context();
    let s = &context;
    let ls = &s.project.layouts;
    // A `layout` that is neither a name nor an index is an error, never the open layout.
    match p.get("layout") {
        None | Some(Value::Null) => {}
        Some(Value::String(n)) => {
            return ls
                .iter()
                .position(|l| l.name.eq_ignore_ascii_case(n))
                .ok_or_else(|| ErrorCode::LayoutNotFound.message(format!("no layout '{n}'")));
        }
        Some(_) => {
            let i =
                super::uint(p, "layout").ok_or_else(|| ErrorCode::InvalidParameter.message("layout must be a layout's name or index"))?;
            return usize::try_from(i)
                .ok()
                .filter(|i| *i < ls.len())
                .ok_or_else(|| ErrorCode::LayoutNotFound.message(format!("no layout {i}")));
        }
    }
    s.active_layout
        .filter(|i| *i < ls.len())
        .or(if ls.len() == 1 { Some(0) } else { None })
        .ok_or_else(|| ErrorCode::NoActiveLayout.message("open a layout first"))
}

/// Parameters where `name` names the layout (Open, Delete and Rename Layout) as `layout`.
fn by_name(p: &Value) -> Value {
    match (ps(p, "name"), p.get("layout")) {
        (Some(n), None) => json!({"layout": n}),
        _ => p.clone(),
    }
}

fn active<'a>(s: &'a mut Session, p: &Value) -> Result<&'a mut Layout, String> {
    let i = index(s, p)?;
    s.project.layouts.get_mut(i).ok_or_else(|| "open a layout first".to_string())
}

/// The command's `element`: its id, or its name in the command's layout.
fn element_id(input: &impl super::InputSource, p: &Value) -> Result<u32, String> {
    if let Some(Value::String(name)) = p.get("element") {
        let i = index(input, p)?;
        let l = input.input_context().project.layouts.get(i).ok_or("open a layout first")?;
        return element_named(l, name);
    }
    p.get("element").and_then(Value::as_u64).and_then(|v| u32::try_from(v).ok()).ok_or_else(|| "element is required".to_string())
}

/// The id of the element `name` in `l`, or why there is none (also for `ui.layoutSelect`).
pub fn element_named(l: &Layout, name: &str) -> Result<u32, String> {
    // As given: a loaded file's name keeps the spaces at its ends.
    let ids: Vec<u32> = l.named(name).collect();
    let shown = crate::project::short_name(name);
    match ids.as_slice() {
        [id] => Ok(*id),
        [] => Err(format!("no element '{shown}'")),
        _ => {
            let list = ids.iter().take(10).map(u32::to_string).collect::<Vec<_>>().join(", ");
            let more = if ids.len() > 10 { ", …" } else { "" };
            Err(format!("{} elements are named '{shown}': give the id ({list}{more})", ids.len()))
        }
    }
}

/// Refuses to rename element `id` to a name another element of its layout has. Its own name, ignoring
/// ASCII case, is its own, also where a saved project repeats it.
fn name_free(l: &Layout, id: u32, name: &str) -> Result<(), String> {
    let own = l.element(id).is_some_and(|e| e.name.eq_ignore_ascii_case(name));
    if !own && l.named(name).next().is_some() {
        return Err(format!("another element is named '{}'", crate::project::short_name(name)));
    }
    Ok(())
}

/// Moves an element in the layout's drawing order: a legend brought to the front is drawn over
/// the map frame under it, and is the one a click there picks.
fn arrange(s: &mut Session, p: &Value) -> CmdResult {
    let id = element_id(s, p)?;
    let to = ps(p, "to").and_then(Arrange::from_name).ok_or("to is front, forward, backward or back")?;
    let named = maps_layouts_name(&s.project);
    let l = active(s, p)?;
    if l.element(id).is_none() {
        return Err(format!("no element {id}"));
    }
    unlocked(l, id)?;
    let before = l.draw_order(id).map(|(i, _)| i);
    let index = l.arrange(id, to).ok_or_else(|| format!("no element {id}"))?;
    let of = l.elements.len();
    // A move that changes nothing (front for the element already on top) is no step to undo.
    if before == Some(index) {
        s.request_only = true;
    }
    // The first map frame is the lowest: sending a frame back, or another forward, can change it.
    say_map_texts(s, &named);
    Ok(json!({"element": id, "index": index, "of": of}))
}

/// Refuses to change a locked element (#536).
fn unlocked(l: &Layout, id: u32) -> Result<(), String> {
    match l.element(id) {
        Some(e) if e.locked => Err(format!("'{}' is locked: unlock it first", e.name)),
        _ => Ok(()),
    }
}

/// `base` (trimmed; "Layout" when blank), numbered when another layout has it, with the notice to
/// give when that cuts it ([`super::name_cut`]): `command` is the command's title and `whose` says
/// where the name came from.
fn unique_name(s: &Session, command: &str, whose: &str, base: &str) -> (String, Option<String>) {
    let base = base.trim();
    let base = if base.is_empty() { "Layout" } else { base };
    let name = numbered(base, |n| s.project.layouts.iter().any(|l| l.name.eq_ignore_ascii_case(n)));
    let cut = super::name_cut(command, whose, base, &name);
    (name, cut)
}

/// (width, height) in mm from page/orientation/width/height parameters.
pub(crate) fn page_size(p: &Value, current: Option<(f64, f64)>) -> Result<(f64, f64), String> {
    let preset = match ps(p, "page") {
        Some(id) => Some(
            PAGES
                .iter()
                .find(|(pid, label, ..)| pid.eq_ignore_ascii_case(id) || label.eq_ignore_ascii_case(id))
                .ok_or_else(|| format!("unknown page size '{id}'"))?,
        ),
        None => None,
    };
    if preset.is_some_and(|(id, ..)| rustgis_map::layout::is_slide_page(id)) && ps(p, "orientation") == Some("portrait") {
        return Err("slide presets are landscape only; use custom dimensions for a portrait page".into());
    }
    let (mut w, mut h) = preset.map(|(_, _, w, h)| (*w, *h)).unwrap_or_else(|| current.unwrap_or((215.9, 279.4)));
    if let Some(v) = f(p, "width") {
        w = v;
    }
    if let Some(v) = f(p, "height") {
        h = v;
    }
    match ps(p, "orientation") {
        Some("landscape") if h > w => std::mem::swap(&mut w, &mut h),
        Some("portrait") if w > h => std::mem::swap(&mut w, &mut h),
        Some("landscape" | "portrait") | None => {}
        Some(o) => return Err(format!("unknown orientation '{o}'")),
    }
    if !(20.0..=5000.0).contains(&w) || !(20.0..=5000.0).contains(&h) {
        return Err("pages are 20 to 5000 mm on a side".into());
    }
    Ok((w, h))
}

/// The active map's view as a frame centre and scale for a frame `w_mm` wide.
fn view_frame(s: &Session, w_mm: f64) -> (Coord, f64) {
    let m = s.map();
    let ground_w = s.view_size.0 * m.ground_res();
    (m.center_lonlat(), (ground_w / (w_mm / 1000.0)).clamp(rustgis_map::layout::MIN_FRAME_SCALE, rustgis_map::layout::MAX_FRAME_SCALE))
}

/// The active map's bearing and pitch, for a frame showing its view.
fn view_turn(s: &Session) -> (f64, f64) {
    let m = s.map();
    (m.camera.bearing, m.camera.pitch)
}

fn frame_kind(s: &Session, map: &str, w: f64, shape: FrameShape) -> ElementKind {
    let (center, scale) = view_frame(s, w);
    let (bearing, pitch) = view_turn(s);
    ElementKind::MapFrame {
        map: map.to_string(),
        center,
        scale,
        shape,
        grid: None,
        grids: Vec::new(),
        sections: Vec::new(),
        extent_of: None,
        extent_color: rustgis_map::layout::INDICATOR_COLOR,
        extent_width: rustgis_map::layout::INDICATOR_WIDTH,
        extent_fill: None,
        more_extents: Vec::new(),
        extent_numbers: false,
        hide_graticule: false,
        theme: None,
        border_color: rustgis_map::layout::FRAME_BORDER_COLOR,
        border_width: rustgis_map::layout::FRAME_BORDER_WIDTH,
        bearing,
        pitch,
    }
}

/// Creates a template and returns its addressable elements without changing the existing layout keys.
pub(crate) fn new_layout(s: &mut Session, p: &Value) -> CmdResult {
    let (w, h) = page_size(
        &json!({"page": ps(p, "page").unwrap_or("letter"), "orientation": ps(p, "orientation").unwrap_or("landscape"), "width": p.get("width"), "height": p.get("height")}),
        None,
    )?;
    let given = super::within("name", "a layout's name", ps(p, "name").unwrap_or("Layout").trim(), super::MAX_NAME)?;
    let (name, cut) = unique_name(s, "New Layout", "the name given", &given);
    let mut l = Layout::new(name.clone(), w, h);
    match ps(p, "template").unwrap_or("map") {
        "blank" => {}
        "map" => {
            let map = s.map().name.clone();
            let m = 10.0;
            let fw = (w - 2.0 * m) * 0.72;
            let fh = h - 2.0 * m - 18.0;
            let frame = l.add("Map Frame", (m, m + 16.0, fw, fh), frame_kind(s, &map, fw, FrameShape::Rectangle));
            let side = m + fw + 6.0;
            let sw = w - side - m;
            // The token, not the map's name as typed text: the title follows a rename of the map in
            // the first map frame, as the layout draws it.
            l.add("Title", (m, m, w - 2.0 * m, 14.0), ElementKind::text("{map}", 22.0, Rgba::rgb(0x1F, 0x29, 0x37), true));
            l.add(
                "Legend",
                (side, m + 16.0, sw, fh * 0.6),
                ElementKind::Legend {
                    frame,
                    title: "Legend".into(),
                    all_classes: false,
                    hide_other: false,
                    show_no_data: false,
                    exclude: Vec::new(),
                    layer_order: Vec::new(),
                    column_breaks: Vec::new(),
                    one_row: false,
                    columns: 1,
                    labels: Default::default(),
                    color: None,
                    text_size: rustgis_map::layout::LEGEND_TEXT_PT,
                    fit: rustgis_map::layout::LegendFit::Manual,
                    show_layer_names: rustgis_map::layout::LayerNames::Shown,
                    class_labels: Default::default(),
                    hidden_classes: Default::default(),
                    headings: Default::default(),
                    class_details: Default::default(),
                    patches: Default::default(),
                    show_counts: Default::default(),
                    subtitle: Default::default(),
                    sizes: Default::default(),
                    patch_width: rustgis_map::layout::LEGEND_PATCH_WIDTH_PT,
                    patch_height: rustgis_map::layout::LEGEND_PATCH_HEIGHT_PT,
                    patch_shape: Default::default(),
                    line_patch: Default::default(),
                    scaling: Default::default(),
                    wrap_width: None,
                    font: Default::default(),
                    font_name: None,
                    styles: Default::default(),
                    halo: Default::default(),
                },
            );
            l.add("North Arrow", (side + sw / 2.0 - 8.0, m + 16.0 + fh * 0.62, 16.0, 24.0), ElementKind::north_arrow(frame));
            l.add("Scale Bar", (side, m + 16.0 + fh * 0.62 + 28.0, sw, 12.0), ElementKind::scale_bar(frame));
            l.add(
                "Credits",
                (side, h - m - 10.0, sw, 10.0),
                ElementKind::text("{scale} · {date}", 8.0, Rgba::rgb(0x55, 0x5B, 0x66), false),
            );
        }
        t => return Err(format!("unknown template '{t}'")),
    }
    if s.project.layouts.len() >= crate::project::MAX_LAYOUTS {
        return Err(format!("a project holds at most {} layouts; remove one first", crate::project::MAX_LAYOUTS));
    }
    let elements = element_list(&l);
    s.project.layouts.push(l);
    let i = s.project.layouts.len() - 1;
    s.active_layout = Some(i);
    if let Some(cut) = cut {
        s.notify(cut, false);
    }
    Ok(json!({"layout": i, "name": name, "elements": elements}))
}

/// Stable element addresses shared by layout creation and project info, as publication uses.
pub(crate) fn element_list(l: &Layout) -> Vec<Value> {
    l.elements.iter().map(|e| json!({"element": e.id, "name": e.name, "kind": e.kind.code()})).collect()
}
