//! A QGIS layout's legends (piece 12b of #882), each linked like the other surrounds to the
//! frame its map item became on its page ([`super::surround::link`]): the layers it lists (all
//! the project's, or those its own list names, in that order and under their own names), every
//! class or only what its map draws, and its text's size and colour. What a RustGIS legend draws
//! otherwise is said.

use super::surround::{Counts, Link, Linked};
use super::*;
use crate::layout::{
    LAYOUT_TEXT_SIZE, LEGEND_PATCH_HEIGHT_RANGE, LEGEND_PATCH_WIDTH_RANGE, LEGEND_TEXT_PT, LayerNames, LegendFit, MAX_LEGEND_COLUMNS,
    MAX_LEGEND_EXCLUDED, MAX_LEGEND_LABEL_CHARS,
};

/// A layer of the import, as a legend lists it.
pub(super) struct LegendLayer {
    name: String,
    /// The map shows it (its box and every group's above it checked).
    shown: bool,
    /// Drawn by Unique Values (its categories or rules), whether it draws all other values (a QGIS
    /// category of an empty value, an ELSE rule): a RustGIS legend's `<all other values>` row.
    other: Option<bool>,
    /// Of several rows (any renderer but a single symbol), which a column could split.
    several: bool,
}

/// The import's layers as legends list them: in the project's order, by QGIS id, and by name as
/// RustGIS's legend matches one (any ASCII case); and the main annotation layer's name, which a
/// QGIS legend never lists.
#[derive(Default)]
pub(super) struct ProjectLayers {
    layers: Vec<LegendLayer>,
    by_id: std::collections::HashMap<String, usize>,
    by_name: std::collections::HashMap<String, Vec<usize>>,
    /// Each name's first layer, by its name in ASCII lowercase, in the project's order.
    distinct: Vec<(String, usize)>,
    annotations: Option<String>,
    /// Over all its layers, once (what a legend of the project's layers lists): one hidden, one
    /// with all other values and one without, one of several rows.
    hidden: bool,
    with_other: bool,
    without_other: bool,
    several: bool,
}

impl ProjectLayers {
    /// The layer of QGIS id `id`, as an index into the import's.
    pub(super) fn by_id(&self, id: &str) -> Option<usize> {
        self.by_id.get(id).copied()
    }

    /// The name of the import's layer `i`.
    pub(super) fn layer_name(&self, i: usize) -> Option<&str> {
        self.layers.get(i).map(|l| l.name.as_str())
    }

    /// How many of the import's layers have the name `name` (any ASCII case), as RustGIS matches one.
    pub(super) fn named(&self, name: &str) -> usize {
        self.by_name.get(&name.to_ascii_lowercase()).map_or(0, Vec::len)
    }
}

/// The most layer names (left out, in order, labelled) all of an import's legends keep: past it
/// a legend is left out, said, so a file of many legends can't hold a name list each.
pub(super) const MAX_LEGEND_NAMES: usize = 100_000;

/// The most entries of a legend's own list walked: as many as the layer tree reader takes.
const MAX_ENTRIES: usize = super::super::MAX_LAYERS * 4;

/// The import's layers (`layers`, as read, in the project's order, and its main annotation
/// layer) as legends list them: what each is drawn by is what the import made of it.
pub(super) fn project_layers(layers: &[super::super::ProjectLayer], annotations: Option<&super::super::ProjectLayer>) -> ProjectLayers {
    let mut out = ProjectLayers { annotations: annotations.map(|a| a.name.clone()), ..ProjectLayers::default() };
    for l in layers {
        let (other, several) = match &l.style.renderer {
            // As the renderer reader found it, whatever the rest's symbol (one transparent or
            // switched off still has its row in QGIS's legend).
            Some(crate::symbology::Renderer::Unique { .. }) => (Some(l.style.other_values), true),
            Some(crate::symbology::Renderer::Single(_)) | None => (None, false),
            Some(_) => (None, true),
        };
        let i = out.layers.len();
        out.by_id.entry(l.id.clone()).or_insert(i);
        let named = out.by_name.entry(l.name.to_ascii_lowercase()).or_default();
        if named.is_empty() {
            out.distinct.push((l.name.to_ascii_lowercase(), i));
        }
        named.push(i);
        // What a legend shows of it: only a layer the map shows (RustGIS's legend lists no other).
        let on = l.visible;
        (out.hidden, out.several) = (out.hidden || !on, out.several || (on && several));
        (out.with_other, out.without_other) =
            (out.with_other || (on && other == Some(true)), out.without_other || (on && other == Some(false)));
        out.layers.push(LegendLayer { name: l.name.clone(), shown: l.visible, other, several });
    }
    out
}

/// Whether a map comes in on a legend's page (its own, or another it shows instead): one on a
/// page without is left out, said, and nothing else of it counted.
pub(super) fn legend_on_page(place: &Placed, tally: &mut Tally) -> bool {
    let on = tally.known.iter().any(|(_, page)| *page == place.page);
    tally.unlinked += usize::from(!on);
    on
}

/// A legend, linked to its map's frame (or with none named, the first on its page).
pub(super) fn legend_item(
    item: Node,
    place: &Placed,
    id: Option<String>,
    fade: impl Fn(Rgba) -> Rgba,
    target: &mut ProjectLayout,
    tally: &mut Tally,
) {
    let mut counts = Counts::default();
    let map = item.attribute("map_uuid").map(str::trim).unwrap_or_default().to_string();
    // Its map's frame; naming none, the first on its page (QGIS lists every layer's classes then,
    // filtering by none); naming one not on its page, the first on its page instead, said.
    let far = !map.is_empty() && !super::surround::on_page(tally, &map, place.page);
    counts.legend_far += usize::from(far);
    let link = if map.is_empty() || far { Link::FirstFrame } else { Link::Surround };
    // Its rows' text (`symbolLabel`), as RustGIS draws all of a legend's text in proportion to it.
    let styles = child(item, "styles");
    let style = |name: &str| styles.and_then(|s| s.children().find(|c| c.has_tag_name("style") && c.attribute("name") == Some(name)));
    let text = style("symbolLabel").and_then(|s| child(s, "text-style"));
    let (size, color) = match text {
        Some(t) => {
            let unit = t.attribute("fontSizeUnit").unwrap_or("Point");
            let size = labels::points(num(t, "fontSize").unwrap_or(12.0), unit, "legend text sizes", "", &mut counts.notes);
            let opacity = num(t, "textOpacity").unwrap_or(1.0).clamp(0.0, 1.0);
            let c = t.attribute("textColor").and_then(color).unwrap_or(Rgba::rgb(0, 0, 0));
            (size, c.with_alpha((f64::from(c.a()) * opacity).round() as u8))
        }
        None => (12.0, Rgba::rgb(0, 0, 0)),
    };
    let text_size = size.clamp(*LAYOUT_TEXT_SIZE.start(), *LAYOUT_TEXT_SIZE.end());
    counts.legend_text_sizes += usize::from(text_size != size);
    // Its title's, groups' and layers' text in QGIS's sizes (16, 14 and 12 pt) and plain, in an
    // installed family or a sans: RustGIS's, in proportion to its rows'. Others said.
    let default_sizes = [("title", 16.0), ("group", 14.0), ("subgroup", 12.0), ("symbolLabel", 12.0)];
    let styled = default_sizes.iter().any(|(name, pt)| {
        style(name).and_then(|s| child(s, "text-style")).is_some_and(|t| {
            let (bold, italic) = labels::bold_italic(t);
            num(t, "fontSize").is_some_and(|v| (v - pt).abs() > 1e-9)
                || (bold && *name != "title")
                || italic
                || t.attribute("fontFamily").map(str::trim).is_some_and(|f| !f.is_empty() && !annotation::generic(f))
                || child(t, "text-buffer").is_some_and(|n| n.attribute("bufferDraw") == Some("1"))
        })
    });
    counts.legend_styles += usize::from(styled);
    // The layers it lists, as indices into the import's: its own list, or the project's.
    let tree = child(item, "layer-tree-group");
    let own = tree.is_some() && item.attribute("syncMode").is_none_or(|m| m == "Manual");
    let project = &tally.layers;
    let mut listed: Vec<usize> = Vec::new();
    let mut on_list = std::collections::HashSet::new();
    let mut labels_of = std::collections::BTreeMap::new();
    // What each name (as RustGIS's legend matches one, any ASCII case) shows: its first listed
    // layer's own name for it, or its name. RustGIS shows one text a name.
    let mut shows: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    if own && let Some(tree) = tree {
        let (mut groups, mut classes, mut own_rows) = (0usize, 0usize, 0usize);
        // Its entries in order, its groups' flattened (said); no more than the tree reader takes,
        // the rest said.
        let entry = |c: &Node| c.has_tag_name("layer-tree-layer") || c.has_tag_name("layer-tree-group");
        let mut stack = vec![tree.children().filter(entry).collect::<Vec<_>>().into_iter()];
        let mut seen = 0usize;
        while let Some(level) = stack.last_mut() {
            let Some(c) = level.next() else {
                stack.pop();
                continue;
            };
            seen += 1;
            if seen > MAX_ENTRIES {
                counts.legend_cut += 1;
                break;
            }
            if c.has_tag_name("layer-tree-group") {
                groups += 1;
                stack.push(c.children().filter(entry).collect::<Vec<_>>().into_iter());
                continue;
            }
            let Some(&i) = c.attribute("id").and_then(|id| project.by_id.get(id)) else { continue };
            if !on_list.insert(i) {
                continue;
            }
            listed.push(i);
            let Some(layer) = project.layers.get(i) else { continue };
            let option = |key: &str| c.descendants().find(|d| d.has_tag_name("Option") && d.attribute("name") == Some(key));
            // Its own name for it: a title label, else its entry's name where not the layer's.
            let label =
                option("legend/title-label").and_then(|o| o.attribute("value")).or(c.attribute("name")).map(str::trim).unwrap_or_default();
            let text = if label.is_empty() { layer.name.as_str() } else { label };
            match shows.get(&layer.name.to_ascii_lowercase()) {
                // A second of its name showing other text: the first's shown, said.
                Some(first) => counts.legend_labels_dropped += usize::from(first != text),
                None => {
                    shows.insert(layer.name.to_ascii_lowercase(), text.to_string());
                    if text != layer.name {
                        counts.legend_long += usize::from(text.chars().nth(MAX_LEGEND_LABEL_CHARS).is_some());
                        labels_of.insert(layer.name.clone(), text.chars().take(MAX_LEGEND_LABEL_CHARS).collect::<String>());
                    }
                }
            }
            // Its classes' own labels (`legend/label-N`): RustGIS's, said.
            classes += usize::from(
                c.descendants().any(|d| d.has_tag_name("Option") && d.attribute("name").is_some_and(|n| n.starts_with("legend/label-"))),
            );
            // Its own rows (classes left out or reordered), a text made by an expression, a symbol
            // size or a split of its own: as RustGIS lists a layer, said.
            own_rows += usize::from(
                option("legend/node-order").is_some()
                    || c.attribute("legend_exp").is_some_and(|e| !e.trim().is_empty())
                    || c.attribute("patch_size").is_some_and(|p| p.trim() != "-1,-1")
                    || c.attribute("legend_split_behavior").is_some_and(|b| b.trim() != "0"),
            );
        }
        counts.legend_groups += usize::from(groups > 0);
        counts.legend_class_labels += usize::from(classes > 0);
        counts.legend_rows += usize::from(own_rows > 0);
    }
    let layer = |i: &usize| project.layers.get(*i);
    // What it lists, from its own list, or for the project's layers from what the import read of
    // them once: one hidden, with all other values or without, of several rows.
    let (any_hidden, with_other, without_other, several) = if own {
        // Of those the map shows, as RustGIS's legend lists them.
        let kinds: Vec<bool> = listed.iter().filter_map(|i| layer(i).filter(|l| l.shown).and_then(|l| l.other)).collect();
        (
            listed.iter().any(|i| layer(i).is_some_and(|l| !l.shown)),
            kinds.contains(&true),
            kinds.contains(&false),
            listed.iter().any(|i| layer(i).is_some_and(|l| l.shown && l.several)),
        )
    } else {
        (project.hidden, project.with_other, project.without_other, project.several)
    };
    // QGIS lists a layer the map hides, unless filtered by its map or listing the map's visible
    // layers; RustGIS's legend lists what the map shows, said.
    let filtered = item.attribute("legendFilterByMap") == Some("1") && !map.is_empty() && !far;
    let unfiltered_list = item.attribute("legendFilterByMap") != Some("1") && item.attribute("syncMode") != Some("VisibleLayers");
    counts.legend_hidden += usize::from(unfiltered_list && any_hidden);
    // QGIS draws a row for all other values only where a layer has one; RustGIS's legend shows
    // that row for all its Unique Values layers or none: none unless one has it, and where some
    // have it and others don't, all, said.
    let hide_other = !with_other;
    counts.legend_other += usize::from(with_other && without_other);
    // RustGIS names a legend's layers, in any ASCII case: two of one name are one to it. One
    // listed beside another of its name left out lists both, said. Its listed layers by name,
    // counted once (its own list's; the project's lists every name).
    let mut listed_names: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for l in listed.iter().filter_map(&layer) {
        *listed_names.entry(l.name.to_ascii_lowercase()).or_default() += 1;
    }
    let all_of = |key: &str| project.by_name.get(key).map_or(0, Vec::len);
    counts.legend_names += usize::from(own && listed_names.iter().any(|(key, n)| *n < all_of(key)));
    // The names it keeps (left out, in order, labelled), counted before any list is made: within
    // what all legends keep, else left out, said, and nothing else of it counted (so a file of
    // many legends costs little past it).
    let annotations = project
        .annotations
        .as_ref()
        .filter(|a| !project.by_name.contains_key(&a.to_ascii_lowercase()))
        .filter(|a| !listed_names.contains_key(&a.to_ascii_lowercase()));
    let left_out = if own { project.by_name.len().saturating_sub(listed_names.len()) } else { 0 } + usize::from(annotations.is_some());
    let names = left_out.min(MAX_LEGEND_EXCLUDED) + listed_names.len().min(MAX_LEGEND_EXCLUDED) + labels_of.len();
    if tally.legend_names_kept.saturating_add(names) > MAX_LEGEND_NAMES {
        tally.legends_past += 1;
        return;
    }
    tally.legend_names_kept += names;
    let project = &tally.layers;
    // Those it leaves out, by name, as a RustGIS legend leaves them out (a name a listed layer
    // has is listed); the main annotation layer, which a QGIS legend never lists, always.
    let mut exclude: Vec<String> = Vec::new();
    if own {
        // Each name none of whose layers it lists, by its first layer's spelling: as many steps
        // as the names it keeps.
        for (key, first) in &project.distinct {
            if !listed_names.contains_key(key)
                && let Some(l) = project.layers.get(*first)
            {
                exclude.push(l.name.clone());
            }
        }
    }
    if let Some(a) = annotations {
        exclude.push(a.clone());
    }
    counts.legend_cut += usize::from(exclude.len() > MAX_LEGEND_EXCLUDED || listed.len() > MAX_LEGEND_EXCLUDED);
    let exclude: Vec<String> = exclude.into_iter().take(MAX_LEGEND_EXCLUDED).collect();
    // Its order by name, each once (RustGIS's legend orders a name once, any ASCII case; two
    // layers of one name are one to it, said above).
    let mut ordered = std::collections::HashSet::new();
    let layer_order: Vec<String> = if own {
        listed
            .iter()
            .filter_map(|i| project.layers.get(*i))
            .filter(|l| ordered.insert(l.name.to_ascii_lowercase()))
            .take(MAX_LEGEND_EXCLUDED)
            .map(|l| l.name.clone())
            .collect()
    } else {
        Vec::new()
    };
    let rows = if own { listed.len() } else { project.layers.len() };
    // Its columns, within RustGIS's.
    let wanted = num(item, "columnCount").map_or(1.0, f64::trunc);
    let columns = wanted.clamp(1.0, MAX_LEGEND_COLUMNS as f64) as usize;
    counts.legend_columns += usize::from(columns as f64 != wanted);
    // In several columns QGIS keeps each layer's rows together (unless `splitLayer`); RustGIS
    // evens its columns, splitting a layer: said.
    counts.legend_split += usize::from(columns > 1 && several && item.attribute("splitLayer") != Some("1"));
    // Its symbols' size (mm, 7 × 4 by default), as a patch in points at RustGIS's default text
    // size: RustGIS grows it with its text.
    let patch = |k: &str, default: f64, range: &std::ops::RangeInclusive<f64>| {
        let mm = num(item, k).unwrap_or(default);
        let pt = mm * crate::layout::PT_PER_MM * LEGEND_TEXT_PT / text_size;
        (pt.clamp(*range.start(), *range.end()), !range.contains(&pt))
    };
    let (patch_width, wide) = patch("symbolWidth", 7.0, &LEGEND_PATCH_WIDTH_RANGE);
    let (patch_height, tall) = patch("symbolHeight", 4.0, &LEGEND_PATCH_HEIGHT_RANGE);
    counts.legend_patches += usize::from(wide || tall);
    // Its spacing, alignment, wrapping, symbol size limits or columns of one width: as RustGIS
    // draws a legend.
    let other = |k: &str, default: f64| num(item, k).is_some_and(|v| (v - default).abs() > 1e-9);
    counts.legend_layout += usize::from(
        other("boxSpace", 2.0)
            || other("columnSpace", 2.0)
            || other("titleAlignment", 1.0)
            || other("maxSymbolSize", 0.0)
            || other("minSymbolSize", 0.0)
            || other("equalColumnWidth", 0.0)
            || item.attribute("wrapChar").is_some_and(|w| !w.is_empty()),
    );
    // Its layers filtered by the atlas's feature (12c), as RustGIS's by its map's.
    counts.legend_layout += usize::from(other("legendFilterByAtlas", 0.0));
    let title = item.attribute("title").unwrap_or_default();
    counts.legend_long += usize::from(title.chars().nth(MAX_LEGEND_LABEL_CHARS).is_some());
    let kind = ElementKind::Legend {
        frame: 0,
        title: title.chars().take(MAX_LEGEND_LABEL_CHARS).collect(),
        // Filtered by its map, what the map draws; else (or with no map of its own) every class,
        // as QGIS lists them.
        all_classes: !filtered,
        hide_other,
        show_no_data: false,
        exclude,
        layer_order,
        column_breaks: Vec::new(),
        one_row: false,
        columns,
        labels: labels_of,
        color: Some(fade(color)),
        text_size,
        fit: LegendFit::Manual,
        show_layer_names: LayerNames::Shown,
        class_labels: Default::default(),
        hidden_classes: Default::default(),
        headings: Default::default(),
        class_details: Default::default(),
        patches: Default::default(),
        show_counts: Default::default(),
        subtitle: String::new(),
        sizes: Default::default(),
        patch_width,
        patch_height,
        patch_shape: Default::default(),
        line_patch: Default::default(),
        scaling: Default::default(),
        wrap_width: None,
        font: Default::default(),
        font_name: None,
        styles: Default::default(),
        halo: Default::default(),
    };
    // Sized to its content (QGIS sizes it as it draws it): one not drawn yet has no size, and is
    // given room for its title and a row a layer, said.
    let fits = item.attribute("resizeToContents") != Some("0");
    let sized = fits && (place.w < 1.0 || place.h < 1.0);
    let (w, h) = if sized {
        counts.legend_sized += 1;
        let line = text_size * 0.3528 * 1.6;
        (50.0f64.max(place.w), (2.0 * line + rows.max(1) as f64 * line).min(MAX_SIDE))
    } else {
        (place.w, place.h)
    };
    let element = target.layout.add(name_or(id, "Legend"), (place.x, place.y, w, h), kind);
    if let Some(e) = target.layout.element_mut(element) {
        e.background = backdrop(item, true, place.dpi, &fade);
        // The room it is given grows from the top left corner of QGIS's box, turned as it is.
        if sized {
            (e.w, e.h) = (place.w, place.h);
            e.set_rotation(place.turn);
            e.resize_from_corner(w, h);
        }
    }
    tally.linked.push(Linked { page: place.page, element, map, link, counts });
}
