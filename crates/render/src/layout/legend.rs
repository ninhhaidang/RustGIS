//! The legend: its rows, columns, sizes and the wait for service legend pictures.

use super::*;
use rustgis_map::effects::{HeatMap, bin_colour, heat_colour};
use rustgis_map::ground::Ground;
use rustgis_map::layout::{
    ClassDetails, ClassLabels, HiddenClasses, LayerPatches, LegendHeading, LegendLevel, LegendPatch, LegendPatches, LegendScaling,
    LegendSizes, LegendStyles,
};

/// Each visible layer's legend for what it draws at a scale denominator (#207), by layer id; a
/// layer that draws nothing there isn't listed. The scale is the one the renderer draws the frame
/// at (the one its layers' scale ranges and display filters see), not the paper scale `{scale}`
/// prints, so the legend follows what the frame actually shows. With `ground`, the ground the
/// frame shows (#4495), only the features on it count.
pub(super) fn shown_legends(map: &Map, scale: f64, show_no_data: bool, env: &Env, ground: Option<&Ground>) -> Vec<(u32, Vec<LegendEntry>)> {
    map.layers
        .iter()
        .filter(|l| map.draws_at(l, scale) && legend_lists(l))
        .filter_map(|l| layer_shown(l, scale, show_no_data, env, ground).map(|entries| (l.id, entries)))
        .collect()
}

/// Whether a legend can list a layer: a vector layer, by its symbols, or a raster drawn by classes
/// (a colour table, unique values, class breaks), by its classes (#1679). Not a graphics layer,
/// nor a raster on a ramp or in RGB bands, which a colorbar keys or nothing does.
pub fn legend_lists(l: &rustgis_map::Layer) -> bool {
    !l.graphics && l.raster.as_ref().is_none_or(|r| r.style.renderer.draws_classes())
}

/// Where a legend ordering its layers `layer_order` (#3279) lists the layer `name`: its place in
/// the order, or after every layer the order names. A stable sort of the map's stack by it gives
/// the legend's order, as it draws it and as its Layers section lists it (#3294).
pub fn legend_place(layer_order: &[String], name: &str) -> usize {
    layer_order.iter().position(|o| o.eq_ignore_ascii_case(name)).unwrap_or(usize::MAX)
}

/// What a layer a legend lists draws at 1:`scale` ([`rustgis_map::Layer::shown_legend`]), on
/// `ground` when given (#4495); for a classified raster, the classes it holds anywhere
/// ([`raster_classes`]), when its extent meets the ground. `None` when it draws nothing there.
pub(super) fn layer_shown(
    l: &rustgis_map::Layer,
    scale: f64,
    show_no_data: bool,
    env: &Env,
    ground: Option<&Ground>,
) -> Option<Vec<LegendEntry>> {
    if l.is_raster() {
        let on_ground = ground.is_none_or(|g| l.extent().intersects(&g.lonlat_extent()));
        return raster_classes(l, false).filter(|classes| l.in_scale_range(scale) && on_ground && !classes.is_empty());
    }
    if !show_no_data {
        return l.shown_legend_on(scale, env, ground);
    }
    if !l.in_scale_range(scale) {
        return None;
    }
    // One walk of the rows for the classes and the no-data row.
    let rows = l.drawn_rows_on(scale, env, ground);
    let mut entries = l.legend_of_rows(scale, env, &rows)?;
    entries.extend(l.renderer.no_data_legend(&l.dataset, Some(&rows)));
    Some(entries)
}

/// A classified raster's classes as legend rows (#1679), as the Layers pane draws them
/// ([`rustgis_map::RasterLayer::legend_classes`]): a filled swatch with a thin outline, and its
/// label. `None` for a raster on a ramp or in RGB bands, and for a vector layer.
pub(super) fn raster_classes(l: &rustgis_map::Layer, all_classes: bool) -> Option<Vec<LegendEntry>> {
    let classes = l.raster.as_ref()?.legend_classes(all_classes)?;
    let symbol = |fill| rustgis_map::Symbol { fill, stroke: RASTER_SWATCH_EDGE, stroke_width: 0.5, size: 0.0, marker: Default::default() };
    Some(classes.into_iter().map(|(fill, label)| LegendEntry::plain(label, symbol(fill))).collect())
}

/// Names only the source whose read stopped this page, leaving unrelated failures generic.
pub(super) fn failed_source_error(map: &Map, failed_source: Option<u64>) -> Option<String> {
    let id = failed_source?;
    let layer = map.layers.iter().find(|layer| layer.instance_id() == id)?;
    layer.source.as_ref()?.read_error().map(|why| format!("{}: {why}", layer.name))
}

/// Complete-source legends walk each streamed layer once, counting its used classes without
/// retaining feature geometry. A layer named in `exclude` isn't read from its source. A failed
/// traversal returns its live layer identity for the page's source-error report. With `ground`,
/// the ground the frame shows (#4495), only the features on it count, read whole or not.
pub(super) fn complete_shown_legends(
    map: &mut Map,
    scale: f64,
    show_no_data: bool,
    exclude: &[String],
    failed_source: &mut Option<u64>,
    (env, ground): (&Env, Option<&Ground>),
) -> Option<Vec<(u32, Vec<LegendEntry>)>> {
    *failed_source = None;
    if !map.layers.iter().any(|l| l.source.as_ref().and_then(|s| s.chunk_source()).is_some()) {
        return Some(shown_legends(map, scale, show_no_data, env, ground));
    }
    // A layer left out is not read: its rows aren't listed, and its failure doesn't stop the rest.
    let excluded = |name: &str| exclude.iter().any(|n| n.eq_ignore_ascii_case(name));
    let wanted: Vec<usize> = map
        .layers
        .iter()
        .enumerate()
        .filter(|(_, l)| map.draws_at(l, scale) && legend_lists(l) && !excluded(&l.name))
        .map(|(i, _)| i)
        .collect();
    let mut out = Vec::new();
    for index in wanted {
        let layer = map.layers.get_mut(index)?;
        let Some(source) = layer.source.as_ref().and_then(|s| s.chunk_source()) else {
            if let Some(entries) = layer_shown(layer, scale, show_no_data, env, ground) {
                out.push((layer.id, entries));
            }
            continue;
        };
        let mut count = rustgis_map::LegendCount::default();
        read_whole(layer, source.as_ref(), failed_source, &mut |chunk, offset| {
            chunk.count_for_legend_on(scale, &env.at_row_offset(offset), ground, &mut count);
        })?;
        if count.total() > 0 {
            let (mut entries, _) = layer.legend_of_count(&count, false, show_no_data);
            for entry in &mut entries {
                entry.count = None;
            }
            out.push((layer.id, entries));
        }
    }
    Some(out)
}

/// Gives `visit` each chunk of `layer`'s `source` read whole, as a copy of the layer holding it,
/// with the number of preceding rows in the source so `@row_number` keeps its position in the
/// layer. A failed traversal leaves the layer's error, gives its live identity for the page's
/// source-error report and returns `None`.
fn read_whole(
    layer: &mut rustgis_map::Layer,
    source: &dyn rustgis_data::source::FeatureSource,
    failed_source: &mut Option<u64>,
    visit: &mut dyn FnMut(&rustgis_map::Layer, usize),
) -> Option<()> {
    let mut chunk = layer.clone();
    chunk.source = None;
    // Its chunks come in the source's own system.
    chunk.dataset.held_in = source.coord_crs();
    chunk.clear_cache();
    let mut row_offset = 0usize;
    let result = crate::visit_complete(source, &mut |features| {
        let offset = row_offset;
        row_offset = row_offset.saturating_add(features.len());
        chunk.dataset.features = features.into();
        visit(&chunk, offset);
        chunk.dataset.features = Vec::new().into();
        Ok(())
    });
    if let Err(e) = result {
        if let Some(source) = &mut layer.source {
            source.error = Some(e.to_string());
        }
        *failed_source = Some(layer.instance_id());
        return None;
    }
    if let Some(source) = &mut layer.source {
        source.clear_whole_draw_error();
    }
    Some(())
}

/// What a streamed layer's legend shows from its whole source: its rows with their numbers and its
/// number of drawn features; `None` for one a legend of what its frame draws leaves out.
pub(super) type StreamedCount = (u32, Option<(Vec<LegendEntry>, u64)>);

/// Counts the features of a legend's streamed layers (#3238), whose own features are the view's:
/// one whole read of each source that offers one (a local file). A layer read from a database or
/// over the web has no entry here, and shows no numbers. With `all`, every visible layer and class;
/// without, what the frame draws at 1:`scale`. A layer named in `exclude` isn't read. It reads on
/// the caller's thread, as [`complete_shown_legends`] does: the layout view's is the UI's (#3253).
pub(super) fn complete_counted_legends(
    map: &mut Map,
    scale: f64,
    (all, show_no_data): (bool, bool),
    exclude: &[String],
    failed_source: &mut Option<u64>,
    env: &Env,
) -> Option<Vec<StreamedCount>> {
    let excluded = |name: &str| exclude.iter().any(|n| n.eq_ignore_ascii_case(name));
    let wanted: Vec<usize> = map
        .layers
        .iter()
        .enumerate()
        .filter(|(_, l)| {
            let listed = if all { map.shows(l) } else { map.draws_at(l, scale) };
            l.dataset.windowed && !l.is_raster() && listed && legend_lists(l) && !excluded(&l.name)
        })
        .map(|(i, _)| i)
        .collect();
    let mut out = Vec::new();
    for index in wanted {
        let layer = map.layers.get_mut(index)?;
        let Some(source) = layer.source.as_ref().and_then(|s| s.count_source()) else { continue };
        let mut count = rustgis_map::LegendCount::default();
        read_whole(layer, source.as_ref(), failed_source, &mut |chunk, offset| {
            chunk.count_for_legend(scale, &env.at_row_offset(offset), &mut count);
        })?;
        let shown = (all || count.total() > 0).then(|| layer.legend_of_count(&count, all, show_no_data));
        out.push((layer.id, shown));
    }
    Some(out)
}

/// The features drawn at 1:`scale` in each class of the layer `key` shows (#5197), in the order of
/// its classes, a streamed layer's from one whole read of its source, as
/// [`complete_counted_legends`] reads it; `Some(None)` where they can't be counted
/// ([`rustgis_map::layout::bivariate_said`] says why) or the key draws a placeholder.
pub(super) fn counted_classes(
    map: &mut Map,
    key: &rustgis_map::layout::BivariateKey,
    scale: f64,
    failed_source: &mut Option<u64>,
    env: &Env,
) -> Option<Option<Vec<u64>>> {
    if super::bivariate_shown(map, key).is_none() {
        return Some(None);
    }
    let Some(id) = map.layer_by_name(&key.layer).map(|l| l.id) else { return Some(None) };
    let Some(layer) = map.layers.iter_mut().find(|l| l.id == id) else { return Some(None) };
    // Before any read: a source that can't be counted by class isn't read whole for nothing.
    if rustgis_map::layout::shares_unread(layer).is_some() {
        return Some(None);
    }
    let mut count = rustgis_map::LegendCount::default();
    if layer.dataset.windowed {
        let Some(source) = layer.source.as_ref().and_then(|s| s.count_source()) else { return Some(None) };
        read_whole(layer, source.as_ref(), failed_source, &mut |chunk, offset| {
            chunk.count_for_legend(scale, &env.at_row_offset(offset), &mut count);
        })?;
    } else {
        layer.count_for_legend(scale, env, &mut count);
    }
    Some(layer.class_counts(&count).map(<[u64]>::to_vec))
}

/// The features a legend counts (#3237): those of the layers holding all of theirs, on the page
/// `env`, and the streamed layers' from [`complete_counted_legends`].
#[derive(Clone, Copy)]
pub(super) struct Counts<'a> {
    pub(super) env: &'a Env,
    pub(super) streamed: &'a [StreamedCount],
    /// Whether the classes the legend lists were read on its frame, its map synced to the frame's
    /// view, as a page reads them (#4495): the counted rows are then only those classes'. A
    /// measure made without that read lists every class counted.
    pub(super) framed: bool,
}

/// What a legend leaves out: `<all other values>`, layers' names over their classes and pictures
/// (unless `names`), and layers by name; the labels it shows for layers instead of their names; the
/// scale denominator whose legend pictures a WMS or WMTS layer shows; its text size in points, and
/// how many times its default size its rows are drawn at ([`legend_size`]): that of `text_size`,
/// until [`fit_legend_patched`] picks another.
#[derive(Clone, Copy)]
pub(super) struct LegendOptions<'a> {
    pub(super) hide_other: bool,
    pub(super) show_no_data: bool,
    pub(super) names: bool,
    pub(super) exclude: &'a [String],
    /// The layers listed first, by name; the others follow in the map's order (#3279).
    pub(super) layer_order: &'a [String],
    /// The layers that each start a column, by name (#3445).
    pub(super) column_breaks: &'a [String],
    /// Every entry side by side in one row (#3487).
    pub(super) one_row: bool,
    pub(super) labels: &'a BTreeMap<String, String>,
    pub(super) class_labels: &'a ClassLabels,
    /// The classes it leaves out, by the label their layer gives them (#3735).
    pub(super) hidden_classes: &'a HiddenClasses,
    /// Its own patches for layers and classes (#3735).
    pub(super) patches: &'a LegendPatches,
    /// Its features' numbers (#3237); none, no numbers.
    pub(super) counts: Option<Counts<'a>>,
    pub(super) scale: f64,
    pub(super) size: f32,
    pub(super) text_size: f64,
    /// How a point layer's rows of sizes are drawn (#3347).
    pub(super) sizes: LegendSizes,
    /// How big its line and polygon patches are (#3559).
    pub(super) patch: Patch,
    /// The width in mm its layer names and class labels are broken to (#3854); none, one line each.
    pub(super) wrap: Option<f64>,
    /// The face its texts are drawn and measured in (#3639), upright and not bold: its title and
    /// the names over its classes are that face's bold.
    pub(super) face: text::Face,
    /// The weight and colour of each level of its texts (#3676).
    pub(super) styles: LegendStyles,
    /// The halo behind its texts (#3722).
    pub(super) halo: TextHalo,
}

/// How a legend's rows are measured: how big their patches are, the face of their texts and the
/// weight and size of each level.
#[derive(Clone, Copy, Default)]
pub(super) struct Look {
    pub(super) patch: Patch,
    pub(super) face: text::Face,
    pub(super) styles: LegendStyles,
    /// The width in mm their names and labels are broken to (#3854); none, one line each.
    pub(super) wrap: Option<f64>,
    /// Its classes drawn flush left, as a one-symbol layer's row is: no layer name is shown over
    /// them (#3749). Else they are indented under it.
    pub(super) flush: bool,
    /// The scale denominator its layers' reference scales are read at, for the ink of its line and
    /// polygon swatches (#3736); 0 for their own sizes.
    pub(super) scale: f64,
}

impl From<Patch> for Look {
    fn from(patch: Patch) -> Self {
        Look { patch, face: text::Face::default(), styles: LegendStyles::default(), wrap: None, flush: false, scale: 0.0 }
    }
}

/// The face of a legend in `font` or the installed family named (#3639), as a text's.
pub(super) fn legend_face(font: rustgis_map::layout::FontFamily, font_name: Option<&str>) -> text::Face {
    super::textbox::text_style(false, false, font, font_name, TextAlign::Left, 0.0).face
}

/// The face of a level's texts (#3676) in `face`: bold as the level asks, else `usual`.
pub(super) fn level_face(level: LegendLevel, face: text::Face, usual: bool) -> text::Face {
    text::Face { bold: level.bold.unwrap_or(usual), ..face }
}

/// One line of a legend's text from `x`, its middle at `y`, `px` pixels tall, in `face`; in the
/// sans, as [`text::text_at`] draws it, so a legend with no font of its own draws as it always has.
/// In the [`Pass::Halos`] of a legend with a `halo`, `ppp` pixels a point, the halo behind it alone.
pub(super) fn legend_line(
    pm: &mut Canvas,
    s: &str,
    (x, y): (f32, f32),
    px: f32,
    color: Rgba,
    face: text::Face,
    (pass, halo, ppp): (Pass, TextHalo, f32),
) {
    #[cfg(test)]
    if pass != Pass::Halos {
        tests::LINES_DRAWN.with_borrow_mut(|d| d.as_mut().map(|d| d.push((s.to_string(), px))));
        tests::LINES_AT.with_borrow_mut(|d| d.as_mut().map(|d| d.push((s.to_string(), x, y, px))));
    }
    if pass == Pass::Halos {
        if let Some(halo) = halo.drawn(color) {
            text::styled_halo_at(pm, s, x, y, px, face, 0.0, halo, ppp);
        }
    } else if face.serif || face.family.is_some() {
        text::styled_at(pm, s, x, y, px, color, face, 0.0);
    } else {
        text::text_at(pm, s, x, y, px, color, face.bold, text::Align::Left, false);
    }
}

/// How many times the default a legend of `text_size` points draws its text, rows, swatches and
/// gaps (#2581): 1 at [`rustgis_map::layout::LEGEND_TEXT_PT`], as legends have always been drawn.
/// A point symbol keeps the size the map draws it at, so a legend of sizes still matches the map,
/// unless the legend scales it ([`LegendScaling`]).
pub(super) fn legend_size(text_size: f64) -> f32 {
    layout_text_scale(text_size, rustgis_map::layout::LEGEND_TEXT_PT) as f32
}

impl<'a> LegendOptions<'a> {
    pub(super) fn look(&self) -> Look {
        Look { patch: self.patch, face: self.face, styles: self.styles, wrap: self.wrap, flush: !self.names, scale: self.scale }
    }

    /// How many times its symbol's size the legend draws a row of `l`: the layer's own at the
    /// frame's scale, and a point's as the legend scales it (#3736).
    fn size_factor(&self, l: &rustgis_map::Layer) -> f32 {
        let grown = if l.geometry_type() == GeometryType::Point { self.patch.scaling.points(self.size) } else { 1.0 };
        l.size_factor(self.scale) * grown
    }

    /// What the legend shows for the layer named `name`: its label (by name, any case), or the
    /// name when it has none (#1654).
    pub(super) fn shown(&self, name: &'a str) -> &'a str {
        let label = self.labels.get(name).or_else(|| self.labels.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, l)| l));
        label.map(String::as_str).filter(|l| !l.trim().is_empty()).unwrap_or(name)
    }
}

/// A row of a legend: a layer drawn in one symbol (its swatch and name), a layer's name over its
/// classes, or one of them, or a WMS or WMTS layer's legend picture (under its name). The name is
/// the one the legend shows: the layer's label, if the legend gives it one.
pub(super) enum LegendRow<'a> {
    /// A layer's row with its symbol beside its name, and the legend's own patch for it (#3735).
    Plain(&'a rustgis_map::Layer, std::borrow::Cow<'a, str>, Option<LegendPatch>),
    /// A layer's name over its classes, as the legend shows it (its label, maybe with its
    /// count), and the layer's own name the rows under it carry: what a dropped-rows count
    /// groups by. `None` only for the empty name [`in_one_row`] lays, which draws nothing.
    Head(std::borrow::Cow<'a, str>, Option<&'a str>),
    /// A class's row, and what the legend gives it of its own.
    Class(&'a rustgis_map::Layer, LegendEntry, details::Own<'a>),
    /// A point layer's sizes drawn nested (#3347): the tallest first, each with what its marker
    /// takes.
    Sizes(&'a rustgis_map::Layer, Vec<(LegendEntry, nested::Ink)>),
    /// The colour bar of a layer drawn as a heat map (#5082) or as bins, its high end at the top, a
    /// label at each end.
    Bar(&'a rustgis_map::Layer, ColourBar<'a>),
    /// A WMS or WMTS layer's legend picture, and the layer's own name.
    Picture(std::sync::Arc<rustgis_tiles::cache::Payload>, &'a str),
    /// Where a column starts at a layer the legend names (#3445): no height, width or ink. With
    /// one among them, a legend's rows are laid in the columns these open ([`flow`]); the first
    /// row is one whenever the legend names such layers, so breaks that open no column leave one.
    /// In a legend in one row ([`in_one_row`]), where every entry's column but the first starts.
    Break,
    /// The first row of a legend in one row: a [`LegendRow::Break`] that also says its entries
    /// share one line, as tall as the tallest ([`RowSizes::of`]).
    OneRow,
    /// In a legend in one row with names, the line of a column under the name an earlier column
    /// bears: a name tall, no width or ink. A column with one goes on its layer's ([`column_widths`]).
    Under,
    /// A heading over the block of rows under it (#5196): bold, a little larger than a layer's
    /// name, in that level's ink, a little taller than a row so the blocks stand apart.
    Heading(std::borrow::Cow<'a, str>),
}

impl LegendRow<'_> {
    /// The side of the square its point symbol takes at 1:`scale`, in points, as far as its marks
    /// reach ([`point_marks::reach`]); 0 for any other row. What the legend draws is [`grown`] from it.
    pub(super) fn symbol_side(&self, scale: f64) -> f32 {
        #[cfg(test)]
        tests::SYMBOL_SIDES.with(|n| n.set(n.get() + 1));
        if let LegendRow::Sizes(_, block) = self {
            return block.iter().map(|(_, ink)| ink.side).fold(0.0, f32::max);
        }
        let (LegendRow::Plain(l, ..) | LegendRow::Class(l, ..)) = self else { return 0.0 };
        if l.geometry_type() != GeometryType::Point {
            return 0.0;
        }
        // A patch draws the point plain, in its colours and width (#3735).
        self.symbol(None).map_or(0.0, |((s, strokes, _), _)| point_side(l, &s, &strokes, scale))
    }

    /// What it draws as its swatch at `placed`, with the legend's own patch ([`patched`]); `None`
    /// for a row that isn't one layer's or class's.
    fn symbol(&self, placed: Option<swatch::Placed>) -> Option<(swatch::Patched<'_>, GeometryType)> {
        Some(match self {
            LegendRow::Plain(l, _, patch) => {
                let s = l.renderer.symbol_for(&l.dataset, 0);
                patched(l, (s, l.line_strokes.as_slice(), l.fill_layers.as_slice()), *patch, placed)
            }
            LegendRow::Class(l, en, own) => patched(l, (en.symbol, row_strokes(l, en), row_fills(l, en)), own.patch, placed),
            _ => return None,
        })
    }

    /// The height its line or polygon swatch needs in the middle of a row `own` points tall for all
    /// of its ink, in points ([`swatch::swatch_ink`]); 0 for one without ink.
    fn swatch_height(&self, l: &rustgis_map::Layer, own: f32, size: f32, look: Look) -> f32 {
        let across = look.patch.across(size, 1.0);
        let (cell, k) = ((0.0, 0.0, across.width, own), l.size_factor(look.scale));
        let ink = self
            .symbol(Some((cell, across, k)))
            .and_then(|((s, strokes, fills), gt)| swatch::swatch_ink(cell, gt, (&s, &strokes, fills), (across, k)));
        ink.map_or(0.0, |ink| 2.0 * (own / 2.0 - ink.top()).max(ink.bottom() - own / 2.0))
    }

    /// Its height at 1:`scale` in a legend `size` times the default ([`legend_size`]), in points:
    /// a picture's a pixel a point at the default size, as the Layers pane shows it; a row grows to
    /// hold its point symbol.
    #[cfg(test)]
    pub(super) fn height(&self, scale: f64, size: f32) -> f32 {
        match self {
            LegendRow::Picture(..) => self.height_beside(0.0, size, Look::default()),
            _ => self.height_beside(self.symbol_side(scale), size, Look::default()),
        }
    }

    /// [`LegendRow::height`] drawn as `look`, its point symbol `side` points across
    /// ([`LegendRow::symbol_side`]); a line or polygon row holds its patch (#3559). A level drawn
    /// larger than usual makes its rows' text taller with it (#3676).
    fn height_beside(&self, side: f32, size: f32, look: Look) -> f32 {
        let text = self.text_height(size, look);
        let points = look.patch.scaling.points(size);
        match self {
            LegendRow::Heading(_) => text * LEGEND_TITLE_ROWS,
            LegendRow::Picture(p, _) => picture_size(p).1 * size,
            LegendRow::Break | LegendRow::OneRow => 0.0,
            LegendRow::Sizes(_, block) => {
                let line = nested::LINE * size * look.styles.label.row_factor();
                nested::places(&nested::heights(block, points), line).2
            }
            LegendRow::Bar(..) => BAR_ROWS * text,
            LegendRow::Plain(l, _, _) | LegendRow::Class(l, _, _) if l.geometry_type() != GeometryType::Point => {
                look.patch.row(size).max(text)
            }
            _ => text.max(grown(side, points)),
        }
    }

    /// The height its text alone gives it.
    fn text_height(&self, size: f32, look: Look) -> f32 {
        let level = match self {
            LegendRow::Class(..) | LegendRow::Sizes(..) | LegendRow::Bar(..) => look.styles.label,
            _ => look.styles.layer,
        };
        LEGEND_ROW * size * level.row_factor()
    }

    /// [`LegendRow::height_beside`] with the space the legend leaves between its rows (#3736): an
    /// entry takes more or less of a row of text round it. Closer rows stop where their texts, or a
    /// point round their symbols' ink, would touch, and names `broken` into lines as far apart as
    /// their lines are; those that touch already come no closer.
    fn height_spaced(&self, side: f32, size: f32, look: Look, broken: bool) -> f32 {
        let own = self.height_beside(side, size, look);
        if !matches!(self, LegendRow::Plain(..) | LegendRow::Class(..) | LegendRow::Sizes(..) | LegendRow::Bar(..)) {
            return own;
        }
        let spaced = own + (look.patch.scaling.row_gap as f32 - 1.0) * self.text_height(size, look);
        if spaced >= own {
            return spaced;
        }
        let (LegendRow::Plain(l, ..) | LegendRow::Class(l, ..)) = self else { return own };
        let symbol = if l.geometry_type() == GeometryType::Point {
            grown(side, look.patch.scaling.points(size))
        } else {
            self.swatch_height(l, own, size, look)
        };
        let line = self.label(size, look).map_or(0.0, |(_, pt, face)| text::styled_clearance(pt * 1.33, face));
        let lines = if broken { self.broken_lines_pitch(size, look) } else { 0.0 };
        spaced.max(line.max(lines).max(symbol + size).min(own))
    }

    /// Its name or label as a legend `size` times the default drawn as `look` writes it, with its
    /// size in points and its face; `None` for a row without one of its own.
    pub(super) fn label(&self, size: f32, look: Look) -> Option<(&str, f32, text::Face)> {
        let Look { face, styles, .. } = look;
        let (name_pt, label_pt) = (LEGEND_NAME_PT * size * styles.layer.factor(), LEGEND_LABEL_PT * size * styles.label.factor());
        Some(match self {
            LegendRow::Plain(_, name, _) => (name.as_ref(), name_pt, level_face(styles.layer, face, false)),
            LegendRow::Head(name, ..) => (name.as_ref(), name_pt, level_face(styles.layer, face, true)),
            LegendRow::Heading(text) => {
                (text.as_ref(), LEGEND_HEADING_PT * size * styles.layer.factor(), level_face(styles.layer, face, true))
            }
            LegendRow::Class(_, en, own) => (en.label.as_str(), label_pt, level_face(styles.label, face, own.titled())),
            LegendRow::Sizes(..)
            | LegendRow::Bar(..)
            | LegendRow::Picture(..)
            | LegendRow::Break
            | LegendRow::OneRow
            | LegendRow::Under => return None,
        })
    }

    /// The lines its name or label is broken into at the legend's wrap width (#3854), at spaces
    /// and inside a longer word, and the distance between two of them in points. They are broken
    /// by the measure the legend lays its columns out in ([`text::measure_in`]), in points, so no
    /// line is wider than the width but for the slack a title has, or for one character wider than
    /// it on its own (a character is never split), and every resolution breaks the same ones. No
    /// line for a legend without a width, for a row without a name or label of its own (a block of
    /// nested sizes places its values by their markers, and isn't broken), for a name that fits on
    /// one, or for one that would take more lines than a text draws: those are drawn as without a
    /// width.
    fn broken_lines(&self, size: f32, look: Look) -> (Vec<String>, f32) {
        let (Some(width), Some((shown, pt, face))) = (look.wrap, self.label(size, look)) else { return Default::default() };
        // The slack a title has, so a name exactly as wide as the width stays on one line.
        let width = (width + COLORBAR_TITLE_SLACK_MM) * PT_PER_MM;
        let measure = |t: &str| f64::from(text::measure_in(t, pt, face));
        // One that fits is drawn as it is: no copy of it is kept.
        if !shown.contains('\n') && measure(shown) <= width {
            return Default::default();
        }
        let lines = crate::report::wrap_lines(shown, width, measure, MAX_TEXT_LINES);
        if lines.len() > MAX_TEXT_LINES {
            return Default::default();
        }
        (lines, self.broken_lines_pitch(size, look))
    }

    /// The distance between two lines of its broken name or label, in points; 0 without one.
    fn broken_lines_pitch(&self, size: f32, look: Look) -> f32 {
        self.label(size, look).map_or(0.0, |(_, pt, _)| (line_pitch_mm(f64::from(pt)) * PT_PER_MM) as f32)
    }

    /// The text a legend writes under its title or label (#5196).
    fn paragraph(&self) -> Option<&str> {
        match self {
            LegendRow::Class(_, _, own) => own.detail.filter(|d| d.has_text()).map(|d| d.text.trim()),
            _ => None,
        }
    }

    /// The size in points and the face of the text under its title or label; `None` without one.
    fn paragraph_face(&self, size: f32, look: Look) -> Option<(f32, text::Face)> {
        let level = look.styles.label;
        self.paragraph()?;
        Some((LEGEND_LABEL_PT * size * level.factor() * details::TEXT_PART, level_face(level, look.face, false)))
    }

    /// The distances, in points, from the last line of its title or label to the first of the text
    /// under it, and between two of the text's.
    fn paragraph_pitches(&self, size: f32, look: Look) -> (f32, f32) {
        let pitch = self.broken_lines_pitch(size, look);
        let next = pitch * details::TEXT_PART;
        ((pitch + next) / 2.0, next)
    }

    /// The lines of the text under its title or label: broken to the legend's wrap width as its label
    /// is ([`LegendRow::broken_lines`]), or at the text's own line breaks alone without one. One line
    /// past [`MAX_TEXT_LINES`] when the text goes on.
    fn paragraph_lines(&self, size: f32, look: Look) -> Vec<String> {
        let (Some(shown), Some((pt, face))) = (self.paragraph(), self.paragraph_face(size, look)) else { return Vec::new() };
        let Some(width) = look.wrap else {
            return drawn_pieces(shown.lines()).take(MAX_TEXT_LINES + 1).map(str::to_string).collect();
        };
        let width = (width + COLORBAR_TITLE_SLACK_MM) * PT_PER_MM;
        #[cfg(test)]
        tests::text_broken();
        let lines = crate::report::wrap_lines(shown, width, |t| measure_all(t, pt, face), MAX_TEXT_LINES);
        drawn_pieces(lines.iter().map(String::as_str)).take(MAX_TEXT_LINES + 1).map(str::to_string).collect()
    }

    /// Whether the wrap width broke the text under its title or label into its `lines`, beyond the
    /// text's own line breaks.
    fn breaks_paragraph(&self, lines: &[String], look: Look) -> bool {
        let own = |t: &str| drawn_pieces(t.lines()).take(MAX_TEXT_LINES + 1).count();
        look.wrap.is_some() && self.paragraph().is_some_and(|t| lines.len() > own(t))
    }

    /// How wide the widest of the drawn `lines` of the text under its title or label is, in points.
    fn paragraph_width(&self, lines: &[String], size: f32, look: Look) -> f32 {
        let Some((pt, face)) = self.paragraph_face(size, look) else { return 0.0 };
        lines.iter().take(MAX_TEXT_LINES).map(|line| text::measure_in(line, pt, face)).fold(0.0, f32::max)
    }

    /// How wide its name or label is in a legend `size` times the default drawn as `look`, on one
    /// line, in points; 0 for a picture, which has none.
    pub(super) fn text_width(&self, size: f32, look: Look) -> f32 {
        if let LegendRow::Sizes(_, block) = self {
            #[cfg(test)]
            tests::TEXT_MEASURES.with(|n| n.set(n.get() + 1));
            let face = level_face(look.styles.label, look.face, false);
            let pt = LEGEND_LABEL_PT * size * look.styles.label.factor();
            return block.iter().map(|(en, _)| text::measure_in(&en.label, pt, face)).fold(0.0, f32::max);
        }
        if let LegendRow::Bar(_, bar) = self {
            #[cfg(test)]
            tests::TEXT_MEASURES.with(|n| n.set(n.get() + 1));
            let face = level_face(look.styles.label, look.face, false);
            let pt = LEGEND_LABEL_PT * size * look.styles.label.factor();
            let (high, low) = bar.ends();
            return text::measure_in(&high, pt, face).max(text::measure_in(low, pt, face));
        }
        let Some((shown, pt, face)) = self.label(size, look) else { return 0.0 };
        #[cfg(test)]
        tests::TEXT_MEASURES.with(|n| n.set(n.get() + 1));
        text::measure_in(shown, pt, face)
    }

    /// How wide the widest of the `lines` its name or label is broken into is ([`broken_lines`]);
    /// of none, its width on one line ([`LegendRow::text_width`]).
    fn lines_width(&self, lines: &[String], size: f32, look: Look) -> f32 {
        match self.label(size, look) {
            Some((_, pt, face)) if !lines.is_empty() => {
                #[cfg(test)]
                tests::TEXT_MEASURES.with(|n| n.set(n.get() + 1));
                lines.iter().map(|line| text::measure_in(line, pt, face)).fold(0.0, f32::max)
            }
            _ => self.text_width(size, look),
        }
    }

    /// Its width beside a column of swatches `column` points wide ([`swatch_column`]) in a legend
    /// `size` times the default, its text `text` points wide ([`LegendRow::text_width`]), in points,
    /// its classes `flush` left or not ([`class_indents`]); a picture's, `text` itself ([`RowSizes::of`]).
    pub(super) fn width(&self, column: f32, size: f32, text: f32, flush: bool) -> f32 {
        match self {
            LegendRow::Plain(..) => column + LEGEND_INDENT * size + text,
            LegendRow::Head(..) | LegendRow::Heading(_) => text,
            LegendRow::Class(..) | LegendRow::Sizes(..) | LegendRow::Bar(..) => column + class_indents(flush).1 * size + text,
            LegendRow::Picture(..) | LegendRow::Break | LegendRow::OneRow | LegendRow::Under => text,
        }
    }
}

/// The rows of labels a colour bar is tall.
const BAR_ROWS: f32 = 3.0;

/// What a layer's colour bar in a layout's legend shows: the colours the map draws in place of its
/// points.
#[derive(Clone, Copy)]
pub(super) enum ColourBar<'a> {
    Heat(&'a HeatMap),
    /// Hexagon or square bins, by how many points each holds.
    Bins,
}

impl<'a> ColourBar<'a> {
    /// The colour bar that stands for a layer in a legend; none for one whose points are drawn.
    fn of(l: &'a rustgis_map::Layer) -> Option<Self> {
        l.heat_map().map(ColourBar::Heat).or_else(|| l.bins_points().then_some(ColourBar::Bins))
    }

    /// The labels at its ends, the high end's first: High and Low, or a heat map's fixed maximum
    /// and 0.
    fn ends(self) -> (std::borrow::Cow<'static, str>, &'static str) {
        match self {
            ColourBar::Heat(heat) if let Some(max) = heat.max_label() => (max.into(), "0"),
            _ => ("High".into(), "Low"),
        }
    }

    /// Its colour `t` of the way up (0 to 1), as the map draws it.
    fn colour(self, t: f64) -> Rgba {
        match self {
            ColourBar::Heat(heat) => heat_colour(&heat.ramp, t),
            ColourBar::Bins => bin_colour(t),
        }
    }
}

/// The colour bar `bar` in the box `(x, y, w, h)`, as the map draws its colours, the high end at the
/// top, edged as a raster class's swatch is. A picture one pixel across, so the colours
/// that fade to clear are blended once.
fn colour_bar(pm: &mut Canvas, (x, y, w, h): (f32, f32, f32, f32), bar: ColourBar, opacity: f32, ppp: f32) {
    const STEPS: u32 = 256;
    if !(opacity > 0.0 && w > 0.0 && h > 0.0) {
        return;
    }
    let (Some(mut cells), Some(edge)) = (Pixmap::new(1, STEPS), Rect::from_xywh(x, y, w, h)) else { return };
    for (i, px) in cells.pixels_mut().iter_mut().enumerate() {
        let c = bar.colour(1.0 - i as f64 / f64::from(STEPS - 1));
        *px = tiny_skia::ColorU8::from_rgba(c.r(), c.g(), c.b(), c.a()).premultiply();
    }
    let look = PixmapPaint { opacity: opacity.min(1.0), quality: tiny_skia::FilterQuality::Nearest, ..PixmapPaint::default() };
    pm.draw_pixmap(0, 0, cells.as_ref(), &look, Transform::from_row(w, 0.0, 0.0, h / STEPS as f32, x, y), None);
    let line = Stroke { width: 0.6 * ppp, ..Stroke::default() };
    pm.stroke_path(&PathBuilder::from_rect(edge), &paint(RASTER_SWATCH_EDGE, opacity), &line, Transform::identity(), None);
}

/// The side of the square a point layer's symbol `s` with its stacked `strokes` takes at
/// 1:`scale`, in points ([`LegendRow::symbol_side`]).
fn point_side(l: &rustgis_map::Layer, s: &rustgis_map::Symbol, strokes: &[rustgis_map::LineStroke], scale: f64) -> f32 {
    2.0 * point_marks::reach(s, strokes) * l.size_factor(scale)
}

/// A point symbol's `side` in a legend that draws it `points` times its size on the map, no larger
/// than a legend picture.
fn grown(side: f32, points: f32) -> f32 {
    (side * points).min(MAX_LEGEND_SIDE as f32)
}

/// The side of each of a legend's `rows`' point symbols at 1:`scale` ([`LegendRow::symbol_side`]) at
/// their size on the map, which no text size or column count changes, so it is measured once a
/// legend. Where a legend scales them ([`LegendScaling`]), [`grown`] gives the side they take.
pub(super) fn symbol_sides(rows: &[LegendRow], scale: f64) -> Vec<f32> {
    rows.iter().map(|row| row.symbol_side(scale)).collect()
}

/// A legend's rows measured at a size `size` times the default ([`legend_size`]), in points, in
/// their order: each row's height and the width of its text (of a legend picture, after its
/// indent), made once a size.
pub(super) struct RowSizes {
    size: f32,
    patch: Patch,
    flush: bool,
    heights: Vec<f32>,
    texts: Vec<f32>,
    /// The lines each row's name or label is broken into ([`LegendRow::broken_lines`]); none for
    /// one drawn as it is.
    lines: Vec<Vec<String>>,
    /// The lines of the text under each row's title or label (#5196); none for one without.
    paragraphs: Vec<Vec<String>>,
    /// How much of each row's height lies under the room its first line takes.
    below: Vec<f32>,
}

impl RowSizes {
    /// `rows` beside their point symbols' `sides` ([`symbol_sides`]), measured at `size` times the
    /// default. A thousand rows of long texts take a while to break, so it looks at
    /// [`fit_cancelled`] before each row's: once cancelled, the rest are taken as rows without a
    /// text, for a drawing that is thrown away.
    pub(super) fn of(rows: &[LegendRow], sides: &[f32], size: f32, look: impl Into<Look>) -> Self {
        let look: Look = look.into();
        let (patch, flush) = (look.patch, look.flush);
        let (lines, pitches): (Vec<Vec<String>>, Vec<f32>) =
            rows.iter().map(|row| if fit_cancelled() { Default::default() } else { row.broken_lines(size, look) }).unzip();
        let mut heights: Vec<f32> = rows
            .iter()
            .zip(sides)
            .zip(&lines)
            .map(|((row, &side), lines)| if fit_cancelled() { 0.0 } else { row.height_spaced(side, size, look, !lines.is_empty()) })
            .collect();
        let mut below: Vec<f32> = lines.iter().zip(pitches).map(|(lines, pitch)| lines.len().saturating_sub(1) as f32 * pitch).collect();
        let paragraphs: Vec<Vec<String>> =
            rows.iter().map(|row| if fit_cancelled() { Vec::new() } else { row.paragraph_lines(size, look) }).collect();
        for ((row, lines), below) in rows.iter().zip(&paragraphs).zip(&mut below) {
            if !lines.is_empty() {
                let (first, pitch) = row.paragraph_pitches(size, look);
                *below += first + (lines.len().min(MAX_TEXT_LINES) - 1) as f32 * pitch;
            }
        }
        // In one row, every entry is as tall as the tallest, so their first lines share one line;
        // a block of nested sizes keeps its own height. So do the names over them.
        if matches!(rows.first(), Some(LegendRow::OneRow)) {
            let entry = |row: &LegendRow| matches!(row, LegendRow::Plain(..) | LegendRow::Class(..));
            let name = |row: &LegendRow| matches!(row, LegendRow::Head(..) | LegendRow::Under);
            for alike in [&entry as &dyn Fn(&LegendRow) -> bool, &name] {
                let most = |of: &[f32]| rows.iter().zip(of).filter(|(row, _)| alike(row)).map(|(_, &h)| h).fold(0.0, f32::max);
                let (first, rest) = (most(&heights), most(&below));
                for ((row, height), below) in rows.iter().zip(&mut heights).zip(&mut below) {
                    if alike(row) {
                        (*height, *below) = (first, rest);
                    }
                }
            }
        }
        for (height, below) in heights.iter_mut().zip(&below) {
            *height += below;
        }
        let texts = rows
            .iter()
            .zip(lines.iter().zip(&paragraphs))
            .map(|(row, (lines, paragraph))| match row {
                LegendRow::Picture(p, _) => (LEGEND_INDENT + picture_size(p).0) * size,
                _ if fit_cancelled() => 0.0,
                _ => row.lines_width(lines, size, look).max(row.paragraph_width(paragraph, size, look)),
            })
            .collect();
        RowSizes { size, patch, flush, heights, texts, lines, paragraphs, below }
    }

    /// These measures as a box `room` points wide draws the rows: a legend picture wider than it,
    /// after its indent, narrowed to it and shortened with it, as [`legend_picture`] draws it
    /// ([`picture_scale`]); one that can't be narrowed to anything keeps its size.
    fn narrowed(mut self, rows: &[LegendRow], room: f32) -> Self {
        for ((row, height), width) in rows.iter().zip(&mut self.heights).zip(&mut self.texts) {
            if let LegendRow::Picture(p, _) = row
                && *width > room
            {
                let (w, h) = picture_size(p);
                let k = ((room - LEGEND_INDENT * self.size).max(0.0) / w.max(1.0)).min(self.size);
                if k > 0.0 {
                    (*width, *height) = (LEGEND_INDENT * self.size + w * k, h * k);
                }
            }
        }
        self
    }
}

/// A legend's rows with their measures at one size: their point symbols' sides
/// ([`symbol_sides`]), their heights and their texts' widths ([`RowSizes`]). [`flow`],
/// [`balanced`], [`widest`] and [`measure_within`] take a row's size only from these, so the drawing and
/// the fit lay rows out by the one rule, and every column count tried at a size reuses its
/// measures. Each slice is as long as the rows.
#[derive(Clone, Copy)]
pub(super) struct Measured<'m, 'a> {
    rows: &'m [LegendRow<'a>],
    sides: &'m [f32],
    pub(super) heights: &'m [f32],
    texts: &'m [f32],
    /// The lines each row's name or label is drawn in; none for one drawn as it is.
    pub(super) lines: &'m [Vec<String>],
    /// The lines of the text under each row's title or label; none for one without.
    paragraphs: &'m [Vec<String>],
    below: &'m [f32],
    /// How many times the default the rows are measured at ([`legend_size`]).
    size: f32,
    /// How big their line and polygon patches are (#3559).
    patch: Patch,
    /// Whether their classes are drawn flush left ([`class_indents`]).
    flush: bool,
}

impl<'m, 'a> Measured<'m, 'a> {
    /// The width of its column of swatches, in points ([`swatch_column`]).
    fn swatches(self) -> f32 {
        let points = self.patch.scaling.points(self.size);
        swatch_column(self.sides.iter().map(|&side| grown(side, points)), (self.patch, self.size))
    }

    /// `rows` beside their point symbols' `sides`, with their `sizes` at one size.
    pub(super) fn new(rows: &'m [LegendRow<'a>], sides: &'m [f32], sizes: &'m RowSizes) -> Self {
        Measured {
            rows,
            sides,
            heights: &sizes.heights,
            texts: &sizes.texts,
            lines: &sizes.lines,
            paragraphs: &sizes.paragraphs,
            below: &sizes.below,
            size: sizes.size,
            patch: sizes.patch,
            flush: sizes.flush,
        }
    }

    /// Its rows in `range`, with their measures.
    fn part(self, range: std::ops::Range<usize>) -> Self {
        let cut = |v: &'m [f32]| v.get(range.clone()).unwrap_or_default();
        let rows = self.rows.get(range.clone()).unwrap_or_default();
        Measured {
            rows,
            sides: cut(self.sides),
            heights: cut(self.heights),
            texts: cut(self.texts),
            lines: self.lines.get(range.clone()).unwrap_or_default(),
            paragraphs: self.paragraphs.get(range.clone()).unwrap_or_default(),
            below: self.below.get(range).unwrap_or_default(),
            size: self.size,
            patch: self.patch,
            flush: self.flush,
        }
    }

    /// The rows of each column, from where they start, with their measures.
    fn parts(self, starts: &[usize]) -> impl Iterator<Item = Self> {
        column_ranges(starts, self.rows.len()).map(move |range| self.part(range))
    }
}

/// The rows `m` laid into at most `columns` columns `limit` points high: the row each column
/// starts at, and whether they all fit. A layer's name stays with the row under it; a row taller
/// than `limit` has a column to itself, and the last column takes what is left. Rows with a
/// [`LegendRow::Break`] among them are in the columns those open, whatever `columns` says; they
/// fit when none of those is taller than `limit`. A heading's block stays whole when it is no
/// taller than a column can hold, `capacity` points (#5196), which can be more than `limit`: the
/// height [`balanced`] tries, or the room.
pub(super) fn flow(m: Measured, columns: usize, limit: f32, capacity: f32) -> (Vec<usize>, bool) {
    // A thousandth of a row's slack, as the rows have when drawn.
    let slack = LEGEND_ROW * m.size * 1e-3;
    let (limit, capacity) = (limit + slack, capacity + slack);
    let rows = m.rows;
    if broken(rows) {
        // The one at the first row opens none: the first column starts there anyway.
        let opened = rows.iter().enumerate().skip(1).filter(|(_, row)| matches!(row, LegendRow::Break));
        let starts: Vec<usize> = std::iter::once(0).chain(opened.map(|(i, _)| i)).collect();
        let fits = m.parts(&starts).all(|part| part.heights.iter().copied().sum::<f32>() <= limit);
        return (starts, fits);
    }
    let (mut starts, mut used, mut fits, mut i) = (vec![0], 0.0f32, true, 0);
    while i < rows.len() {
        let end = match rows[i] {
            LegendRow::Head(..) => (i + 2).min(rows.len()),
            LegendRow::Heading(_) => block_part(m, i, capacity),
            _ => i + 1,
        };
        let part: f32 = m.heights.get(i..end).unwrap_or_default().iter().copied().sum();
        if used > 0.0 && used + part > limit && starts.len() < columns {
            starts.push(i);
            used = 0.0;
        }
        used += part;
        fits &= used <= limit;
        i = end;
    }
    (starts, fits)
}

/// Where the rows `m` that go into a column together from the heading at `i` end (#5196): its whole
/// block when that is no taller than a column holds, `capacity`; else the heading with the first
/// entry under it (a layer's name with the row under that), the rest flowing on as rows do.
fn block_part(m: Measured, i: usize, capacity: f32) -> usize {
    let rows = m.rows;
    let block_end = rows.iter().skip(i + 1).position(|row| matches!(row, LegendRow::Heading(_))).map_or(rows.len(), |k| i + 1 + k);
    if m.heights.get(i..block_end).unwrap_or_default().iter().sum::<f32>() <= capacity {
        return block_end;
    }
    let first = if matches!(rows.get(i + 1), Some(LegendRow::Head(..))) { i + 3 } else { i + 2 };
    first.min(block_end)
}

/// Whether a legend's rows say where their columns start.
fn broken(rows: &[LegendRow]) -> bool {
    rows.iter().any(|row| matches!(row, LegendRow::Break | LegendRow::OneRow))
}

/// The rows `m` laid into at most `columns` columns as evenly as they go: where each starts
/// ([`flow`]), and the height of the tallest, in points. A heading's block no taller than a column
/// holds, `capacity` points (the room, or without one [`f32::INFINITY`]), stays whole (#5196).
pub(super) fn balanced(m: Measured, columns: usize, capacity: f32) -> (Vec<usize>, f32) {
    let total: f32 = m.heights.iter().copied().sum();
    let (mut low, mut high) = (total / columns as f32, total);
    for _ in 0..24 {
        let middle = (low + high) / 2.0;
        if flow(m, columns, middle, capacity).1 {
            high = middle;
        } else {
            low = middle;
        }
    }
    let starts = flow(m, columns, high, capacity).0;
    let tallest = m.parts(&starts).map(|part| part.heights.iter().copied().sum()).fold(0.0f32, f32::max);
    (starts, tallest)
}

/// The rows of each column, from where they start.
#[cfg(test)]
pub(super) fn column_parts<'r, 'a>(rows: &'r [LegendRow<'a>], starts: &'r [usize]) -> impl Iterator<Item = &'r [LegendRow<'a>]> {
    column_ranges(starts, rows.len()).map(|range| rows.get(range).unwrap_or_default())
}

/// Where each column's rows run, from where they start, the last to the `len`th row.
fn column_ranges(starts: &[usize], len: usize) -> impl Iterator<Item = std::ops::Range<usize>> {
    starts.iter().enumerate().map(move |(k, &start)| start..starts.get(k + 1).copied().unwrap_or(len))
}

/// The widest of a column's rows `m`, in points.
pub(super) fn widest(m: Measured) -> f32 {
    let column = m.swatches();
    m.rows.iter().zip(m.texts).map(|(row, &text)| row.width(column, m.size, text, m.flush)).fold(0.0, f32::max)
}

/// The stacked strokes a legend's class row draws: its class's own, else its layer's, as
/// [`rustgis_map::Layer::strokes`] finds them for a feature.
pub(super) fn row_strokes<'a>(l: &'a rustgis_map::Layer, en: &'a LegendEntry) -> &'a [rustgis_map::LineStroke] {
    if en.strokes.is_empty() { &l.line_strokes } else { &en.strokes }
}

/// The stacked fills a legend's class row draws: its class's own, else its layer's, as
/// [`rustgis_map::Layer::fills`] finds them for a feature.
pub(super) fn row_fills<'a>(l: &'a rustgis_map::Layer, en: &'a LegendEntry) -> &'a [rustgis_map::fills::FillLayer] {
    if en.fills.is_empty() { &l.fill_layers } else { &en.fills }
}

/// The width of a legend's column of swatches beside point symbols `sides` points across
/// ([`LegendRow::symbol_side`]) in a legend `size` times the default, in points: it grows to hold
/// the widest point symbol, so the labels line up.
pub(super) fn swatch_column(sides: impl IntoIterator<Item = f32>, (patch, size): (Patch, f32)) -> f32 {
    sides.into_iter().fold(patch.width * size, f32::max)
}

/// A legend picture's size in points (a pixel a point).
pub(super) fn picture_size(p: &rustgis_tiles::cache::Payload) -> (f32, f32) {
    match p {
        rustgis_tiles::cache::Payload::Image(pm) => (pm.width() as f32, pm.height() as f32),
        _ => (0.0, 0.0),
    }
}

/// Whether a legend lists a WMS or WMTS layer: drawn, and with a legend.
pub fn tile_listed(t: &rustgis_map::TileLayer) -> bool {
    listed_as(t, t.visible)
}

/// [`tile_listed`] in a frame that shows the layer, or doesn't.
fn listed_as(t: &rustgis_map::TileLayer, shown: bool) -> bool {
    shown && t.draws_if_shown() && t.opacity > 0.0 && !t.legends.is_empty()
}

thread_local! {
    /// Whether [`held_pictures`] runs on this thread.
    static HELD_PICTURES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// `f`, in which a legend lists the service pictures already held and asks for none: for a check of
/// a legend by a command that says nothing of connecting. One not held counts as on its way.
pub fn held_pictures<T>(f: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            HELD_PICTURES.set(self.0);
        }
    }
    let _restore = Restore(HELD_PICTURES.replace(true));
    f()
}

/// A WMS or WMTS layer's legend picture for the map at 1:`scale`, as the Layers pane shows it:
/// the first of its legends there that is a picture. `None` while the one to show is still on
/// its way (`pending` then set), or when none can be shown. The addresses come from a service or
/// a project, so they are checked as the layer's own are.
pub(super) fn tile_legend(
    t: &rustgis_map::TileLayer,
    scale: f64,
    pending: &mut bool,
) -> Option<std::sync::Arc<rustgis_tiles::cache::Payload>> {
    use rustgis_tiles::cache::{self, Payload, State, Want};
    for l in rustgis_data::ogc::legends_at(&t.legends, scale) {
        if rustgis_tiles::address::check(&l.url, Some(&t.url)).is_err() {
            continue;
        }
        let state = if HELD_PICTURES.get() {
            cache::peek(&l.url).map_or_else(|| cache::peek_failure(&l.url).map_or(State::Pending, State::Failed), State::Ready)
        } else {
            cache::get(&l.url, Want::Image)
        };
        match state {
            // No larger than the Layers pane shows one.
            State::Ready(p) if matches!(&*p, Payload::Image(pm) if pm.width() <= MAX_LEGEND_SIDE && pm.height() <= MAX_LEGEND_SIDE) => {
                return Some(p);
            }
            State::Pending => {
                *pending = true;
                return None;
            }
            // The next, if there is one.
            _ => {}
        }
    }
    None
}

/// Whether a legend picture `map`'s WMS and WMTS layers show at 1:`scale` is still on its way
/// (asking for those not yet asked for); those `exclude` names aren't listed, so aren't waited for.
pub fn tile_legends_pending(map: &Map, scale: f64, exclude: &[String]) -> bool {
    pictures_pending(map.tiles.iter().map(|t| (t, t.visible)), scale, exclude)
}

/// [`tile_legends_pending`] of these layers, each with whether the frame shows it.
fn pictures_pending<'a>(tiles: impl IntoIterator<Item = (&'a rustgis_map::TileLayer, bool)>, scale: f64, exclude: &[String]) -> bool {
    let mut pending = false;
    let listed =
        |(t, shown): &(&rustgis_map::TileLayer, bool)| listed_as(t, *shown) && !exclude.iter().any(|n| n.eq_ignore_ascii_case(&t.name));
    for (t, _) in tiles.into_iter().filter(listed) {
        let _ = tile_legend(t, scale, &mut pending);
    }
    pending
}

/// Whether an element's box, as it is turned, lies at least partly on `layout`'s page. A legend's
/// wait for its pictures and the redraw gate ([`legends_pending`]) share this one test, in
/// millimetres, so no drawing resolution can make them disagree about a legend at the page's edge.
pub(super) fn on_page(layout: &Layout, e: &rustgis_map::layout::Element) -> bool {
    meets(e, [0.0, 0.0, layout.width, layout.height], 0.0)
}

/// Whether a legend on the page `layout` lists a WMS or WMTS layer whose legend picture is still
/// on its way, at its frame's scale. The interactive page is drawn again once it lands. A legend
/// wholly off the page shows none of its pictures, so it is not waited for.
pub fn legends_pending(layout: &Layout, maps: &[Map]) -> bool {
    // Where the page draws each legend (#3925).
    let layout = &*super::anchored_page(layout, maps);
    layout.elements.iter().filter(|e| e.visible && on_page(layout, e)).any(|e| {
        let ElementKind::Legend { frame, exclude, .. } = &e.kind else { return false };
        let Some(ElementKind::MapFrame { center, scale, bearing, pitch, .. }) = layout.element(*frame).map(|f| &f.kind) else {
            return false;
        };
        let Some((m, tiles)) = layout.frame_tiles(maps, *frame) else { return false };
        let cam = frame_camera(m, *center, *scale, *bearing, *pitch);
        pictures_pending(tiles, m.ground_res_at(&cam) / rustgis_geom::PIXEL_M, exclude)
    })
}

/// Refuses an export stopped during a legend wait, or that drew a legend whose picture was still
/// on its way: it stays refused if the picture lands afterwards, as the file would still lack it.
/// The browser cannot wait; it asks the caller to export again once the pictures land.
pub(crate) fn finish_legends() -> Result<(), String> {
    rustgis_data::progress::check().map_err(|e| e.to_string())?;
    if crate::cancel::requested() {
        return Err(rustgis_data::DataError::Cancelled.to_string());
    }
    if LEGEND_MISSING.get() {
        return Err(
            "legend pictures were still on their way when the export stopped waiting for them; export again once they arrive".into()
        );
    }
    Ok(())
}

/// How long an export waits, natively, for all the legend pictures it shows.
pub(super) const LEGEND_WAIT: web_time::Duration = web_time::Duration::from_secs(30);

thread_local! {
    /// While an export draws on this thread: `Some`, holding the deadline for its legend pictures
    /// once its first legend has waited. Every page, element and fallback picture of that export
    /// shares it.
    pub(super) static LEGEND_BUDGET: std::cell::Cell<Option<Option<web_time::Instant>>> = const { std::cell::Cell::new(None) };
    /// Whether a legend of the export drawing on this thread was drawn without a picture.
    pub(super) static LEGEND_MISSING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// A shorter [`LEGEND_WAIT`] for a test to reach.
    #[cfg(test)]
    pub(super) static TEST_LEGEND_WAIT: std::cell::Cell<Option<web_time::Duration>> = const { std::cell::Cell::new(None) };
}

/// Ends the budget [`legend_budget`] opened when dropped, even by a panic.
pub(crate) struct LegendBudget(bool);

impl Drop for LegendBudget {
    fn drop(&mut self) {
        if self.0 {
            LEGEND_BUDGET.set(None);
            LEGEND_MISSING.set(false);
        }
    }
}

/// Opens one legend-wait budget for the export drawing on this thread, unless one is open (an
/// export of several pages or elements, each drawn through its own call, shares it).
pub(crate) fn legend_budget() -> LegendBudget {
    let opened = LEGEND_BUDGET.get().is_none();
    if opened {
        LEGEND_BUDGET.set(Some(None));
        LEGEND_MISSING.set(false);
    }
    LegendBudget(opened)
}

/// What a row a legend left out belongs to: a layer (a WMS or WMTS one too), by its own name, or a
/// heading (#5196), by its text. A heading and a layer of one text are counted apart (#5680).
#[derive(Clone, Debug, PartialEq)]
pub enum LeftOutOf {
    /// Empty for a layer without a name.
    Layer(String),
    Heading(String),
}

/// A legend the page drew wider or taller than the room its title leaves in its box
/// ([`unfitted_legends`]): the columns its rows were drawn in, as set or as its fit
/// ([`fit_legend_patched`]) left them, and what they lost.
#[derive(Clone, Debug, PartialEq)]
pub struct UnfittedLegend {
    /// The legend element's id.
    pub id: u32,
    /// The legend element's name, as the layout holds it.
    pub name: String,
    pub fit: LegendFit,
    /// The columns its rows were drawn in.
    pub columns: usize,
    pub too_wide: bool,
    pub too_tall: bool,
    /// The rows its drawing left out, counted by the layer or heading each belongs to, in the
    /// order first met ([`Fitted::left_out`]); empty unless `too_tall`.
    pub left_out: Vec<(LeftOutOf, usize)>,
}

thread_local! {
    /// While [`unfitted_legends`] runs on this thread: the legends drawn that don't fit, each
    /// element once for each way it didn't.
    static UNFITTED: std::cell::RefCell<Option<Vec<UnfittedLegend>>> = const { std::cell::RefCell::new(None) };
}

/// Ends the list [`unfitted_legends`] opened when dropped, even by a panic.
struct UnfittedList(bool);

impl Drop for UnfittedList {
    fn drop(&mut self) {
        if self.0 {
            UNFITTED.set(None);
        }
    }
}

/// `f`, and the legends that the pages it drew on this thread drew wider or taller than their
/// boxes, each element once for each way it was (too wide, too tall or both: a map series draws a
/// legend a page, and it can fail differently on two), the first time it was, with the columns of
/// that page: what an export says of them, as setting the legend said it, since one can stop
/// fitting after it is set (a layer added to its map, its frame's scale changed, a legend picture
/// arrived). A call inside another lists nothing and leaves its legends to the outer one.
pub fn unfitted_legends<T>(f: impl FnOnce() -> T) -> (T, Vec<UnfittedLegend>) {
    let opened = UNFITTED.with_borrow_mut(|u| {
        let none = u.is_none();
        if none {
            *u = Some(Vec::new());
        }
        none
    });
    let _list = UnfittedList(opened);
    let out = f();
    let listed = if opened { UNFITTED.with_borrow_mut(Option::take).unwrap_or_default() } else { Vec::new() };
    (out, listed)
}

/// Lists the legend `id` named `name` under `fit`, drawn as `fitted`, while [`unfitted_legends`]
/// runs.
pub(super) fn unfitted((id, name): (u32, &str), fit: LegendFit, fitted: &Fitted) {
    UNFITTED.with_borrow_mut(|u| {
        if let Some(listed) = u
            && !listed.iter().any(|l| (l.id, l.too_wide, l.too_tall) == (id, fitted.too_wide, fitted.too_tall))
        {
            listed.push(UnfittedLegend {
                id,
                name: name.to_string(),
                fit: fit.kept(),
                columns: fitted.columns,
                too_wide: fitted.too_wide,
                too_tall: fitted.too_tall,
                left_out: fitted.left_out.clone(),
            });
        }
    });
}

/// When the open budget's legend wait ends, started by the first legend that waits.
pub(super) fn legend_deadline() -> web_time::Instant {
    #[cfg(test)]
    let wait = TEST_LEGEND_WAIT.get().unwrap_or(LEGEND_WAIT);
    #[cfg(not(test))]
    let wait = LEGEND_WAIT;
    let fresh = web_time::Instant::now() + wait;
    match LEGEND_BUDGET.get() {
        Some(Some(deadline)) => deadline,
        Some(None) => {
            LEGEND_BUDGET.set(Some(Some(fresh)));
            fresh
        }
        None => fresh,
    }
}

/// Waits (natively, until `deadline`) for the legend pictures a legend of `map` at 1:`scale`
/// shows, as a frame waits for its tiles: a page needs them all. Only for those: not for the
/// cache's other fetches, nor for a layer the legend leaves out (`exclude`). `None` when the
/// run was cancelled meanwhile.
pub(super) fn wait_for_tile_legends(map: &Map, scale: f64, exclude: &[String], deadline: web_time::Instant) -> Option<()> {
    // In the browser, which can't wait, the page draws what has arrived.
    while cfg!(not(target_arch = "wasm32")) && web_time::Instant::now() < deadline && tile_legends_pending(map, scale, exclude) {
        if crate::cancel::requested() || rustgis_data::progress::check().is_err() {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    Some(())
}

/// The widest and tallest legend picture shown, in pixels, as in the Layers pane, and the largest
/// side of a legend's point symbol, in points.
pub(super) const MAX_LEGEND_SIDE: u32 = 2048;

/// The outline of a raster class's swatch in a legend, as the Layers pane draws one around it.
pub(super) const RASTER_SWATCH_EDGE: Rgba = Rgba::rgb(0x80, 0x80, 0x80);
/// A legend row's height, in points.
pub(super) const LEGEND_ROW: f32 = 15.0;
/// A legend's title, layers' names and classes' labels, in points, at its default text size; the
/// room its title takes, in rows; and how far a class's swatch and a name's or label's text sit
/// in, in points. Measuring and drawing a legend both take them, times its size ([`legend_size`]).
pub(super) const LEGEND_TITLE_PT: f32 = 12.0;
pub(super) const LEGEND_NAME_PT: f32 = 9.0;
pub(super) const LEGEND_LABEL_PT: f32 = 8.5;
/// A heading's text (#5196), between a layer's name and the title, as the title is bold.
pub(super) const LEGEND_HEADING_PT: f32 = 10.5;
pub(super) const LEGEND_TITLE_ROWS: f32 = 1.3;
pub(super) const LEGEND_INDENT: f32 = 6.0;
pub(super) const LEGEND_LABEL_INDENT: f32 = 12.0;

/// How far a class's swatch and its label's text sit in from a column's left edge, in points at
/// the default size: in under its layer's name, or `flush` (no name shown over it) as a
/// one-symbol layer's row is (#3749). Measuring and drawing a legend both take them.
pub(super) fn class_indents(flush: bool) -> (f32, f32) {
    if flush { (0.0, LEGEND_INDENT) } else { (LEGEND_INDENT, LEGEND_LABEL_INDENT) }
}
/// A line or polygon patch's width, in points at the default text size: what a legend draws it at
/// unless it is given another ([`Patch`]). Its height is [`LEGEND_PATCH_HEIGHT`].
pub(super) const LEGEND_SWATCH: f32 = rustgis_map::layout::LEGEND_PATCH_WIDTH_PT as f32;
pub(super) const LEGEND_PATCH_HEIGHT: f32 = rustgis_map::layout::LEGEND_PATCH_HEIGHT_PT as f32;

/// How wide and how tall a legend draws the patch of a line or polygon row, in points at its
/// default text size (#3559): [`LEGEND_SWATCH`] and [`LEGEND_PATCH_HEIGHT`] unless set, which they
/// have always been. A legend of another text size draws them in proportion ([`legend_size`]). With
/// them goes what else sizes its rows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Patch {
    pub(super) width: f32,
    pub(super) height: f32,
    /// The shape of a polygon, raster class or geometry-less row's (#3835).
    pub(super) shape: rustgis_map::layout::LegendPatchShape,
    /// How a line row's is drawn (#3736).
    pub(super) line: rustgis_map::layout::LegendLinePatch,
    /// How large the legend's point symbols are drawn and how far apart its rows are (#3736).
    pub(super) scaling: LegendScaling,
    /// What the page shows behind it, which a code in it is read against (#5196).
    pub(super) paper: Rgba,
}

impl Default for Patch {
    fn default() -> Self {
        Patch {
            width: LEGEND_SWATCH,
            height: LEGEND_PATCH_HEIGHT,
            shape: Default::default(),
            line: Default::default(),
            scaling: LegendScaling::USUAL,
            paper: Rgba::rgb(0xFF, 0xFF, 0xFF),
        }
    }
}

impl Patch {
    /// The patch a legend saves `width` and `height` for.
    pub(super) fn new(width: f64, height: f64) -> Self {
        Patch { width: width as f32, height: height as f32, ..Patch::default() }
    }

    /// The height of a line or polygon row, in a legend `size` times the default: its patch and
    /// what a row has always had around one, never less than a row.
    pub(super) fn row(self, size: f32) -> f32 {
        LEGEND_ROW.max(self.height + LEGEND_ROW - LEGEND_PATCH_HEIGHT) * size
    }

    /// The patch's sides in pixels, at `size` times the default and `ppp` pixels a point, its shape
    /// and its line.
    pub(super) fn across(self, size: f32, ppp: f32) -> swatch::PatchSize {
        swatch::PatchSize { width: self.width * size * ppp, height: self.height * size * ppp, shape: self.shape, line: self.line }
    }
}

/// The room between a legend's columns, in points.
pub(super) const LEGEND_COLUMN_GAP: f32 = 10.0;

/// The step a fit that shrinks a legend's text takes it down by, in points.
pub(super) const LEGEND_FIT_STEP_PT: f64 = 0.25;

/// The columns and text size [`fit_legend_patched`] draws a legend's rows at, and whether its rows are
/// still wider or taller than its room there.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Fitted {
    /// 1 to [`MAX_LEGEND_COLUMNS`]; in a legend in one row, one per entry.
    pub(super) columns: usize,
    /// How many times the default its rows are drawn: [`legend_size`] of `text_size`, the very
    /// computation a legend's own size is made by, so a manual legend keeps its size bit for bit.
    pub(super) size: f32,
    /// In points, within [`LAYOUT_TEXT_SIZE`].
    pub(super) text_size: f64,
    /// The row each column starts at as the page draws them ([`drawn_starts`]), which its width
    /// is measured in: the drawing lays its rows out in these.
    starts: Vec<usize>,
    pub(super) too_wide: bool,
    pub(super) too_tall: bool,
    /// The rows the drawing left out, counted by the layer or heading each belongs to, in the
    /// order first met ([`left_out_rows`]); empty unless `too_tall`.
    pub(super) left_out: Vec<(LeftOutOf, usize)>,
}

impl Fitted {
    /// A fit's verdict alone, for a test of what is listed.
    #[cfg(test)]
    pub(super) fn verdict(columns: usize, too_wide: bool, too_tall: bool) -> Fitted {
        Fitted { columns, size: 1.0, text_size: 9.0, starts: vec![0], too_wide, too_tall, left_out: Vec::new() }
    }

    /// Neither wider nor taller than its room.
    pub(super) fn fits(&self) -> bool {
        !self.too_wide && !self.too_tall
    }
}

/// Whether a legend's rows `measured` points across or down, `size` times the default, take more
/// than `room` points by more than a thousandth of a row: a measure that is no number never fits.
#[expect(clippy::neg_cmp_op_on_partial_ord, reason = "a measure that is no number compares as neither, and is to count as not fitting")]
pub(super) fn beyond(measured: f32, room: f32, size: f32) -> bool {
    !(measured <= room + LEGEND_ROW * size * 1e-3)
}

/// The one rule for the columns and text size a legend's `rows` are drawn at in a room of
/// `room_w` × `room_h` points (what its box leaves under its title), from its `columns` and its
/// `text_size` in points, at 1:`scale`. A candidate is measured as the page draws it: its
/// tallest column with its rows as even as they go in that many columns ([`balanced`]), and its
/// width in the columns its rows are then laid in within the room ([`drawn_starts`]), side by side
/// with their gaps ([`across`]); it fits when it is neither wider nor taller than the room by more
/// than a thousandth of a row. Too tall, its columns are filled in turn to the room's height, so
/// its width is that of those columns, not of the even ones. A legend picture wider than the room
/// is measured narrowed to it, as its column draws it ([`RowSizes::narrowed`]), where a manual
/// legend measures it a pixel a point, as it always has.
///
/// - Manual (and a value that is no fit): the columns and size as set.
/// - adjustSize: in the columns set, the size [`largest_fitting`] finds among `text_size` and the
///   sizes a quarter point apart below it down to [`LAYOUT_TEXT_SIZE`]'s least (the largest that
///   fits, as a rule); else that least.
/// - adjustColumns: at `text_size`, the fewest columns from those set up to [`MAX_LEGEND_COLUMNS`]
///   that fit; else the most whose width still fits across (those set when none does), so a fit
///   never adds a column the box hasn't the width for.
/// - adjustColumnsAndSize: the size found the same way at which some of those columns fit, in the
///   fewest that do; else the least size, in the most columns that fit across at it.
///
/// Rows with a [`LegendRow::Break`] among them are in the columns those open in every candidate
/// ([`flow`]), so only the size changes under a fit, and the columns returned are those (#3445).
///
/// A fitted legend is drawn as a manual legend of the columns and size returned, and `too_wide`
/// and `too_tall` say what still doesn't fit there. A room that is no number or below 0 is no room;
/// no rows always fit. At most 11 sizes are tried ([`largest_fitting`]), in at most
/// [`MAX_LEGEND_COLUMNS`] columns each: 66 layouts, whatever is asked. Only rows broken at a width
/// that fit at neither end of the sizes, though short enough at the least, have every size between
/// tried too ([`Trials::between`]): up to the 385 of the list, for the largest text. The rows' point
/// symbols are measured once, and their heights and texts once a size tried ([`Trials`]).
pub(super) fn fit_legend_patched(
    rows: &[LegendRow],
    look: impl Into<Look>,
    (columns, fit): (usize, LegendFit),
    (room_w, room_h): (f32, f32),
    (scale, text_size): (f64, f64),
) -> Fitted {
    fit_measured(rows, &symbol_sides(rows, scale), (columns, fit), (room_w, room_h), (text_size, Look { scale, ..look.into() })).0
}

/// [`fit_legend_patched`] of a legend with the default patch.
#[cfg(test)]
pub(super) fn fit_legend(
    rows: &[LegendRow],
    (columns, fit): (usize, LegendFit),
    (room_w, room_h): (f32, f32),
    (scale, text_size): (f64, f64),
) -> Fitted {
    fit_legend_patched(rows, Patch::default(), (columns, fit), (room_w, room_h), (scale, text_size))
}

/// [`fit_legend_patched`] of `rows` beside their point symbols' `sides` ([`symbol_sides`]), and the rows'
/// measures at the size it picks, which the drawing lays them out by.
fn fit_measured(
    rows: &[LegendRow],
    sides: &[f32],
    (columns, fit): (usize, LegendFit),
    (room_w, room_h): (f32, f32),
    (text_size, look): (f64, Look),
) -> (Fitted, RowSizes) {
    let safe = |v: f32| if v.is_nan() { 0.0 } else { v.max(0.0) };
    let n = legend_columns_in_range(columns);
    let text_size = layout_text_in_range(text_size, LEGEND_TEXT_PT);
    let mut trials = Trials { rows, sides, look, room: (safe(room_w), safe(room_h)), sizes: Vec::new() };
    let fitted = match fit.kept() {
        LegendFit::Manual | LegendFit::Invalid => trials.at(n, text_size),
        LegendFit::AdjustSize => largest_fitting(text_size, |pt| {
            let f = trials.at(n, pt);
            let fits = f.fits();
            (f, fits)
        }),
        LegendFit::AdjustColumns => trials.columns_at(n, text_size).0,
        LegendFit::AdjustColumnsAndSize => largest_fitting(text_size, |pt| trials.columns_at(n, pt)),
    };
    let fitted = match fit.kept() {
        LegendFit::AdjustSize | LegendFit::AdjustColumnsAndSize if look.wrap.is_some() && !fitted.fits() && !fit_cancelled() => {
            trials.between(n, fit.kept(), text_size).unwrap_or(fitted)
        }
        _ => fitted,
    };
    let sizes = trials.take(fitted.size);
    (fitted, sizes)
}

/// Whether the layout view or export running this fit has been cancelled.
fn fit_cancelled() -> bool {
    crate::cancel::requested() || rustgis_data::progress::check().is_err()
}

/// How wide `text` is in `face` at `pt` points, measured in chunks of [`text::MAX_LINE_CHARS`] so
/// a candidate line past a single shaper call's limit isn't under-measured while wrapping.
fn measure_all(text: &str, pt: f32, face: text::Face) -> f64 {
    if text.len() <= text::MAX_LINE_CHARS {
        return f64::from(text::measure_in(text, pt, face));
    }
    let mut rest = text;
    let mut total = 0.0;
    while !rest.is_empty() {
        let end = rest.char_indices().nth(text::MAX_LINE_CHARS).map_or(rest.len(), |(i, _)| i);
        total += f64::from(text::measure_in(&rest[..end], pt, face));
        rest = &rest[end..];
    }
    total
}

/// How many characters the texts under a legend's classes hold for [`Trials::between`] to skip one
/// more size at each step: each size breaks them all again, so the work of a fit stays about that of
/// this many, however long the texts are.
const BETWEEN_TEXT_CHARS: usize = 10_000;

/// `lines` with each longer than a line draws ([`text::MAX_LINE_CHARS`]) in pieces that are drawn
/// whole, parted at a space when it has one.
fn drawn_pieces<'t>(lines: impl Iterator<Item = &'t str>) -> impl Iterator<Item = &'t str> {
    lines.flat_map(|line| {
        let mut rest = Some(line);
        std::iter::from_fn(move || {
            let line = rest.take()?;
            let Some((end, _)) = line.char_indices().nth(text::MAX_LINE_CHARS) else { return Some(line) };
            let (piece, _) = line.split_at(end);
            let at = piece.rfind(' ').filter(|&at| !piece[..at].trim().is_empty()).unwrap_or(end);
            let (piece, after) = line.split_at(at);
            rest = Some(after.trim_start_matches(' ')).filter(|after| !after.is_empty());
            Some(piece)
        })
    })
}

/// What [`fit_measured`] tries a legend's rows at: the rows, their point symbols' sides, the room
/// they have (a number, 0 or more), and their measures at each size tried so far, which every
/// column count tried at that size shares.
struct Trials<'m, 'a> {
    rows: &'m [LegendRow<'a>],
    sides: &'m [f32],
    look: Look,
    room: (f32, f32),
    sizes: Vec<RowSizes>,
}

impl Trials<'_, '_> {
    /// The rows in `columns` columns at `pt` points, measured as the page draws them: as tall as
    /// their even columns ([`balanced`]), as wide as the columns they are laid in within the room
    /// ([`drawn_starts`]).
    fn at(&mut self, columns: usize, pt: f64) -> Fitted {
        let size = legend_size(pt);
        let sizes = self.take(size);
        let m = Measured::new(self.rows, self.sides, &sizes);
        let tallest = balanced(m, columns, self.room.1).1;
        let starts = drawn_starts(m, columns, tallest, self.room.1);
        let width = across(m, &starts);
        self.sizes.push(sizes);
        let listed = !self.rows.is_empty();
        let (too_wide, too_tall) = (listed && beyond(width, self.room.0, size), listed && beyond(tallest, self.room.1, size));
        let columns = if broken(self.rows) { starts.len() } else { columns };
        Fitted { columns, size, text_size: pt, starts, too_wide, too_tall, left_out: Vec::new() }
    }

    /// The rows' measures at `size` times the default as the room draws them
    /// ([`RowSizes::narrowed`]): those made before, else made now.
    fn take(&mut self, size: f32) -> RowSizes {
        match self.sizes.iter().position(|s| s.size.to_bits() == size.to_bits()) {
            Some(k) => self.sizes.swap_remove(k),
            None => RowSizes::of(self.rows, self.sides, size, self.look).narrowed(self.rows, self.room.0),
        }
    }

    /// For rows broken at a width (#3854), whose smaller text can make a row wider, as it puts
    /// more words on a line: when neither `text_size` nor the least size fits (what
    /// [`largest_fitting`] leaves then), the largest of the sizes between them that does, each
    /// tried in turn in `n` columns (or from `n` up under [`LegendFit::AdjustColumnsAndSize`]).
    /// None are tried when no name, nor text under one, is broken at `text_size`, as none is at a
    /// smaller one and rows as they are only narrow with their text; nor when the rows are too tall
    /// at the least size in the most columns the fit may use, since a smaller text is never taller
    /// (both but for a name past the lines a text draws). Fewer are tried the more the texts hold
    /// ([`BETWEEN_TEXT_CHARS`]), and no more once the drawing is out of date.
    fn between(&mut self, n: usize, fit: LegendFit, text_size: f64) -> Option<Fitted> {
        let start = self.take(legend_size(text_size));
        let breaks = start.lines.iter().any(|lines| !lines.is_empty())
            || self.rows.iter().zip(&start.paragraphs).any(|(row, lines)| row.breaks_paragraph(lines, self.look));
        self.sizes.push(start);
        if !breaks {
            return None;
        }
        let least = *LAYOUT_TEXT_SIZE.start();
        let grows = fit == LegendFit::AdjustColumnsAndSize;
        let most = if grows && !broken(self.rows) { MAX_LEGEND_COLUMNS } else { n };
        if self.at(most, least).too_tall {
            return None;
        }
        let held: usize = self.rows.iter().filter_map(LegendRow::paragraph).map(|t| t.chars().count()).sum();
        let stride = u32::try_from(1 + held / BETWEEN_TEXT_CHARS).unwrap_or(u32::MAX);
        let mut step = 1_u32;
        loop {
            if fit_cancelled() {
                return None;
            }
            let pt = text_size - LEGEND_FIT_STEP_PT * f64::from(step);
            if pt <= least {
                return None;
            }
            let (fitted, fits) = if grows {
                self.columns_at(n, pt)
            } else {
                let fitted = self.at(n, pt);
                let fits = fitted.fits();
                (fitted, fits)
            };
            if fits {
                return Some(fitted);
            }
            // A size that doesn't fit is not drawn: its measures go, however many are tried.
            self.sizes.clear();
            step = step.saturating_add(stride);
        }
    }

    /// From `n` columns up at `pt` points: the fewest that fit, else the most that fit across,
    /// else `n`; and whether it fits.
    fn columns_at(&mut self, n: usize, pt: f64) -> (Fitted, bool) {
        let first = self.at(n, pt);
        // Broken into columns, the breaks set them: no other count is tried.
        if first.fits() || broken(self.rows) {
            let fits = first.fits();
            return (first, fits);
        }
        // The most beyond `n` that fit across; `n` itself when none does, whether or not it does.
        let mut across = None;
        for c in n + 1..=MAX_LEGEND_COLUMNS {
            let f = self.at(c, pt);
            if f.fits() {
                return (f, true);
            }
            if !f.too_wide {
                across = Some(f);
            }
        }
        (across.unwrap_or(first), false)
    }
}

/// Of `text_size` and the sizes a step ([`LEGEND_FIT_STEP_PT`]) apart below it down to
/// [`LAYOUT_TEXT_SIZE`]'s least (that least the last, where the steps skip it), one that `try_at`
/// says fits, found by halving the list, else the least. That is the largest that fits when a
/// smaller text fits wherever a larger one does, which holds but for a row moved to another column
/// by a rounding; then it can be a smaller size that fits, never one that doesn't. The list holds
/// at most 385 sizes, `text_size` being in range, so `try_at` is asked at most 11 times here, where
/// trying each size in turn would ask up to 385. Each answer is one `try_at` measured, so a size
/// called fitting fits. Stops early when the drawing is cancelled.
fn largest_fitting(text_size: f64, mut try_at: impl FnMut(f64) -> (Fitted, bool)) -> Fitted {
    let least = *LAYOUT_TEXT_SIZE.start();
    let most_steps = ((*LAYOUT_TEXT_SIZE.end() - least) / LEGEND_FIT_STEP_PT).ceil();
    let first = try_at(text_size);
    let steps = ((text_size - least) / LEGEND_FIT_STEP_PT).ceil().clamp(0.0, most_steps) as usize;
    if first.1 || steps == 0 || fit_cancelled() {
        return first.0;
    }
    let (last, last_fits) = try_at(least);
    // The size `low` steps down doesn't fit; `high` steps down, the best so far, does.
    let (mut low, mut high, mut best) = (0, steps, last);
    if last_fits {
        while high - low > 1 && !fit_cancelled() {
            let middle = low + (high - low) / 2;
            let (f, fits) = try_at((text_size - LEGEND_FIT_STEP_PT * middle as f64).max(least));
            if fits {
                (high, best) = (middle, f);
            } else {
                low = middle;
            }
        }
    }
    best
}

/// The rows `dropped` (indices into `rows`) a legend too tall for its box left undrawn, counted by
/// the layer or heading each belongs to, in the order first met. The column breaks and underlines,
/// which take no room, and the empty name [`in_one_row`] lays count under none.
pub(super) fn left_out_rows<'a>(rows: &[LegendRow<'a>], dropped: &[usize]) -> Vec<(LeftOutOf, usize)> {
    let mut out: Vec<(LeftOutOf, usize)> = Vec::new();
    for &i in dropped {
        let Some(row) = rows.get(i) else { continue };
        // A head counts under the layer's own name, not the label or count it shows.
        let (heading, name) = match row {
            LegendRow::Break | LegendRow::OneRow | LegendRow::Under | LegendRow::Head(_, None) => continue,
            LegendRow::Plain(l, ..) | LegendRow::Class(l, ..) | LegendRow::Sizes(l, ..) | LegendRow::Bar(l, ..) => (false, l.name.as_str()),
            LegendRow::Head(_, Some(owner)) | LegendRow::Picture(_, owner) => (false, *owner),
            LegendRow::Heading(text) => (true, text.as_ref()),
        };
        let same = |of: &LeftOutOf| match of {
            LeftOutOf::Layer(n) => !heading && n == name,
            LeftOutOf::Heading(n) => heading && n == name,
        };
        // A layer's rows are contiguous in `rows`, so the group just counted is almost always
        // the match; only a change of layer scans the groups.
        if let Some((_, c)) = out.last_mut().filter(|(of, _)| same(of)) {
            *c += 1;
        } else if let Some((_, c)) = out.iter_mut().find(|(of, _)| same(of)) {
            *c += 1;
        } else {
            let of = if heading { LeftOutOf::Heading(name.to_string()) } else { LeftOutOf::Layer(name.to_string()) };
            out.push((of, 1));
        }
    }
    out
}

/// The row each column of the rows `m` in `columns` columns starts at as the page draws them: as
/// even as they go when that is no taller than `room_h` points, the `tallest` of those even columns
/// ([`balanced`]); else each filled in turn to `room_h`, the last rows left out ([`flow`]).
pub(super) fn drawn_starts(m: Measured, columns: usize, tallest: f32, room_h: f32) -> Vec<usize> {
    flow(m, columns, tallest.min(room_h), room_h).0
}

/// How wide the rows `m` are in the columns starting at `starts`, side by side with their gaps, in
/// points: the widest of each column ([`widest`]).
pub(super) fn across(m: Measured, starts: &[usize]) -> f32 {
    column_widths(m, starts).iter().sum::<f32>() + LEGEND_COLUMN_GAP * m.size * starts.len().saturating_sub(1) as f32
}

/// How wide each of the columns of the rows `m` starting at `starts` is, in points, which the
/// fit measures and the drawing lays them out by.
pub(super) fn column_widths(m: Measured, starts: &[usize]) -> Vec<f32> {
    let parts: Vec<Measured> = m.parts(starts).collect();
    let mut widths: Vec<f32> = parts.iter().map(|&part| widest(part)).collect();
    let goes_on = |part: &Measured| part.rows.iter().any(|row| matches!(row, LegendRow::Under));
    // A name over several columns ([`in_one_row`]) has the room of all of them: its own column is as
    // wide as what is under it, and the last takes what the name is wider than them together.
    let mut first = 0;
    while let Some(part) = parts.get(first) {
        let end = first + 1 + parts.iter().skip(first + 1).take_while(|part| goes_on(part)).count();
        if end > first + 1 {
            let column = part.swatches();
            let (mut name, mut under) = (0.0f32, 0.0f32);
            for (row, &text) in part.rows.iter().zip(part.texts) {
                let width = row.width(column, part.size, text, part.flush);
                let most = if matches!(row, LegendRow::Head(..)) { &mut name } else { &mut under };
                *most = most.max(width);
            }
            if let Some(width) = widths.get_mut(first) {
                *width = under;
            }
            let gaps = LEGEND_COLUMN_GAP * m.size * (end - first - 1) as f32;
            let together = widths.get(first..end).unwrap_or_default().iter().sum::<f32>() + gaps;
            if let Some(last) = widths.get_mut(end - 1) {
                *last += (name - together).max(0.0);
            }
        }
        first = end;
    }
    widths
}

/// [`measure_within`] without a box: a heading's block is never split.
#[cfg(test)]
pub(super) fn measure(m: Measured, columns: usize) -> (f32, f32) {
    measure_within(m, columns, f32::INFINITY)
}

/// A legend's rows `m` laid into at most `columns` columns as evenly as they go ([`balanced`]): how
/// wide they are side by side with their gaps, and how tall the tallest, in points. In a box
/// `capacity` points high, a heading's block no taller than that stays whole and one taller is
/// split, as the drawing lays them (#5196).
fn measure_within(m: Measured, columns: usize, capacity: f32) -> (f32, f32) {
    #[cfg(test)]
    tests::LAYOUTS_MEASURED.with_borrow_mut(|n| {
        if let Some(n) = n {
            n.push(columns);
        }
    });
    let (starts, height) = balanced(m, columns, capacity);
    (across(m, &starts), height)
}

/// Every class of a layer, whatever a frame draws of it: a classified raster's (#1679), or its
/// renderer's with the sizes of its points after them.
fn every_class(l: &rustgis_map::Layer) -> Vec<LegendEntry> {
    if l.is_raster() { raster_classes(l, true).unwrap_or_default() } else { l.with_size_legend(l.renderer.legend()) }
}

/// The labels of every class row a legend can list for a layer, those a legend can give its own
/// text to (#3187): its classes, its missing-value row (drawn only under `show_no_data`) and its
/// diagram's categories. Empty for a layer with none of these, whose row bears its name.
pub fn class_row_labels(l: &rustgis_map::Layer) -> Vec<String> {
    // A heat map or bins are listed by their colour bar, which has no classes.
    if ColourBar::of(l).is_some() { Vec::new() } else { class_row_labels_of_points(l, false, true) }
}

/// [`class_row_labels`] of a layer whose points are drawn, also where the colour bar of a heat map or bins
/// takes the place of these rows now: those a legend with these two settings lists.
pub fn class_row_labels_of_points(l: &rustgis_map::Layer, hide_other: bool, show_no_data: bool) -> Vec<String> {
    if !legend_lists(l) {
        return Vec::new();
    }
    let mut entries = if l.is_raster() { every_class(l) } else { l.with_points_size_legend(l.renderer.legend()) };
    if hide_other {
        entries.retain(|e| !e.fallback);
    }
    if show_no_data {
        entries.extend(l.renderer.no_data_legend(&l.dataset, None));
    }
    if let Some(d) = &l.diagram {
        entries.extend(d.legend(l.geometry_type()));
    }
    entries.into_iter().map(|e| e.label).collect()
}

/// The symbols of a layer's class rows (its classes, size-by rows, classified raster classes and
/// diagram categories, without its missing-value row), in the same order as [`class_row_labels`],
/// for the Format pane's patch colour buttons (#3735): a line's in the colour and width its
/// strokes show ([`swatch::line_symbol`]).
pub fn class_row_symbols(l: &rustgis_map::Layer) -> Vec<(String, rustgis_map::Symbol)> {
    // A heat map or bins are listed by their colour bar, which has no classes.
    if !legend_lists(l) || ColourBar::of(l).is_some() {
        return Vec::new();
    }
    let mut entries = every_class(l);
    if let Some(d) = &l.diagram {
        entries.extend(d.legend(l.geometry_type()));
    }
    let line = l.geometry_type() == GeometryType::Polyline;
    let row = |e: LegendEntry| {
        let symbol = if line { swatch::line_symbol(l, &e.symbol, row_strokes(l, &e)).unwrap_or(e.symbol) } else { e.symbol };
        (e.label, symbol)
    };
    entries.into_iter().map(row).collect()
}

/// The symbol of the row of a layer drawn in one, as [`class_row_symbols`] gives a class's.
pub fn layer_row_symbol(l: &rustgis_map::Layer) -> rustgis_map::Symbol {
    let s = l.renderer.symbol_for(&l.dataset, 0);
    if l.geometry_type() == GeometryType::Polyline { swatch::line_symbol(l, &s, &l.line_strokes).unwrap_or(s) } else { s }
}

/// [`legend_rows_headed`] under no headings, its rows alone.
#[cfg(test)]
pub(super) fn legend_rows<'a>(map: &'a Map, drawn: Option<&[(u32, Vec<LegendEntry>)]>, opts: &LegendOptions<'a>) -> Vec<LegendRow<'a>> {
    legend_rows_missing(map, drawn, opts).0
}

/// [`legend_rows_headed`] under no headings, its rows and whether a picture was on its way.
#[cfg(test)]
pub(super) fn legend_rows_missing<'a>(
    map: &'a Map,
    drawn: Option<&[(u32, Vec<LegendEntry>)]>,
    opts: &LegendOptions<'a>,
) -> (Vec<LegendRow<'a>>, bool) {
    let (rows, missing, _) = legend_rows_headed(map, drawn, opts, (&[], None));
    (rows, missing)
}

/// The rows of the legend of a frame's map. With `drawn` (from [`shown_legends`]) it shows what the
/// frame draws: only the layers listed there, with their classes. Without, every class of every
/// visible layer. `opts` leaves out `<all other values>`, the classes it hides and the layers it
/// names, either way, and without `names` the name over a layer's classes or its legend picture: a
/// layer drawn in one symbol keeps its row, whose name labels its swatch, and a heat map or bins the
/// name over their colour bar. With whether a WMS or
/// WMTS legend picture was still on its way when the lookup that makes its rows was made (the row
/// is then left out).
///
/// Under `headings` (#5196): what no heading names first, as the map orders it, then each heading
/// over its block, those of no row left out; in a block, its rows in the map's order, a layer's
/// name over its classes in each block that has some. Headings lay out the columns themselves: a
/// legend with any has no column breaks and no single row. With what the headings name that no row
/// under them shows, each as `"<heading>": layer '<name>'` or `"<heading>": class '<label>' of
/// '<layer>'`.
///
/// Under `details` (#5196), a class's row bears its title in place of its label, its code, and its
/// text under them.
pub(super) fn legend_rows_headed<'a>(
    map: &'a Map,
    drawn: Option<&[(u32, Vec<LegendEntry>)]>,
    opts: &LegendOptions<'a>,
    (headings, details): (&'a [LegendHeading], Option<&'a ClassDetails>),
) -> (Vec<LegendRow<'a>>, bool, Vec<String>) {
    let mut blocks = Blocks { headings, ..Blocks::default() };
    let mut missing = false;
    let excluded = |name: &str| opts.exclude.iter().any(|n| n.eq_ignore_ascii_case(name));
    let mut rows = Vec::new();
    // Where each item's rows start, and the name among `column_breaks` it bears (#3445).
    let mut items = Vec::new();
    // In the order the map draws them and the Layers pane lists them, top first; those the legend
    // orders (#3279) come before the others, in its order. The sort is stable, so layers sharing a
    // name keep the map's.
    let mut stack = map.stack();
    if !opts.layer_order.is_empty() {
        stack.sort_by_cached_key(|item| {
            let name = match *item {
                rustgis_map::Drawn::Layer(i) => map.layers.get(i).map(|l| &l.name),
                rustgis_map::Drawn::Tile(i) => map.tiles.get(i).map(|t| &t.name),
            };
            name.map_or(usize::MAX, |n| legend_place(opts.layer_order, n))
        });
    }
    for item in stack {
        let name = match item {
            rustgis_map::Drawn::Layer(i) => map.layers.get(i).map(|l| &l.name),
            rustgis_map::Drawn::Tile(i) => map.tiles.get(i).map(|t| &t.name),
        };
        let breaks_at = name.and_then(|n| opts.column_breaks.iter().position(|b| b.eq_ignore_ascii_case(n)));
        items.push((rows.len(), breaks_at));
        blocks.next_item(&rows, name.map_or("", String::as_str));
        let l = match item {
            rustgis_map::Drawn::Layer(i) => match map.layers.get(i) {
                Some(l) => l,
                None => continue,
            },
            // A WMS or WMTS layer's legend is its service's picture, whatever the frame draws of it.
            rustgis_map::Drawn::Tile(i) => {
                if let Some(t) = map.tiles.get(i).filter(|t| tile_listed(t) && !excluded(&t.name))
                    && let Some(p) = tile_legend(t, opts.scale, &mut missing)
                {
                    if opts.names {
                        rows.push(LegendRow::Head(opts.shown(&t.name).into(), Some(t.name.as_str())));
                    }
                    rows.push(LegendRow::Picture(p, t.name.as_str()));
                }
                continue;
            }
        };
        if !(map.shows(l) && legend_lists(l) && !excluded(&l.name)) {
            continue;
        }
        // What the frame draws of it, where the legend lists only that.
        let listed = drawn.and_then(|d| d.iter().find(|(id, _)| *id == l.id)).map(|(_, entries)| entries);
        // Whether its classes the frame draws were read from all its rows: a layer held whole, or
        // read whole by chunks. A layer read in place otherwise has its view's alone.
        let all_read = !l.dataset.windowed || l.source.as_ref().and_then(|s| s.chunk_source()).is_some();
        // Counted on the page's read of its frame (#4495).
        let framed = opts.counts.is_some_and(|c| c.framed);
        let streamed = opts.counts.and_then(|c| c.streamed.iter().find(|(id, _)| *id == l.id));
        // A layer the frame draws nothing of is left out; a streamed layer counted from its whole
        // source only where the frame's read covers all its rows, as a page's does.
        if drawn.is_some() && listed.is_none() && (streamed.is_none() || (framed && all_read)) {
            continue;
        }
        // A streamed layer read whole for its numbers counts what the whole source gives.
        let (mut entries, total) = if let Some((_, shown)) = streamed {
            let Some((entries, total)) = shown else { continue };
            (entries.clone(), Some(*total))
        } else {
            // Counted from the features themselves, so only a vector layer holding all of them: a
            // streamed one holds the view's (#3237).
            let counted = opts
                .counts
                .filter(|_| !l.is_raster() && !l.dataset.windowed)
                .map(|c| l.counted_legend(opts.scale, c.env, listed.is_none(), opts.show_no_data));
            match counted {
                Some((entries, total)) => (entries, Some(total)),
                None => {
                    let mut entries = listed.map_or_else(|| every_class(l), Clone::clone);
                    if listed.is_none() && opts.show_no_data {
                        entries.extend(l.renderer.no_data_legend(&l.dataset, None));
                    }
                    (entries, None)
                }
            }
        };
        // The colour bar of a heat map or bins stands for the layer: its symbols, classes, sizes and diagram
        // aren't drawn (#5082). Its name stays without `names`, as the bar doesn't say what it is.
        if let Some(bar) = ColourBar::of(l) {
            rows.push(LegendRow::Head(counted_name(opts.shown(&l.name), total), Some(l.name.as_str())));
            rows.push(LegendRow::Bar(l, bar));
            continue;
        }
        // Counted rows number the features wherever the frame looks, but only the Unique Values
        // classes it draws are listed (#4495); other renderers list their classes as they are. Only
        // where those classes were read from all the layer's rows: a layer read in place that can't
        // be read whole by chunks has the view's alone, and lists the classes it counts. A row is
        // the frame's by all that tells classes apart: two of one label but other symbols are two.
        if total.is_some()
            && all_read
            && framed
            && matches!(l.renderer, rustgis_map::Renderer::Unique { .. })
            && let Some(listed) = listed
        {
            // Size rows are drawn like the first class listed: those of the whole layer's first
            // class may not be the frame's, so they are made again for the classes kept.
            let sized = entries.iter().any(|e| e.sized);
            entries.retain(|e| !e.sized && listed.iter().any(|shown| shown.same_row(e)));
            if entries.is_empty() {
                continue;
            }
            if sized {
                entries = l.with_size_legend(entries);
            }
        }
        // The fallback row only (a class that happens to bear its name stays).
        if opts.hide_other && entries.iter().any(|e| e.fallback) {
            entries.retain(|e| !e.fallback);
            // Nothing left to show for this layer: leave it out rather than draw its plain swatch
            // (unless a diagram lists its categories below).
            if entries.is_empty() && l.diagram.is_none() {
                continue;
            }
        }
        // A layer with a diagram lists its categories under its classes.
        if let Some(d) = &l.diagram {
            entries.extend(d.legend(l.geometry_type()));
        }
        // The classes the legend leaves out, by the label the layer gives them (#3735): with none
        // left, the layer goes, as one whose fallback row alone is hidden does.
        if let Some(hidden) = opts.hidden_classes.of(&l.name).filter(|h| entries.iter().any(|e| h.contains(&e.label))) {
            entries.retain(|e| !hidden.contains(&e.label));
            if entries.is_empty() {
                continue;
            }
        }
        if entries.is_empty() {
            // A Unique Values layer that lists nothing draws nothing visible (#207); a raster has
            // no symbol of its own to show.
            if !l.is_raster() && !matches!(l.renderer, rustgis_map::Renderer::Unique { .. }) {
                let patch = opts.patches.of(&l.name).and_then(|p| match p {
                    LayerPatches::Layer(patch) => Some(*patch),
                    LayerPatches::Classes(_) => None,
                });
                rows.push(LegendRow::Plain(l, counted_name(opts.shown(&l.name), total), patch));
            }
            continue;
        }
        let nested = opts.sizes == LegendSizes::Nested && l.geometry_type() == GeometryType::Point;
        if !headings.is_empty() {
            // The labels the layer gives its class rows, in their order, before the legend's own.
            blocks.classes = entries.iter().filter(|e| !(nested && e.sized)).map(|e| e.label.clone()).collect();
            // Nested, its sizes make one row: it goes under the heading that names one of them.
            blocks.sizes = entries.iter().filter(|e| nested && e.sized).map(|e| e.label.clone()).collect();
        }
        if opts.names {
            // A one-symbol layer counts beside its name over its diagram's rows too; a classed
            // layer's numbers are on its rows.
            let single = matches!(l.renderer, rustgis_map::Renderer::Single(_));
            rows.push(LegendRow::Head(counted_name(opts.shown(&l.name), total.filter(|_| single)), Some(l.name.as_str())));
        }
        // The legend's own text for a class, by the label the layer gives it (#3187), and its own
        // patch (#3735), by the same label.
        let own = opts.class_labels.of(&l.name);
        let patches = opts.patches.of(&l.name);
        let details = details.and_then(|d| d.of(&l.name));
        let entries = entries.into_iter().map(|mut en| {
            let patch = patches.and_then(|p| p.for_row(&en.label)).copied();
            // Nested sizes keep their labels, which is said.
            let detail = details.and_then(|d| d.get(&en.label));
            let title = detail.map(|d| &d.title).filter(|t| !t.is_empty() && !(nested && en.sized));
            let class_label = own.and_then(|o| o.get(&en.label));
            let eclipsed_label = title.is_some() && class_label.is_some();
            if let Some(text) = title.or(class_label) {
                en.label.clone_from(text);
                en.numbers_from = None;
            }
            // After the text the row shows, whoever's it is.
            if let Some(n) = en.count {
                en.label = format!("{} ({n})", en.label);
            }
            (en, details::Own { patch, detail, eclipsed_label })
        });
        if nested {
            // Its sizes make one block, where the first of them would be listed.
            let (mut sizes, mut at) = (Vec::new(), None);
            for (en, own) in entries {
                if en.sized {
                    at.get_or_insert(rows.len());
                    sizes.push((en, own));
                } else {
                    rows.push(LegendRow::Class(l, en, own));
                }
            }
            if let Some(at) = at {
                rows.insert(at, nested::block(l, sizes, opts.scale));
            }
        } else {
            rows.extend(entries.map(|(en, own)| LegendRow::Class(l, en, own)));
        }
    }
    if !headings.is_empty() {
        blocks.next_item(&rows, "");
        let (rows, unshown) = blocks.regroup(rows);
        return (rows, missing, unshown);
    }
    if opts.one_row {
        return (in_one_row(rows), missing, Vec::new());
    }
    // A column opens at the first item of each name that lists a row, so layers sharing a name
    // open one; the first rows start one already. No more than the most a legend takes. From the
    // last, so the places before it stay.
    let ends = items.iter().skip(1).map(|&(start, _)| start).chain([rows.len()]);
    let mut taken = vec![false; opts.column_breaks.len()];
    let opened: Vec<usize> = items
        .iter()
        .zip(ends)
        .filter(|&(&(start, _), end)| end > start)
        .filter_map(|(&(start, breaks_at), _)| {
            let first = !std::mem::replace(taken.get_mut(breaks_at?)?, true);
            (first && start > 0).then_some(start)
        })
        .take(MAX_LEGEND_COLUMNS - 1)
        .collect();
    for start in opened.into_iter().rev() {
        rows.insert(start, LegendRow::Break);
    }
    // Named layers set the columns even when they open none, which the first row's mark says.
    if !opts.column_breaks.is_empty() && !rows.is_empty() {
        rows.insert(0, LegendRow::Break);
    }
    (rows, missing, Vec::new())
}

/// The tag of a layer's name row ([`Blocks`]): it goes over its layer's rows in each block.
const NAME_ROW: usize = usize::MAX;

/// Which heading's block each of a legend's rows goes in (#5196), worked out as its rows are made.
#[derive(Default)]
struct Blocks<'h> {
    headings: &'h [LegendHeading],
    /// Each row's block (0 before every heading, `k + 1` under the `k`th) or [`NAME_ROW`], and the
    /// item (a layer, or a WMS or WMTS layer) it is of.
    tags: Vec<(usize, usize)>,
    /// The item whose rows come next, its name, and the labels its layer gives its class rows.
    item: usize,
    layer: String,
    classes: std::collections::VecDeque<String>,
    /// The labels of the sizes the item's nested sizes row ([`LegendRow::Sizes`]) shows.
    sizes: Vec<String>,
    /// What a row under each heading shows of what it names: the block, the layer's name in lower
    /// case, and the class.
    hits: std::collections::HashSet<(usize, String, Option<String>)>,
}

impl<'h> Blocks<'h> {
    /// Tags the rows made so far, then takes the item named `layer`, whose rows come next.
    fn next_item(&mut self, rows: &[LegendRow], layer: &str) {
        self.catch_up(rows);
        self.item += 1;
        layer.clone_into(&mut self.layer);
        self.classes.clear();
        self.sizes.clear();
    }

    /// Tags the rows of the item that are not yet: a class by its label, under the heading that
    /// names it, else under the one that names its layer, else before every heading.
    fn catch_up(&mut self, rows: &[LegendRow]) {
        let headings = self.headings;
        if headings.is_empty() || rows.len() <= self.tags.len() {
            return;
        }
        let lower = self.layer.to_ascii_lowercase();
        let of_layer = headings.iter().position(|h| h.layers.iter().any(|n| n.eq_ignore_ascii_case(&self.layer))).map_or(0, |k| k + 1);
        let names = |h: &LegendHeading, c: &String| h.classes.iter().any(|(n, cs)| n.eq_ignore_ascii_case(&self.layer) && cs.contains(c));
        // The first heading naming each of the layer's classes, so a row looks its label up.
        let mut first = std::collections::HashMap::<&str, usize>::new();
        for (k, h) in headings.iter().enumerate() {
            for c in h.classes.iter().filter(|(n, _)| n.eq_ignore_ascii_case(&self.layer)).flat_map(|(_, cs)| cs) {
                first.entry(c).or_insert(k);
            }
        }
        for row in rows.get(self.tags.len()..).unwrap_or_default() {
            let class = matches!(row, LegendRow::Class(..)).then(|| self.classes.pop_front()).flatten();
            let of_class = match row {
                LegendRow::Class(..) => class.as_ref().and_then(|c| first.get(c.as_str()).copied()),
                LegendRow::Sizes(..) => self.sizes.iter().filter_map(|c| first.get(c.as_str()).copied()).min(),
                _ => None,
            }
            .map(|k| k + 1);
            let block = match (row, of_class) {
                (LegendRow::Head(..), _) => NAME_ROW,
                (_, Some(block)) => {
                    // The sizes row shows each size its heading names.
                    let heading = block.checked_sub(1).and_then(|k| headings.get(k));
                    let shown = self.sizes.iter().filter(|c| matches!(row, LegendRow::Sizes(..)) && heading.is_some_and(|h| names(h, c)));
                    for c in class.into_iter().chain(shown.cloned()) {
                        self.hits.insert((block, lower.clone(), Some(c)));
                    }
                    // A layer its own heading names, its classes under it, shows there too.
                    if block == of_layer {
                        self.hits.insert((of_layer, lower.clone(), None));
                    }
                    block
                }
                _ => {
                    self.hits.insert((of_layer, lower.clone(), None));
                    of_layer
                }
            };
            self.tags.push((block, self.item));
        }
    }

    /// `rows`, tagged, laid in their blocks, and what the headings name that no row under them shows.
    fn regroup<'a>(self, rows: Vec<LegendRow<'a>>) -> (Vec<LegendRow<'a>>, Vec<String>)
    where
        'h: 'a,
    {
        let mut slots: Vec<Option<LegendRow<'a>>> = rows.into_iter().map(Some).collect();
        let mut out = Vec::with_capacity(slots.len() + self.headings.len());
        for block in 0..=self.headings.len() {
            let mut headed = false;
            let mut start = 0;
            while start < slots.len() {
                let item = self.tags.get(start).map_or(0, |t| t.1);
                let end = start + self.tags.iter().skip(start).take_while(|t| t.1 == item).count().max(1);
                let tags = self.tags.get(start..end).unwrap_or_default();
                if tags.iter().any(|t| t.0 == block) {
                    if !headed && let Some(h) = block.checked_sub(1).and_then(|k| self.headings.get(k)) {
                        out.push(LegendRow::Heading(h.text.as_str().into()));
                    }
                    headed = true;
                    for (slot, &(tag, _)) in slots.get_mut(start..end).unwrap_or_default().iter_mut().zip(tags) {
                        match slot {
                            Some(LegendRow::Head(name, owner)) if tag == NAME_ROW => out.push(LegendRow::Head(name.clone(), *owner)),
                            _ if tag == block => out.extend(slot.take()),
                            _ => {}
                        }
                    }
                }
                start = end;
            }
        }
        let unshown =
            headings_naming(self.headings, |k, layer, class| !self.hits.contains(&(k + 1, layer.to_ascii_lowercase(), class.cloned())));
        (out, unshown)
    }
}

/// What `headings` name that `left` (given the heading's place, the layer and the class) says is
/// left out, as a legend says it (#5196).
fn headings_naming(headings: &[LegendHeading], left: impl Fn(usize, &str, Option<&String>) -> bool) -> Vec<String> {
    let mut unshown = Vec::new();
    for (k, h) in headings.iter().enumerate() {
        unshown.extend(h.layers.iter().filter(|n| left(k, n, None)).map(|n| format!("\"{}\": layer '{n}'", h.text)));
        for (layer, classes) in &h.classes {
            let lost = classes.iter().filter(|c| left(k, layer, Some(c)));
            unshown.extend(lost.map(|c| format!("\"{}\": class '{c}' of '{layer}'", h.text)));
        }
    }
    unshown
}

/// Every name `headings` hold, as a legend that lists nothing says them unshown (#5196).
pub fn legend_headings_named(headings: &[LegendHeading]) -> Vec<String> {
    headings_naming(headings, |_, _, _| true)
}

/// `rows` with a column of its own for every entry, side by side in one row (#3487): a name stays over
/// the row under it. With names shown, the other columns leave that line free, so every entry is on
/// the one under the names: after an [`LegendRow::Under`] where the layer goes on, and after an
/// empty name for a layer drawn in one symbol, which has none over it.
pub(super) fn in_one_row(rows: Vec<LegendRow>) -> Vec<LegendRow> {
    let named = rows.iter().any(|row| matches!(row, LegendRow::Head(..)));
    let mut laid = Vec::with_capacity(rows.len() * 3);
    let mut under_a_name = false;
    for row in rows {
        if !under_a_name {
            laid.push(if laid.is_empty() { LegendRow::OneRow } else { LegendRow::Break });
            match row {
                LegendRow::Class(..) | LegendRow::Sizes(..) if named => laid.push(LegendRow::Under),
                LegendRow::Plain(..) if named => laid.push(LegendRow::Head("".into(), None)),
                _ => {}
            }
        }
        under_a_name = matches!(row, LegendRow::Head(..));
        laid.push(row);
    }
    laid
}

/// A layer's name as its row shows it, ending in its number of features when the row counts them.
fn counted_name(name: &str, count: Option<u64>) -> std::borrow::Cow<'_, str> {
    count.map_or_else(|| name.into(), |n| format!("{name} ({n})").into())
}

/// [`legend_headed`] under no headings.
#[cfg(test)]
pub(super) fn legend_missing(
    pm: &mut Canvas,
    r: Rect,
    map: &Map,
    ((title, subtitle), columns, fit): ((&str, &str), usize, LegendFit),
    drawn: Option<&[(u32, Vec<LegendEntry>)]>,
    opts: LegendOptions,
    ink: Rgba,
    ppp: f64,
) -> (bool, Option<Fitted>) {
    legend_headed(pm, r, map, ((title, subtitle), columns, fit, (&[], None)), drawn, opts, ink, ppp, false)
}

/// Writes with a decimal comma the numbers RustGIS put in the class and size rows' labels, once
/// everything that names a class by its label has.
fn decimal_commas(rows: &mut [LegendRow]) {
    for row in rows {
        match row {
            LegendRow::Class(_, en, _) => en.decimal_comma(),
            LegendRow::Sizes(_, block) => block.iter_mut().for_each(|(en, _)| en.decimal_comma()),
            _ => {}
        }
    }
}

/// The legend of a frame's map: its title, and its rows ([`legend_rows_headed`]) under it in
/// `columns` columns, each as wide as its widest row. As even as they go in the height the box
/// leaves; in less, each is filled in turn and the last rows are left out. In a box too narrow they
/// close up, so that none is left out for it: long labels run into the next, and the last column's
/// past the box, as a long label does in one column. A `fit` other than manual first picks the
/// columns and text size its rows are drawn at in the room the title leaves
/// ([`fit_legend_patched`]); the title keeps the legend's own size, and the rows are then drawn as
/// a manual legend of those. Either way its rows' point symbols are measured once, and their
/// heights and texts once a size. Under its `headings` (#5196), each is drawn over its block of
/// rows, and a block isn't split across columns unless it is taller than one.
///
/// With `comma`, the page's decimal comma ([`Layout::decimal_comma`]), the numbers RustGIS writes in
/// its rows' labels take it. Whether a picture of its rows was still on its way, and what they were
/// drawn at ([`Fitted`]), which an export says when they don't fit ([`unfitted_legends`]).
pub(super) fn legend_headed(
    pm: &mut Canvas,
    r: Rect,
    map: &Map,
    ((title, subtitle), columns, fit, rows): ((&str, &str), usize, LegendFit, (&[LegendHeading], Option<&ClassDetails>)),
    drawn: Option<&[(u32, Vec<LegendEntry>)]>,
    opts: LegendOptions,
    ink: Rgba,
    ppp: f64,
    comma: bool,
) -> (bool, Option<Fitted>) {
    let ppp = ppp as f32;
    let mut y = r.y();
    // The title's lines and the subtitle, drawn with the rows so their halos go first too.
    let mut head = Vec::new();
    if !title.is_empty() {
        // Wrapped to the box (#3129), as a colorbar's is: the rows start under its last line.
        let face = level_face(opts.styles.title, opts.face, true);
        let factor = opts.styles.title.factor();
        let lines = legend_title_lines_in(title, f64::from(r.width()) / (f64::from(ppp) * PT_PER_MM), opts.text_size, (face, factor));
        // The size its rows are laid at, larger with a larger title.
        let size = opts.size * opts.styles.title.row_factor();
        // Its lines leave the subtitle its row inside the box (#3522).
        let drawn = legend_title_drawn(lines.len(), r.height() - subtitle_row(subtitle, opts.size, ppp), size, ppp);
        let line = LEGEND_ROW * size * ppp;
        let pitch = title_pitch(size, ppp);
        let ink = opts.styles.title.color.unwrap_or(ink);
        for (i, text) in lines.into_iter().take(drawn).enumerate() {
            let at = (r.x(), y + line / 2.0 + pitch * i as f32);
            head.push((text, at, LEGEND_TITLE_PT * opts.size * factor * 1.33 * ppp, ink, face));
        }
        y += title_block(drawn, size, ppp);
    }
    if !subtitle.is_empty() {
        // At the legend's own size, as the title is: a fit shrinks the rows alone.
        let line = LEGEND_ROW * opts.size * ppp;
        let pt = LEGEND_LABEL_PT * opts.size * 1.33 * ppp;
        head.push((subtitle.to_string(), (r.x(), y + line / 2.0), pt, ink, opts.face));
        y += line;
    }
    let (mut rows, missing, _) = legend_rows_headed(map, drawn, &opts, rows);
    if comma {
        decimal_commas(&mut rows);
    }
    let sides = symbol_sides(&rows, opts.scale);
    let room_h = (r.bottom() - y) / ppp;
    // As set; or the columns and size a fit picks, its rows measured at that size already and laid
    // in the columns its width was measured in.
    let (opts, columns, sizes, starts, fitted) = match fit.kept() {
        LegendFit::Manual | LegendFit::Invalid => {
            let columns = legend_columns_in_range(columns);
            let sizes = RowSizes::of(&rows, &sides, opts.size, opts.look());
            let m = Measured::new(&rows, &sides, &sizes);
            let starts = drawn_starts(m, columns, balanced(m, columns, room_h).1, room_h);
            (opts, columns, sizes, starts, None)
        }
        _ => {
            let (fitted, sizes) = fit_measured(&rows, &sides, (columns, fit), (r.width() / ppp, room_h), (opts.text_size, opts.look()));
            let starts = fitted.starts.clone();
            (LegendOptions { size: fitted.size, text_size: fitted.text_size, ..opts }, fitted.columns, sizes, starts, Some(fitted))
        }
    };
    let m = Measured::new(&rows, &sides, &sizes);
    // Broken into columns, those it starts are its columns, whatever it was given.
    let columns = if broken(&rows) { starts.len() } else { columns };
    let gap = LEGEND_COLUMN_GAP * opts.size;
    let across = across(m, &starts) * ppp;
    let close_up = if across > r.width() { r.width() / across } else { 1.0 };
    // Every halo first, where there are any (#3722), then everything else over them.
    let passes: &[Pass] = if opts.halo.on { &[Pass::Halos, Pass::Ink] } else { &[Pass::Ink] };
    let mut undrawn = details::Undrawn::default();
    let mut whole = true;
    // The rows each column holds and where they start in `rows`, kept for the count of what a
    // legend too tall for its box leaves out, made on the ink pass that draws them last.
    let parts: Vec<Measured> = m.parts(&starts).collect();
    let widths = column_widths(m, &starts);
    let ranges: Vec<std::ops::Range<usize>> = column_ranges(&starts, m.rows.len()).collect();
    let mut dropped: Vec<usize> = Vec::new();
    for &pass in passes {
        for (text, at, px, ink, face) in &head {
            legend_line(pm, text, *at, *px, *ink, *face, (pass, opts.halo, ppp));
        }
        let mut x = r.x();
        for (k, ((part, width), range)) in parts.iter().zip(&widths).zip(&ranges).enumerate() {
            // The last has the rest of the box's width.
            let right = if k + 1 < starts.len() { x + *width * ppp * close_up } else { r.right() };
            let Some(column) = Rect::from_ltrb(x, y, right, r.bottom()) else {
                whole = false;
                if pass == Pass::Ink {
                    dropped.extend(range.start..m.rows.len());
                }
                break;
            };
            // The room left of it that holds nothing: none at the box's edge, the gap between columns
            // as drawn after it.
            let lead = if k == 0 { 0.0 } else { gap * ppp * close_up };
            let stop = legend_column(pm, column, *part, (columns > 1, lead), map, &opts, ink, ppp, (pass, &mut undrawn));
            if pass == Pass::Ink && stop < part.rows.len() {
                dropped.extend(range.start + stop..range.end);
            }
            whole &= stop == part.rows.len();
            x = right + gap * ppp * close_up;
        }
    }
    undrawn.say();
    // A legend says what its drawing lost: the rows left out, and columns closed up. One column's
    // long label, as set, is drawn past the box, none of it left out. A fit measures its pictures
    // before closed-up columns narrow them, so its rows too are left out only as drawn.
    let too_tall = !rows.is_empty() && !whole;
    let left_out = if too_tall { left_out_rows(m.rows, &dropped) } else { Vec::new() };
    let fitted = match fitted {
        Some(f) => Fitted { too_tall, left_out, ..f },
        None => Fitted {
            columns,
            size: opts.size,
            text_size: opts.text_size,
            too_wide: columns > 1 && beyond(across / ppp, r.width() / ppp, opts.size),
            too_tall,
            left_out,
            starts,
        },
    };
    (missing, Some(fitted))
}

/// [`legend_missing`], for a legend whose missing pictures nobody asks about.
#[cfg(test)]
pub(super) fn legend(
    pm: &mut Canvas,
    r: Rect,
    map: &Map,
    (title, columns): (&str, usize),
    drawn: Option<&[(u32, Vec<LegendEntry>)]>,
    opts: LegendOptions,
    ppp: f64,
) {
    legend_missing(pm, r, map, ((title, ""), columns, LegendFit::Manual), drawn, opts, INK, ppp);
}

/// What a drawing of a legend draws: its halos (#3722), every one before anything else so that a
/// wide one covers no text or swatch of another row or column, or all the rest.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Pass {
    Halos,
    Ink,
}

/// A column of a legend: its rows `m` from the top of `r`, as many as fit, by their measures (their
/// symbols' sides and heights, measured once). With `name_with_class`, a layer's name only with
/// room for the class under it, as [`flow`] keeps them together. `lead` pixels left of it hold
/// nothing, which its swatches may reach into. What of a class's details isn't drawn is counted in
/// `undrawn`. The first of its rows it left undrawn, or their count when it drew them all: what a
/// legend too tall for its box counts as lost.
pub(super) fn legend_column(
    pm: &mut Canvas,
    r: Rect,
    m: Measured,
    (name_with_class, lead): (bool, f32),
    map: &Map,
    opts: &LegendOptions,
    dark: Rgba,
    ppp: f32,
    (pass, undrawn): (Pass, &mut details::Undrawn),
) -> usize {
    let mut y = r.y();
    let size = opts.size;
    let line = LEGEND_ROW * size * ppp;
    let sw = m.swatches() * ppp;
    let (layer, label) = (opts.styles.layer, opts.styles.label);
    let name_px = LEGEND_NAME_PT * size * layer.factor() * 1.33 * ppp;
    let (layer_ink, label_ink) = (layer.color.unwrap_or(dark), label.color.unwrap_or(dark));
    // A line's or polygon's swatch, across the column of swatches.
    let across = opts.patch.across(size, ppp);
    let text = (pass, opts.halo, ppp);
    // Where a class's swatch and its label start: in under its layer's name, or flush without one.
    let (swatch_in, label_in) = class_indents(!opts.names);
    let (swatch_in, label_in) = (swatch_in * size * ppp, label_in * size * ppp);
    let mut rows = m.rows.iter().zip(m.heights).zip(m.sides).zip(m.lines.iter().zip(m.below).zip(m.paragraphs)).peekable();
    // The rows' index as the iterator gives them, so a stop says which row it left first.
    let mut at = 0usize;
    while let Some((((row, &row_height), &side), ((lines, &below), paragraph))) = rows.next() {
        at += 1;
        if let LegendRow::Picture(p, _) = row {
            match &**p {
                rustgis_tiles::cache::Payload::Image(pic) => match legend_picture(pm, r, y, pic, ppp * size, pass) {
                    Some((h, true)) => y += h,
                    // Cut at the bottom, or no room for it.
                    _ => return at - 1,
                },
                _ => continue,
            }
            continue;
        }
        // The rectangle's own bottom, which a sum of its top and height can miss by a rounding,
        // and a thousandth of a row's slack: a legend sized to its rows keeps the last one.
        let height = row_height * ppp;
        if y + height > r.bottom() + line * 1e-3 {
            return at - 1;
        }
        // A WMS or WMTS layer's name only with room for some of its picture under it.
        if let (LegendRow::Head(..), Some((((LegendRow::Picture(p, _), _), _), _))) = (&row, rows.peek())
            && let rustgis_tiles::cache::Payload::Image(pic) = &**p
            && y + height + picture_scale(r, pic, ppp * size) > r.bottom() + line * 1e-3
        {
            return at - 1;
        }
        if let (true, LegendRow::Head(..), Some(&(((next, &next_height), _), _))) = (name_with_class, &row, rows.peek())
            && matches!(next, LegendRow::Class(..) | LegendRow::Sizes(..) | LegendRow::Bar(..))
            && y + height + next_height * ppp > r.bottom() + line * 1e-3
        {
            return at - 1;
        }
        // A heading (#5196) only with room for the first entry under it: a layer's name with the row
        // under that, of a WMS or WMTS legend picture one row of its pixels, as under a name alone,
        // which it needs room across for.
        if let LegendRow::Heading(_) = row {
            let start = |next: &LegendRow, h: f32| match next {
                // A picture with no width to draw in can't start the block at any height.
                LegendRow::Picture(p, _) => match &**p {
                    rustgis_tiles::cache::Payload::Image(pic) => {
                        Some(picture_scale(r, pic, ppp * size)).filter(|k| *k > 0.0).unwrap_or(f32::INFINITY)
                    }
                    _ => 0.0,
                },
                _ => h * ppp,
            };
            let mut ahead = rows.clone().map(|(((next, &h), _), _)| (next, h));
            let first = match ahead.next() {
                Some((LegendRow::Head(..), h)) => {
                    let under = ahead.next().filter(|(next, _)| {
                        matches!(next, LegendRow::Class(..) | LegendRow::Sizes(..) | LegendRow::Bar(..) | LegendRow::Picture(..))
                    });
                    h * ppp + under.map_or(0.0, |(next, h)| start(next, h))
                }
                Some((next, h)) => start(next, h),
                None => 0.0,
            };
            if y + height + first > r.bottom() + line * 1e-3 {
                return at - 1;
            }
        }
        // An entry given more than it takes, as in one row, is drawn at its own height in the
        // middle of it. Its patch and first line stay there; its further lines go under them.
        let room = height - below * ppp;
        let own = (row.height_beside(side, size, opts.look()) * ppp).min(room);
        let top = y + (room - own) / 2.0;
        // The distance between two lines of a broken name or label.
        let pitch = row.broken_lines_pitch(size, opts.look()) * ppp;
        let write = |pm: &mut Canvas, shown: &str, (x, y): (f32, f32), px: f32, ink: Rgba, face: text::Face| {
            if lines.is_empty() {
                legend_line(pm, shown, (x, y), px, ink, face, text);
            }
            for (i, line) in lines.iter().enumerate() {
                legend_line(pm, line, (x, y + pitch * i as f32), px, ink, face, text);
            }
        };
        match row {
            LegendRow::Plain(l, name, patch) => {
                let s = l.renderer.symbol_for(&l.dataset, 0);
                let cell = (r.x(), top, sw, own);
                let placed = (cell, across, ppp * opts.size_factor(l));
                let ((s, strokes, fills), gt) = patched(l, (s, l.line_strokes.as_slice(), l.fill_layers.as_slice()), *patch, Some(placed));
                // Its room: left of the column, and the gap before its name.
                let room = (lead, LEGEND_INDENT * size * ppp);
                if pass == Pass::Ink {
                    swatch_as(pm, cell, (l, gt), (&s, &strokes, fills), map.layer_opacity(l), opts.size_factor(l), (ppp, across, room));
                }
                let x = r.x() + sw + LEGEND_INDENT * size * ppp;
                write(pm, name, (x, top + own / 2.0), name_px, layer_ink, level_face(layer, opts.face, false));
            }
            LegendRow::Head(name, ..) => {
                let face = level_face(layer, opts.face, true);
                write(pm, name, (r.x(), top + own / 2.0), name_px, layer_ink, face);
            }
            LegendRow::Heading(text) => {
                let px = LEGEND_HEADING_PT * size * layer.factor() * 1.33 * ppp;
                write(pm, text, (r.x(), top + own / 2.0), px, layer_ink, level_face(layer, opts.face, true));
            }
            LegendRow::Class(l, en, given) => {
                if pass == Pass::Ink {
                    let cell = (r.x() + swatch_in, top, sw, own);
                    let k = opts.size_factor(l);
                    let placed = (cell, across, ppp * k);
                    let ((s, strokes, fills), gt) =
                        patched(l, (en.symbol, row_strokes(l, en), row_fills(l, en)), given.patch, Some(placed));
                    swatch_as(
                        pm,
                        cell,
                        (l, gt),
                        (&s, &strokes, fills),
                        map.layer_opacity(l),
                        k,
                        // Its room: its indent and what lies left of the column, and the gap before its label.
                        (ppp, across, (lead + swatch_in, label_in - swatch_in)),
                    );
                    if let Some(code) = given.detail.map(|d| d.code.trim()).filter(|c| !c.is_empty()) {
                        // A line or a marker has no box to write it in.
                        if matches!(gt, GeometryType::Point | GeometryType::Polyline) {
                            undrawn.count([details::Unwritten::NoBox]);
                        } else {
                            let face = level_face(label, opts.face, false);
                            let px = LEGEND_LABEL_PT * size * label.factor() * 1.33 * ppp;
                            let edge = if s.stroke.a() > 0 { s.stroke_width.max(0.0) * ppp * k } else { 0.0 };
                            if let Some((x, y, px)) = swatch::swatch_box(cell, across)
                                .and_then(|area| details::code_at(code, (area, across.shape, edge), px, face))
                            {
                                let at = (ppp, across, k, edge);
                                let behind = (map.layer_opacity(l), opts.patch.paper);
                                let under = details::under_code(l, (&s, fills), (sw, own), at, behind);
                                let ink = rustgis_map::layout::chart_ink_on(under, opts.patch.paper);
                                legend_line(pm, code, (x, y), px, ink, face, text);
                            } else {
                                undrawn.count([details::Unwritten::Cramped]);
                            }
                        }
                    }
                    undrawn.count((paragraph.len() > MAX_TEXT_LINES).then_some(details::Unwritten::Text));
                    undrawn.count(given.eclipsed_label.then_some(details::Unwritten::Label));
                }
                let at = (r.x() + sw + label_in, top + own / 2.0);
                let pt = LEGEND_LABEL_PT * size * label.factor() * 1.33 * ppp;
                write(pm, &en.label, at, pt, label_ink, level_face(label, opts.face, given.titled()));
                if let Some((px, face)) = row.paragraph_face(size, opts.look()) {
                    let (first, next) = row.paragraph_pitches(size, opts.look());
                    let y = at.1 + pitch * lines.len().saturating_sub(1) as f32 + first * ppp;
                    for (i, line) in paragraph.iter().take(MAX_TEXT_LINES).enumerate() {
                        legend_line(pm, line, (at.0, y + next * ppp * i as f32), px * 1.33 * ppp, label_ink, face, text);
                    }
                }
            }
            LegendRow::Bar(l, bar) => {
                // Its labels in the first and last of the rows the bar is tall.
                let end = own / BAR_ROWS / 2.0;
                if pass == Pass::Ink {
                    // The patch's room above and below, and its width, where a class's swatch is.
                    // As far in as a patch of the usual height: `patchHeight` doesn't size the bar.
                    let inset = (2.0 * end - Patch::default().across(size, ppp).height).max(0.0) / 2.0;
                    let left = r.x() + swatch_in + (sw - across.width) / 2.0;
                    let cell = (left, top + inset, across.width, own - 2.0 * inset);
                    colour_bar(pm, cell, *bar, map.layer_opacity(l), ppp);
                }
                let (high, low) = bar.ends();
                let pt = LEGEND_LABEL_PT * size * label.factor() * 1.33 * ppp;
                for (said, y) in [(high.as_ref(), top + end), (low, top + own - end)] {
                    write(pm, said, (r.x() + sw + label_in, y), pt, label_ink, level_face(label, opts.face, false));
                }
            }
            LegendRow::Sizes(l, block) => {
                if pass == Pass::Ink {
                    undrawn.count(block.iter().filter(|(_, ink)| ink.detailed).map(|_| details::Unwritten::Nested));
                }
                nested::draw(
                    pm,
                    // Its room left of the column: its indent and what lies left of the column.
                    (r.x() + swatch_in, top, sw, lead + swatch_in),
                    (l, block.as_slice()),
                    (map.layer_opacity(l), l.size_factor(opts.scale), opts.patch.scaling.points(size)),
                    (size, text),
                    (r.x() + sw + label_in, dark, label_ink, level_face(label, opts.face, false), label),
                );
            }
            LegendRow::Picture(..) | LegendRow::Break | LegendRow::OneRow | LegendRow::Under => {}
        }
        y += height;
    }
    at
}

/// The pixels a legend picture's pixel takes in the legend `r`: a pixel a point, narrowed to fit
/// across after its indent.
pub(super) fn picture_scale(r: Rect, pic: &Pixmap, ppp: f32) -> f32 {
    ppp.min((r.right() - r.x() - 6.0 * ppp).max(0.0) / pic.width().max(1) as f32)
}

/// Draws a WMS or WMTS layer's legend picture at `y` in the legend `r`, indented as a layer's
/// classes, a pixel a point, narrowed to fit across ([`picture_scale`]). One taller than the room
/// left is cut at the bottom. The height drawn and whether it all fitted; `None` when none of it
/// did. A [`Pass::Halos`] draws nothing of it, and says the same.
pub(super) fn legend_picture(pm: &mut Canvas, r: Rect, y: f32, pic: &Pixmap, ppp: f32, pass: Pass) -> Option<(f32, bool)> {
    let x = r.x() + 6.0 * ppp;
    let k = picture_scale(r, pic, ppp);
    let room = r.bottom() - y;
    // The source rows that fit, a thousandth of a row's slack, as the rows have.
    let rows = if k > 0.0 { ((room + LEGEND_ROW * ppp * 1e-3) / k).floor().min(pic.height() as f32) } else { 0.0 };
    if rows < 1.0 {
        return None;
    }
    if pass == Pass::Halos {
        return Some((rows * k, (rows as u32) == pic.height()));
    }
    let shown;
    let src = if (rows as u32) < pic.height() {
        shown = tiny_skia::IntRect::from_xywh(0, 0, pic.width(), rows as u32).and_then(|c| pic.clone_rect(c))?;
        &shown
    } else {
        pic
    };
    pm.draw_pixmap(
        0,
        0,
        src.as_ref(),
        &PixmapPaint { quality: tiny_skia::FilterQuality::Bilinear, ..PixmapPaint::default() },
        Transform::from_row(k, 0.0, 0.0, k, x, y),
        None,
    );
    Some((rows * k, (rows as u32) == pic.height()))
}

/// The size a legend with no title takes in one column, in two and so on, in mm (width, height):
/// its rows as [`legend`] draws them, the classes a frame shows at the renderer's scale denominator
/// `scale` (as the layout finds it for a frame, a complete source read through as [`render`] reads
/// it), or every class with `all_classes`. For sizing a legend to its content. `None` when a
/// listed layer's complete source can't be read; one in `exclude` isn't read. A WMS or WMTS
/// layer's legend picture still on its way isn't waited for, nor counted
/// ([`tile_legends_pending`] says whether one is). Its layers' rows are measured by the `labels`
/// it shows for them, else their names.
pub fn legend_sizes_mm(
    map: &mut Map,
    scale: f64,
    all_classes: bool,
    hide_other: bool,
    (exclude, labels): (&[String], &BTreeMap<String, String>),
) -> Option<[(f64, f64); MAX_LEGEND_COLUMNS]> {
    let text_size = rustgis_map::layout::LEGEND_TEXT_PT;
    legend_sizes_with_no_data_mm(map, scale, all_classes, hide_other, (false, text_size), (exclude, labels))
}

/// Sizes of an optional no-data legend whose text is `text_size` points (#2581), using the same
/// rows and filters as the drawing, its layers' names shown.
pub fn legend_sizes_with_no_data_mm(
    map: &mut Map,
    scale: f64,
    all_classes: bool,
    hide_other: bool,
    (show_no_data, text_size): (bool, f64),
    (exclude, labels): (&[String], &BTreeMap<String, String>),
) -> Option<[(f64, f64); MAX_LEGEND_COLUMNS]> {
    legend_sizes_in_columns_mm(map, scale, all_classes, hide_other, (show_no_data, text_size), (exclude, labels))
}

/// [`legend_sizes_with_no_data_mm`] in one to `N` columns alone, `N` at most
/// [`MAX_LEGEND_COLUMNS`] (checked as it is built): for a caller that lays a legend out in no more
/// columns, which then measures no more.
pub fn legend_sizes_in_columns_mm<const N: usize>(
    map: &mut Map,
    scale: f64,
    all_classes: bool,
    hide_other: bool,
    (show_no_data, text_size): (bool, f64),
    (exclude, labels): (&[String], &BTreeMap<String, String>),
) -> Option<[(f64, f64); N]> {
    // Measured with no class labels: publication's legends have none, and the public sizers that
    // come here (`legend_sizes_mm`, `legend_sizes_with_no_data_mm`) take none. A saved legend is
    // measured through `LegendAsked`, which carries its own.
    let (class_labels, hidden_classes, patches) = (&ClassLabels::NONE, &HiddenClasses::NONE, &LegendPatches::NONE);
    let asked = LegendAsked {
        all_classes,
        hide_other,
        show_no_data,
        layer_names: true,
        text_size,
        exclude,
        // Publication's legends and the public sizers list the map's order.
        layer_order: &[],
        column_breaks: &[],
        one_row: false,
        labels,
        class_labels,
        hidden_classes,
        headings: &[],
        class_details: None,
        patches,
        show_counts: false,
        sizes: Default::default(),
        patch: (rustgis_map::layout::LEGEND_PATCH_WIDTH_PT, rustgis_map::layout::LEGEND_PATCH_HEIGHT_PT),
        scaling: LegendScaling::USUAL,
        font: Default::default(),
        styles: Default::default(),
        wrap: None,
        ground: None,
    };
    sizes_asked_mm(map, scale, &asked)
}

/// What a legend element asks of its rows, for measuring them as they are drawn: every class or
/// those its frame draws, without `<all other values>`, with its no-data classes, with its layers'
/// names, its text size in points, the layers it leaves out and the labels it shows for them.
pub struct LegendAsked<'a> {
    pub all_classes: bool,
    pub hide_other: bool,
    pub show_no_data: bool,
    pub layer_names: bool,
    pub text_size: f64,
    pub exclude: &'a [String],
    pub layer_order: &'a [String],
    /// The layers that each start a column (#3445).
    pub column_breaks: &'a [String],
    /// Every entry side by side in one row (#3487).
    pub one_row: bool,
    pub labels: &'a BTreeMap<String, String>,
    pub class_labels: &'a ClassLabels,
    /// The classes it leaves out (#3735).
    pub hidden_classes: &'a HiddenClasses,
    /// Its headings over blocks of its rows (#5196).
    pub headings: &'a [LegendHeading],
    /// The codes, titles and texts it writes for classes (#5196).
    pub class_details: Option<&'a ClassDetails>,
    /// Its own patches (#3735).
    pub patches: &'a LegendPatches,
    pub show_counts: bool,
    pub sizes: LegendSizes,
    /// How wide and how tall its line and polygon patches are, in points at its default text
    /// size (#3559).
    pub patch: (f64, f64),
    /// How large its point symbols are drawn and how far apart its rows are (#3736).
    pub scaling: LegendScaling,
    /// The family of its texts, and the installed one it names (#3639).
    pub font: (rustgis_map::layout::FontFamily, Option<&'a str>),
    /// The weight and colour of each level of its texts (#3676).
    pub styles: LegendStyles,
    /// The width in mm its names and labels are broken to (#3854).
    pub wrap: Option<f64>,
    /// The ground its frame shows ([`frame_ground`]), so it lists what the page draws there
    /// (#4495); none, what the layers draw at the scale anywhere.
    pub ground: Option<&'a Ground>,
}

impl LegendAsked<'_> {
    /// How its rows are measured: no shape of its patches, which changes no row's or column's size.
    fn look(&self) -> Look {
        Look {
            patch: Patch { scaling: self.scaling.kept(), ..Patch::new(self.patch.0, self.patch.1) },
            face: legend_face(self.font.0, self.font.1),
            styles: self.styles,
            wrap: self.wrap,
            flush: !self.layer_names,
            scale: 0.0,
        }
    }
}

/// The columns and text size a legend's fit draws its rows at, and whether they are still wider
/// or taller than its box there ([`legend_fitted_mm`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LegendFitted {
    pub columns: usize,
    pub text_size: f64,
    pub too_wide: bool,
    pub too_tall: bool,
}

/// The rows of the legend `asked` of `map` at the renderer's scale denominator `scale`, as the
/// drawing makes them, given to `with` with what its headings name that no row under them shows
/// ([`legend_rows_headed`]). `None` when a listed layer's complete source can't be read.
fn asked_rows<T>(map: &mut Map, scale: f64, asked: &LegendAsked, with: impl FnOnce(&[LegendRow], &[String]) -> T) -> Option<T> {
    let LegendAsked {
        all_classes,
        hide_other,
        show_no_data,
        layer_names,
        text_size,
        exclude,
        layer_order,
        column_breaks,
        one_row,
        labels,
        class_labels,
        hidden_classes,
        headings,
        class_details,
        patches,
        show_counts,
        sizes,
        font,
        styles,
        wrap,
        ground,
        ..
    } = *asked;
    let env = Env::default();
    let drawn =
        if all_classes { None } else { Some(complete_shown_legends(map, scale, show_no_data, exclude, &mut None, (&env, ground))?) };
    let size = legend_size(text_size);
    let streamed =
        if show_counts { complete_counted_legends(map, scale, (all_classes, show_no_data), exclude, &mut None, &env)? } else { Vec::new() };
    let counts = show_counts.then_some(Counts { env: &env, streamed: &streamed, framed: ground.is_some() });
    let opts = LegendOptions {
        show_no_data,
        hide_other,
        names: layer_names,
        exclude,
        layer_order,
        column_breaks,
        one_row,
        labels,
        class_labels,
        hidden_classes,
        patches,
        counts,
        scale,
        size,
        text_size,
        sizes,
        patch: asked.look().patch,
        wrap,
        face: legend_face(font.0, font.1),
        styles,
        // A halo changes no measure.
        halo: Default::default(),
    };
    let (rows, _, unshown) = legend_rows_headed(map, drawn.as_deref(), &opts, (headings, class_details));
    Some(with(&rows, &unshown))
}

/// [`legend_sizes_mm`] of the legend `asked`: its size in one column, in two and so on, in mm.
pub fn legend_sizes_asked_mm(map: &mut Map, scale: f64, asked: &LegendAsked) -> Option<[(f64, f64); MAX_LEGEND_COLUMNS]> {
    sizes_asked_mm(map, scale, asked)
}

/// [`legend_sizes_asked_mm`] in one to `N` columns alone, `N` at most [`MAX_LEGEND_COLUMNS`]: a
/// larger `N` doesn't build.
fn sizes_asked_mm<const N: usize>(map: &mut Map, scale: f64, asked: &LegendAsked) -> Option<[(f64, f64); N]> {
    const { assert!(N <= MAX_LEGEND_COLUMNS) };
    asked_measures(map, scale, asked, |m, _| std::array::from_fn(|i| measure_mm(m, i + 1, f32::INFINITY)))
}

/// [`legend_sizes_asked_mm`] in `columns` columns alone (taken into range as a legend takes them,
/// [`legend_columns_in_range`]), in mm: what a legend laid out in them needs, no other column
/// count measured.
pub fn legend_size_asked_mm(map: &mut Map, scale: f64, asked: &LegendAsked, columns: usize) -> Option<(f64, f64)> {
    legend_size_asked_unshown_mm(map, scale, asked, columns, f64::INFINITY).map(|(size, _)| size)
}

/// [`legend_size_asked_mm`] with, from the same pass, what the legend's headings name that no row
/// under them shows (#5196): a layer or class the legend leaves out, or the frame doesn't draw at
/// the renderer's scale denominator `scale`; or a layer whose every listed class another heading
/// names. Each as `"<heading>": layer '<name>'` or `"<heading>": class '<label>' of '<layer>'`.
/// Measured in a box whose rows have `room_h_mm` mm, as the drawing lays them: a heading's block
/// taller than that is split across the columns (#5196), which a legend without headings never is.
pub fn legend_size_asked_unshown_mm(
    map: &mut Map,
    scale: f64,
    asked: &LegendAsked,
    columns: usize,
    room_h_mm: f64,
) -> Option<((f64, f64), Vec<String>)> {
    let columns = legend_columns_in_range(columns);
    let capacity = (room_h_mm * PT_PER_MM) as f32;
    asked_measures(map, scale, asked, |m, unshown| (measure_mm(m, columns, capacity), unshown.to_vec()))
}

/// What the headings of the legend `asked` name that no row under them shows, as
/// [`legend_size_asked_unshown_mm`] gives it, from its rows alone: nothing measured or fitted.
/// `None` when a listed layer's complete source can't be read.
pub fn legend_headings_unshown(map: &mut Map, scale: f64, asked: &LegendAsked) -> Option<Vec<String>> {
    if asked.headings.is_empty() {
        return Some(Vec::new());
    }
    asked_rows(map, scale, asked, |_, unshown| unshown.to_vec())
}

/// The rows of the legend `asked` ([`asked_rows`]) measured at its text size, given to `with` with
/// what its headings name that no row shows.
fn asked_measures<T>(map: &mut Map, scale: f64, asked: &LegendAsked, with: impl FnOnce(Measured<'_, '_>, &[String]) -> T) -> Option<T> {
    let size = legend_size(asked.text_size);
    asked_rows(map, scale, asked, |rows, unshown| {
        let sides = symbol_sides(rows, scale);
        let sizes = RowSizes::of(rows, &sides, size, Look { scale, ..asked.look() });
        with(Measured::new(rows, &sides, &sizes), unshown)
    })
}

/// [`measure_within`] of `m` in `columns` columns of `capacity` points, in mm.
fn measure_mm(m: Measured, columns: usize, capacity: f32) -> (f64, f64) {
    let mm = 25.4 / 96.0;
    let (width, height) = measure_within(m, columns, capacity);
    (f64::from(width) * mm, f64::from(height) * mm)
}

/// The columns and text size the legend `asked` of `map` at the renderer's scale denominator
/// `scale` is drawn at under its `fit` from its `columns`, in a room of `room_mm` (its box less its
/// wrapped title block, as [`legend_title_block_mm`] gives it), and whether it is still wider or taller than that: the
/// drawing's own rule ([`fit_legend_patched`]). `None` when a listed layer's complete source can't be read.
pub fn legend_fitted_mm(
    map: &mut Map,
    scale: f64,
    asked: &LegendAsked,
    (columns, fit): (usize, LegendFit),
    room_mm: (f64, f64),
) -> Option<LegendFitted> {
    legend_fitted_unshown_mm(map, scale, asked, (columns, fit), room_mm).map(|(f, _)| f)
}

/// [`legend_fitted_mm`] with, from the same pass, what the legend's headings name that no row under
/// them shows, as [`legend_size_asked_unshown_mm`] gives it.
pub fn legend_fitted_unshown_mm(
    map: &mut Map,
    scale: f64,
    asked: &LegendAsked,
    (columns, fit): (usize, LegendFit),
    room_mm: (f64, f64),
) -> Option<(LegendFitted, Vec<String>)> {
    let room = ((room_mm.0 * PT_PER_MM) as f32, (room_mm.1 * PT_PER_MM) as f32);
    asked_rows(map, scale, asked, |rows, unshown| {
        let f = fit_legend_patched(rows, asked.look(), (columns, fit), room, (scale, asked.text_size));
        (LegendFitted { columns: f.columns, text_size: f.text_size, too_wide: f.too_wide, too_tall: f.too_tall }, unshown.to_vec())
    })
}

/// The width in mm [`legend`] draws `title` in, in a publication's legend whose text is
/// `text_size` points (#3095): it takes no font of its own, so this measures in the sans.
pub fn legend_title_width_mm(title: &str, text_size: f64) -> f64 {
    f64::from(text::measure(title, LEGEND_TITLE_PT * legend_size(text_size), true)) / PT_PER_MM
}

/// How wide in mm a class label can be before it runs past the legend's box (#3854): the room of
/// one of `columns` columns in a box `box_mm` wide, less the gaps between columns, the patch (which
/// is `patch_width` points at the default text size) and the indent of the label's text, in a
/// legend whose text is `text_size` points. A point layer's larger symbols and a fit that shrinks
/// the text change it; this is the start a width is offered from. Never below 0.
pub fn legend_wrap_room_mm(box_mm: f64, columns: usize, text_size: f64, patch_width: f64) -> f64 {
    let size = f64::from(legend_size(text_size));
    let columns = columns.max(1) as f64;
    let column = (box_mm * PT_PER_MM - f64::from(LEGEND_COLUMN_GAP) * size * (columns - 1.0)) / columns;
    ((column - (patch_width + f64::from(class_indents(false).1)) * size) / PT_PER_MM).max(0.0)
}

/// The height in mm [`legend`] gives a title of one line above its rows, which [`legend_sizes_mm`]
/// leaves out, in a legend whose text is `text_size` points (#2581).
pub fn legend_title_mm(text_size: f64) -> f64 {
    f64::from(LEGEND_ROW * legend_size(text_size)) * f64::from(LEGEND_TITLE_ROWS) * 25.4 / 96.0
}

/// The distance between two lines of a legend's title, in pixels at `ppp`, for a legend `size`
/// times the default ([`line_pitch_mm`]'s, at the title's size).
fn title_pitch(size: f32, ppp: f32) -> f32 {
    (line_pitch_mm(f64::from(LEGEND_TITLE_PT * size)) * PT_PER_MM) as f32 * ppp
}

/// The room in pixels a title of `lines` lines takes above a legend's rows: [`LEGEND_TITLE_ROWS`]
/// rows for one, and a line's pitch more for each line past the first (#3129).
pub(super) fn title_block(lines: usize, size: f32, ppp: f32) -> f32 {
    LEGEND_ROW * size * ppp * LEGEND_TITLE_ROWS + lines.saturating_sub(1) as f32 * title_pitch(size, ppp)
}

/// A legend's title as the lines it is drawn in (#3129): broken at spaces to fit `width_mm`, a
/// word wider than that across lines, as a colorbar's title is ([`colorbar_title_lines`]), at one
/// resolution whatever it is drawn at, in a legend whose text is `text_size` points. A title with
/// no text is one empty line, which takes the room it always took; none for no title.
pub fn legend_title_lines(title: &str, width_mm: f64, text_size: f64) -> Vec<String> {
    legend_title_lines_in(title, width_mm, text_size, (text::Face { bold: true, ..Default::default() }, 1.0))
}

/// [`legend_title_lines`] of a legend whose title is drawn in `face` ([`level_face`] of its
/// title), so a wider family wraps where the sans doesn't, and `factor` times its usual size.
pub(super) fn legend_title_lines_in(title: &str, width_mm: f64, text_size: f64, (face, factor): (text::Face, f32)) -> Vec<String> {
    if title.is_empty() {
        return Vec::new();
    }
    let lines = title_lines(title, width_mm, f64::from(LEGEND_TITLE_PT * legend_size(text_size) * factor), face);
    if lines.is_empty() { vec![String::new()] } else { lines }
}

/// How many of a legend title's `lines` it draws in a box `height` pixels high, its text `size`
/// times the default (#3129): the first always, as a title is always drawn, each further one only
/// when the title's block, with the room it leaves the rows, still ends inside the box; at most 200.
/// The page's cut-off check ([`text_losses`]) counts the lines left out the same way.
pub(super) fn legend_title_drawn(lines: usize, height: f32, size: f32, ppp: f32) -> usize {
    let most = lines.min(MAX_TEXT_LINES);
    if most == 0 {
        return 0;
    }
    // A thousandth of a row's slack, as the rows have: a translated `Rect` stores its edges, so its
    // height is off by a rounding from the one it was made with.
    let height = height + LEGEND_ROW * size * ppp * 1e-3;
    1 + (2..=most).take_while(|n| title_block(*n, size, ppp) <= height).count()
}

/// The height in pixels a legend's subtitle takes under its title, at the legend's `size` times the
/// default, `ppp` pixels a point: one row, none without a subtitle. A title wraps to the box less
/// this, so that its lines never push the subtitle out of the box (#3522).
pub(super) fn subtitle_row(subtitle: &str, size: f32, ppp: f32) -> f32 {
    if subtitle.is_empty() { 0.0 } else { LEGEND_ROW * size * ppp }
}

/// The height in mm [`legend`] gives a title above its rows in a box `w` × `h` mm, in a legend
/// whose text is `text_size` points: [`legend_title_mm`] for one line, a line's pitch more for each
/// line it wraps to that the box has the height to draw (#3129). 0 for no title.
pub fn legend_title_block_mm(title: &str, (w, h): (f64, f64), text_size: f64) -> f64 {
    legend_title_block_in_mm(title, (w, h), text_size, ((Default::default(), None), Default::default()))
}

/// [`legend_title_block_mm`] of a legend in `font` (a family, and the installed one it names),
/// its title styled as `level` (#3676).
pub fn legend_title_block_in_mm(
    title: &str,
    (w, h): (f64, f64),
    text_size: f64,
    (font, level): ((rustgis_map::layout::FontFamily, Option<&str>), LegendLevel),
) -> f64 {
    let face = level_face(level, legend_face(font.0, font.1), true);
    let lines = legend_title_lines_in(title, w, text_size, (face, level.factor())).len();
    if lines == 0 {
        return 0.0;
    }
    let size = legend_size(text_size) * level.row_factor();
    let drawn = legend_title_drawn(lines, (h * PT_PER_MM) as f32, size, 1.0);
    legend_title_mm(text_size) * f64::from(level.row_factor())
        + drawn.saturating_sub(1) as f64 * line_pitch_mm(f64::from(LEGEND_TITLE_PT * size))
}

/// The height in mm [`legend`] gives what is above its rows, in a legend whose text is
/// `text_size` points: its title's ([`legend_title_mm`]) and one row for a subtitle (#3324), each
/// when it has one.
pub fn legend_head_mm(title: &str, subtitle: &str, text_size: f64) -> f64 {
    let title = if title.is_empty() { 0.0 } else { legend_title_mm(text_size) };
    let row = f64::from(LEGEND_ROW * legend_size(text_size)) * 25.4 / 96.0;
    title + if subtitle.is_empty() { 0.0 } else { row }
}

#[cfg(test)]
mod count_tests;
mod details;
mod nested;
