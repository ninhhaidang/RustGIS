//! A QGIS layout's atlas as a RustGIS map series (piece 12c of #882, second part): on each page
//! with a map item following the atlas, the series steps the first such map's frame through the
//! coverage layer's features, a page each, named by the field its page name expression names
//! (the engine finds it among the layer's fields). Its `@atlas_pagename`, `@atlas_featurenumber`
//! and `@atlas_totalfeatures` print the series' page there. What a map series has no place for
//! (a filter, a sort, a fixed or predefined scale, clipping, the coverage layer hidden, a file
//! name pattern) is said.

use super::*;

/// QGIS's file name pattern for an atlas's pages when none is set.
const DEFAULT_FILENAME: &str = "'output_'||@atlas_featurenumber";

/// The atlas of the QGIS layout being read, when it is switched on and its coverage layer is one
/// of the project's.
#[derive(Clone, Debug)]
pub(super) struct Atlas {
    /// The coverage layer, by its index in [`super::super::Project::layers`].
    layer: usize,
    /// Its page name expression, as QGIS writes it (empty for none).
    name: String,
    /// The pages (the layouts they became) with a map item following it.
    pub(super) pages: std::collections::HashSet<usize>,
}

impl Atlas {
    /// Whether its pages are named (by an expression): QGIS prints an empty name otherwise.
    pub(super) fn named(&self) -> bool {
        !self.name.is_empty()
    }
}

/// What the layouts' atlases count in the notes.
#[derive(Default)]
pub(super) struct Counts {
    /// Left out: of a layer that isn't the project's, or with no map following them.
    layers: usize,
    pub(super) mapless: usize,
    /// Filtered, sorted, hiding their coverage layer, naming their files.
    filters: usize,
    sorts: usize,
    hidden: usize,
    files: usize,
    /// Exporting a PDF for each feature (the layout's `singleFile` off).
    separate: usize,
    /// Of one of two layers of a name.
    names: usize,
    /// Maps following them at a fixed or predefined scale, at a margin a series doesn't take,
    /// clipped to the feature, or past the first on a page.
    scales: usize,
    margins: usize,
    clipped: usize,
    past: usize,
    /// With their view turned other than by quarter turns, their feature's box fitted turned.
    turned: usize,
    /// Texts printing the atlas's page on a page without its map, kept as written, and on a page
    /// whose map didn't come in (a full layout), printing a first page.
    pub(super) texts: usize,
    pub(super) unshown: usize,
}

impl Counts {
    pub(super) fn say(&self, report: &mut Report) {
        let skipped = [
            (self.layers, "atlases whose coverage layer isn't one of the project's"),
            (self.mapless, "atlases with no map item following them"),
        ];
        for (n, what) in skipped {
            if n > 0 {
                report.skipped("", format!("its print layouts' {what} ({n})"));
            }
        }
        let approximated = [
            (self.filters, "atlases' filters, a map series' page for each of their layer's features"),
            (self.sorts, "atlases' sort orders, a map series' pages in their layer's order"),
            (self.hidden, "atlases hiding their coverage layer, shown"),
            (self.files, "atlases' file name patterns, as a map series exports as one PDF"),
            (self.separate, "atlases exporting a PDF for each feature, as a map series exports one PDF of all"),
            (self.names, "atlases of one of two layers of a name, following the one drawn on top"),
            (self.scales, "maps following an atlas at a fixed or predefined scale, zoomed to each feature with their margin"),
            (
                self.margins,
                "maps following an atlas with a margin a map series doesn't take (below 0% or over 1,000%), at the nearest it takes",
            ),
            (self.clipped, "maps clipped to their atlas's feature, drawn whole"),
            (self.past, "maps following an atlas past the first on their page, at their own extent"),
            (
                self.turned,
                "maps following an atlas with their view turned, each feature fitted by its box turned with the view (it may have more room round it than it needs)",
            ),
            (self.texts, "texts printing an atlas's page on a page without a map following it, kept as written"),
            (self.unshown, ATLAS_TEXTS_LEFT),
        ];
        for (n, what) in approximated {
            if n > 0 {
                report.approximated("", format!("its print layouts' {what} ({n})"));
            }
        }
    }
}

/// A map item's atlas settings (`AtlasMap`): whether it follows the atlas.
fn follows(item: Node) -> bool {
    child(item, "AtlasMap").is_some_and(|a| a.attribute("atlasDriven") == Some("1"))
}

/// The QGIS layout `node`'s atlas when it is switched on, its settings counted, with the pages
/// a map item following it lands on: those whose extent reads, as `map_item` reads them.
/// `None` when it is off; also, said, when its coverage layer isn't the project's or no map
/// follows it.
pub(super) fn read(node: Node, items: &[(f64, usize, Node)], pages: &Pages, dpi: f64, tally: &mut Tally) -> Option<Atlas> {
    let a = child(node, "Atlas").filter(|a| a.attribute("enabled") == Some("1"))?;
    let Some(layer) = a.attribute("coverageLayer").map(str::trim).and_then(|id| tally.layers.by_id(id)) else {
        tally.atlas.layers += 1;
        tally.atlas_left = true;
        return None;
    };
    let pages: std::collections::HashSet<usize> = items
        .iter()
        .map(|(_, _, n)| *n)
        .filter(|n| n.attribute("type") == Some(MAP) && follows(*n) && map_extent(*n).is_some())
        .filter_map(|n| placed(n, pages, dpi, &mut Tally::default()).map(|p| p.page))
        .collect();
    if pages.is_empty() {
        tally.atlas.mapless += 1;
        tally.atlas_left = true;
        return None;
    }
    let on = |k: &str| a.attribute(k) == Some("1");
    let c = &mut tally.atlas;
    c.filters += usize::from(on("filterFeatures") && a.attribute("featureFilter").is_some_and(|f| !f.trim().is_empty()));
    c.sorts += usize::from(on("sortFeatures") && a.attribute("sortKey").is_some_and(|k| !k.trim().is_empty()));
    c.hidden += usize::from(on("hideCoverage"));
    c.files += usize::from(a.attribute("filenamePattern").is_some_and(|f| !f.trim().is_empty() && f.trim() != DEFAULT_FILENAME));
    c.separate += usize::from(single_file(node) == Some(false));
    let name = tally.layers.layer_name(layer).unwrap_or_default();
    tally.atlas.names += usize::from(tally.layers.named(name) > 1);
    let name = a.attribute("pageNameExpression").map(str::trim).unwrap_or_default().to_string();
    Some(Atlas { layer, name, pages })
}

/// The QGIS layout `node`'s `singleFile` custom property, whether its atlas exports as one PDF:
/// QGIS 3.x writes it as an `Option`, older projects as a `property`.
fn single_file(node: Node) -> Option<bool> {
    let custom = child(node, "customproperties")?;
    let value = custom.descendants().find_map(|d| {
        let named = (d.has_tag_name("Option") && d.attribute("name") == Some("singleFile"))
            || (d.has_tag_name("property") && d.attribute("key") == Some("singleFile"));
        named.then(|| d.attribute("value")).flatten()
    })?;
    match value.trim() {
        v if v.eq_ignore_ascii_case("true") || v == "1" => Some(true),
        v if v.eq_ignore_ascii_case("false") || v == "0" => Some(false),
        _ => None,
    }
}

/// The map series' margin for a QGIS atlas map's `margin`: QGIS grows the feature's box by it
/// across and up in all, a series pads each side by its own and fits the result edge to edge
/// ([`crate::layout::fit_scale_plane_exact`]). With whether it was brought within what a series
/// takes.
fn series_margin(qgis: f64) -> (f64, bool) {
    let wanted = qgis / 2.0;
    let kept = wanted.clamp(0.0, MAX_SERIES_MARGIN);
    // A hair either side of the bounds is no change.
    (kept, (kept - wanted).abs() > 1e-9)
}

/// The largest margin a map series takes (`layout.series`'s).
const MAX_SERIES_MARGIN: f64 = 5.0;

/// The map item `item` that became `element` on `target`: the page's map series when it is the
/// first there following the layout's atlas, its settings counted.
pub(super) fn drive(item: Node, element: u32, target: &mut ProjectLayout, tally: &mut Tally) {
    let Some(atlas) = &tally.atlas_of else { return };
    if !follows(item) {
        return;
    }
    let c = &mut tally.atlas;
    if target.series.is_some() {
        c.past += 1;
        return;
    }
    let settings = child(item, "AtlasMap");
    let mode = settings.and_then(|s| s.attribute("scalingMode")).map(str::trim);
    // Auto (2) zooms to the feature with its margin, as a series does; fixed (0) and predefined (1) don't.
    c.scales += usize::from(matches!(mode, Some("0" | "1")));
    // One that doesn't read is QGIS's default, said with those a series doesn't take.
    let given = settings.is_some_and(|s| s.attribute("margin").is_some());
    let read = settings.and_then(|s| num(s, "margin")).filter(|m| m.is_finite());
    let (margin, brought) = series_margin(read.unwrap_or(0.1));
    c.margins += usize::from(brought || (given && read.is_none()));
    // A series fits the feature's box, turned with the view (#4496). Turned by quarter turns, that
    // box is the box round the turned feature, so it fits it exactly; otherwise, unless the feature
    // is its box (a rectangle lined up with the map), with more room than it needs.
    let turn = crate::layout::rotation(num(item, "mapRotation").unwrap_or(0.0)).abs() % 90.0;
    c.turned += usize::from(turn > 1e-9 && (turn - 90.0).abs() > 1e-9);
    c.clipped += usize::from(child(item, "atlasClippingSettings").is_some_and(|s| s.attribute("enabled") == Some("1")));
    // Its first page is marked once all are read ([`finish`]).
    target.series = Some(LayoutSeries { frame: element, layer: atlas.layer, name: atlas.name.clone(), margin, first: false });
}

/// The note for texts printing an atlas's page on a layout left without its map series.
pub const ATLAS_TEXTS_LEFT: &str = "texts printing the page of an atlas left out, printing a first page of one, unnamed";

/// The texts of `layout`, a page with a map following its atlas, printing the atlas's page:
/// those an atlas's tokens became there (a QGIS label's own braces are written as parentheses).
pub fn atlas_texts(layout: &crate::layout::Layout) -> usize {
    layout
        .elements
        .iter()
        .filter(|e| match &e.kind {
            ElementKind::Text { text, .. } => ["{page}", "{pages}", "{pageName}"].iter().any(|t| text.contains(t)),
            _ => false,
        })
        .count()
}

/// After the QGIS layout's items: its first page with a series is marked as its atlas's first,
/// where the engine counts the atlas (layouts land in page order, so it lands if any does); on a
/// page with a map following its atlas whose map didn't come in (a full layout), the texts
/// printing its page are counted; an atlas none of whose maps came in is left out, said.
pub(super) fn finish(layouts: &mut [ProjectLayout], tally: &mut Tally) {
    let Some(atlas) = tally.atlas_of.take() else { return };
    if let Some(first) = layouts.iter_mut().find_map(|l| l.series.as_mut()) {
        first.first = true;
    } else {
        tally.atlas.mapless += 1;
    }
    for page in &atlas.pages {
        if let Some(l) = layouts.get(*page).filter(|l| l.series.is_none()) {
            tally.atlas.unshown += atlas_texts(&l.layout);
        }
    }
}

#[cfg(test)]
pub(super) fn series_margin_of(qgis: f64) -> (f64, bool) {
    series_margin(qgis)
}
