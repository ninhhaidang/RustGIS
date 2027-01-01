//! What each layout command reads.

use super::*;

/// Selects the explicit or first feature layer in the stored frame's map.
pub(in crate::cmd::layout) fn frame_layer_name(
    input: &impl crate::cmd::InputSource,
    l: &Layout,
    frame: u32,
    p: &Value,
) -> Result<String, String> {
    let context = input.input_context();
    let s = &context;
    let map = match l.element(frame).map(|e| &e.kind) {
        Some(ElementKind::MapFrame { map, .. }) => map.clone(),
        _ => return Err("no such frame".into()),
    };
    let m = s.project.maps.iter().find(|m| m.name.eq_ignore_ascii_case(&map)).ok_or_else(|| format!("no map '{map}'"))?;
    let found = match given_layer_in(m, p, "a feature layer's name")? {
        Some(n) => m.layer_by_name(n),
        None => m.layers.iter().find(|l| !l.is_raster() && !l.graphics),
    };
    found.map(|l| l.name.clone()).ok_or_else(|| "no such layer in the frame's map".to_string())
}

/// Whether `layer` names a layer: an id, or text that isn't empty.
fn gives_layer(p: &Value) -> bool {
    p.get("layer").is_some_and(|v| v.is_number() || v.as_str().is_some_and(|n| !n.trim().is_empty()))
}

/// Resolves a frame's stored map literally; missing frame maps are errors here.
pub(in crate::cmd::layout) fn frame_map<'a>(
    input: &'a impl crate::cmd::InputSource,
    l: &Layout,
    frame: u32,
) -> Result<&'a rustgis_map::Map, String> {
    let context = input.input_context();
    let s = &context;
    let map = match l.element(frame).map(|e| &e.kind) {
        Some(ElementKind::MapFrame { map, .. }) => map,
        _ => return Err("no such frame".into()),
    };
    s.project.maps.iter().find(|m| m.is_called(map)).ok_or_else(|| format!("no map '{map}'"))
}
/// [`frame_map`] as the frame shows it: its layers shown and hidden by the map theme it follows, if
/// it follows one (#4887).
pub(in crate::cmd::layout) fn frame_shown<'a>(
    input: &'a impl crate::cmd::InputSource,
    l: &Layout,
    frame: u32,
) -> Result<Cow<'a, rustgis_map::Map>, String> {
    let map = frame_map(input, l, frame)?;
    let theme = l.element(frame).and_then(|e| e.kind.theme()).unwrap_or_default();
    l.frame_shows(std::slice::from_ref(map), frame).ok_or_else(|| format!("no map theme '{theme}'"))
}
/// Binds the chosen frame map and the layers whose extent this zoom consumes.
pub(in crate::cmd::layout) fn frame_zoom_inputs(input: &crate::cmd::InputContext<'_>, p: &Value) -> Result<crate::cmd::Inputs, String> {
    let s = input;
    let layout = s.project.layouts.get(index(input, p)?).ok_or("no layout")?;
    let frame = zoom_frame(layout, p)?;
    let map = frame_map(input, layout, frame)?;
    let mut inputs = match ps(p, "to").unwrap_or("view") {
        "layer" => crate::cmd::Inputs::given(map, p, "layer")?.ok_or("layer is required")?,
        "full" | "selection" => crate::cmd::Inputs::layers(map.layers.iter().map(|l| (map, l))),
        _ => crate::cmd::Inputs::layers(std::iter::empty()),
    };
    inputs.maps.push(map.instance_id());
    inputs.state = json!({"layout":index(input,p)?,"instance":layout.instance_id(),"frame":frame});
    Ok(inputs)
}
/// Binds a new series to its actual frame map, unless the call only turns it off.
pub(in crate::cmd::layout) fn series_inputs(input: &crate::cmd::InputContext<'_>, p: &Value) -> Result<crate::cmd::Inputs, String> {
    let s = input;
    if b(p, "off") == Some(true) {
        // Turning it off clears this layout's series: bound to the layout, not to a place.
        let mut inputs = crate::cmd::Inputs::layers(std::iter::empty());
        if let Some(layout) = index(input, p).ok().and_then(|i| s.project.layouts.get(i).map(|l| (i, l))) {
            inputs.state = json!({"layout":layout.0,"instance":layout.1.instance_id()});
        }
        return Ok(inputs);
    }
    let layout = s.project.layouts.get(index(input, p)?).ok_or("no layout")?;
    let frame = frame_of(layout, p)?;
    let map = frame_map(input, layout, frame)?;
    let mut inputs = crate::cmd::Inputs::given(map, p, "layer")?.ok_or("layer is required")?;
    inputs.maps.push(map.instance_id());
    inputs.state = json!({"layout":index(input,p)?,"instance":layout.instance_id(),"frame":frame});
    Ok(inputs)
}
/// Binds the stored series frame/layer before changing its current page.
pub(in crate::cmd::layout) fn series_page_inputs(input: &crate::cmd::InputContext<'_>, p: &Value) -> Result<crate::cmd::Inputs, String> {
    let s = input;
    let li = index(input, p)?;
    let (layer, _) = series_layer(input, li)?.ok_or("the layout has no map series")?;
    let mut inputs = crate::cmd::Inputs::layers(
        s.project.maps.iter().flat_map(|m| m.layers.iter().filter(|l| std::ptr::eq(*l, layer)).map(move |l| (m, l))),
    );
    inputs.state = json!({"layout":li,"instance":s.project.layouts.get(li).map(|l|l.instance_id()),"series":s.project.layouts.get(li).and_then(|l|l.series.as_ref())});
    Ok(inputs)
}
/// Collects only the selectors the requested surround validates, including chart field precedence.
pub(in crate::cmd::layout) fn element_inputs(input: &crate::cmd::InputContext<'_>, p: &Value) -> Result<crate::cmd::Inputs, String> {
    let kind = ps(p, "kind").ok_or("kind is required")?;
    let mut inputs = element_reads(input, p, kind)?;
    let unlisted = kind == "profile"
        || (kind == "legend" && {
            let layout = input.project.layouts.get(index(input, p)?).ok_or("no layout")?;
            legend_may_read_source(input, layout, frame_of(layout, p)?)
        });
    if !unlisted {
        bind_picture_file(&mut inputs, p, Some(kind).filter(|k| matches!(*k, "picture" | "northArrow")))?;
    }
    Ok(inputs)
}

/// Binds the exact path of a picture's image or a north arrow's SVG, or an empty list for an element that reads no files.
/// `kind` is the element's, when it takes a file: a north arrow's refusals say SVG, a picture's say image.
fn bind_picture_file(inputs: &mut crate::cmd::Inputs, p: &Value, kind: Option<&str>) -> Result<(), String> {
    let path = match kind {
        Some("northArrow") => picture::north_path_param(p)?.map(std::path::PathBuf::from),
        Some(_) => picture::picture_path_param(p)?.map(std::path::PathBuf::from),
        None => None,
    };
    inputs.file_given = path.clone();
    inputs.file_places = Some(path.into_iter().collect());
    Ok(())
}

/// Measuring legend fit can read whole streamed layers. Leave those reads unlisted until their
/// files can be bound. A missing frame map also leaves the files unknown.
fn legend_may_read_source(input: &crate::cmd::InputContext<'_>, layout: &Layout, frame: u32) -> bool {
    frame_map(input, layout, frame).ok().is_none_or(|map| {
        map.layers
            .iter()
            .any(|layer| layer.source.as_ref().is_some_and(|source| source.chunk_source().is_some() || source.count_source().is_some()))
    })
}

fn element_reads(input: &crate::cmd::InputContext<'_>, p: &Value, kind: &str) -> Result<crate::cmd::Inputs, String> {
    let s = input;
    // A profile reads the raster it draws (#2863 part 2).
    if kind == "profile" {
        let layout = s.project.layouts.get(index(input, p)?).ok_or("no layout")?;
        let frame = frame_of(layout, p)?;
        let map = &*frame_shown(input, layout, frame)?;
        let name = added_profile_layer(map, p)?;
        let mut inputs = crate::cmd::Inputs::named(map, std::iter::once(name.as_str()).chain(added_fills_layer(map, p, None)?))?;
        inputs.maps.push(map.instance_id());
        inputs.state = json!({"layout":index(input,p)?,"instance":layout.instance_id(),"frame":frame});
        return Ok(inputs);
    }
    if !matches!(kind, "table" | "chart" | "colorbar" | "bivariate" | "legend") {
        let mut inputs = object_inputs(input, p)?;
        if matches!(kind, "northArrow" | "scaleBar" | "extentIndicator" | "grid" | "section") {
            let layout = s.project.layouts.get(index(input, p)?).ok_or("no layout")?;
            let frame = frame_of(layout, p)?;
            inputs.state["frame"] = json!(frame);
            // The line layer a path section copies its feature from (#5194).
            if kind == "section"
                && gives_layer(p)
                && let Some(layer) = crate::cmd::Inputs::given(frame_map(input, layout, frame)?, p, "layer")?
            {
                inputs.extend(layer);
            }
        }
        return Ok(inputs);
    }
    let layout = s.project.layouts.get(index(input, p)?).ok_or("no layout")?;
    let frame = frame_of(layout, p)?;
    if kind == "legend"
        && legend_exclude(input, layout, frame, p)?.is_none()
        && legend_layer_order(input, layout, frame, p)?.is_none()
        && legend_column_breaks(input, layout, frame, p)?.is_none()
        && legend_labels(input, layout, frame, p)?.is_none()
        && legend_class_labels(input, layout, frame, p)?.is_none()
        && legend_hidden_classes(input, (layout, frame), &HiddenClasses::NONE, p)?.is_none()
        && legend_headings(input, (layout, frame), &[], p)?.is_none_or(|h| h.is_empty())
        && legend_class_details(input, (layout, frame), p)?.is_none()
        && legend_patches(input, (layout, frame), &LegendPatches::NONE, p)?.is_none()
    {
        let mut inputs = object_inputs(input, p)?;
        inputs.state["frame"] = json!(frame);
        // No headings name no layer: no map to read, so one missing doesn't block it (#5196).
        if p.get("headings").is_some_and(|v| !v.is_null()) {
            inputs.state["selectors"] = json!({"headings": []});
        }
        return Ok(inputs);
    }
    let map = frame_map(input, layout, frame)?;
    let mut inputs = crate::cmd::Inputs::layers(std::iter::empty());
    if matches!(kind, "table" | "chart") {
        let name = frame_layer_name(input, layout, frame, p)?;
        inputs.extend(crate::cmd::Inputs::named(map, [name.as_str()])?);
    } else if kind == "bivariate" {
        inputs.extend(crate::cmd::Inputs::named(map, [added_bivariate_layer(&*frame_shown(input, layout, frame)?, p)?.as_str()])?);
    } else if kind == "colorbar" {
        if let Some(name) = colorbar_layer(input, layout, frame, given_layer_in(map, p, COLORBAR_LAYER_NAMES)?)? {
            inputs.extend(crate::cmd::Inputs::named(map, [name.as_str()])?);
        }
    } else {
        let (names, labels) = (legend_exclude(input, layout, frame, p)?, legend_labels(input, layout, frame, p)?);
        let (order, breaks) = (legend_layer_order(input, layout, frame, p)?, legend_column_breaks(input, layout, frame, p)?);
        let classes = (
            legend_class_labels(input, layout, frame, p)?,
            legend_hidden_classes(input, (layout, frame), &HiddenClasses::NONE, p)?,
            legend_headings(input, (layout, frame), &[], p)?,
            legend_patches(input, (layout, frame), &LegendPatches::NONE, p)?,
            legend_class_details(input, (layout, frame), p)?,
        );
        legend_inputs(&mut inputs, map, names, [order, breaks], labels, classes);
    }
    inputs.maps.push(map.instance_id());
    inputs.state = json!({"layout":index(input,p)?,"instance":layout.instance_id(),"frame":frame,"selectors":inputs.state});
    Ok(inputs)
}
/// Resolves the same active/name/index layout used by export before its dependency walk.
pub(in crate::cmd::layout) fn layout_inputs(input: &crate::cmd::InputContext<'_>, p: &Value) -> Result<crate::cmd::Inputs, String> {
    Ok(render_inputs_at(input, index(input, p)?))
}
/// [`layout_inputs`], with the files the export reads and writes when they can all be listed.
pub(in crate::cmd::layout) fn export_inputs(input: &crate::cmd::InputContext<'_>, p: &Value) -> Result<crate::cmd::Inputs, String> {
    let li = index(input, p)?;
    let drawn = drawn_maps(input.project, li);
    let mut inputs = drawn_inputs(input.project, li, &drawn);
    if !inputs.unresolved {
        inputs.list_export(drawn.iter().map(|m| &**m), p);
    }
    Ok(inputs)
}
/// The map each frame of a layout shows. A missing stored map renders a placeholder, and consumes
/// no map/layer source. A frame that follows a map theme draws what the theme shows (#4887).
fn drawn_maps(project: &crate::Project, li: usize) -> Vec<std::borrow::Cow<'_, Map>> {
    let Some(layout) = project.layouts.get(li) else { return Vec::new() };
    layout.elements.iter().filter_map(|e| layout.frame_shows(&project.maps, e.id)).collect()
}
/// Collects only maps actually referenced by renderer frames; never renders or opens a source.
pub(crate) fn render_inputs_at(input: &impl crate::cmd::InputSource, li: usize) -> crate::cmd::Inputs {
    let context = input.input_context();
    drawn_inputs(context.project, li, &drawn_maps(context.project, li))
}
fn drawn_inputs(project: &crate::Project, li: usize, drawn: &[std::borrow::Cow<'_, Map>]) -> crate::cmd::Inputs {
    let Some(layout) = project.layouts.get(li) else { return crate::cmd::Inputs::unresolved() };
    let mut inputs = crate::cmd::Inputs::layers(std::iter::empty());
    for map in drawn {
        inputs.extend(crate::cmd::tiles::render_inputs(map));
    }
    inputs.state = json!({"layout":li,"name":layout.name,"instance":layout.instance_id(),"selectors":layout.elements.iter().filter_map(|e| element_selectors(&e.kind).map(|v|(e.id,v))).collect::<Vec<_>>(),"series":layout.series,"tiles":inputs.state});
    inputs
}

/// Finds only the generated, unreferenced globe map that publication may replace.
pub(in crate::cmd::layout) fn locator_orphan(input: &impl crate::cmd::InputSource) -> Option<usize> {
    let context = input.input_context();
    let s = &context;
    let src = s.map();
    let base = format!("{} Locator", src.name);
    let shown = |n: &str| {
        s.project
            .layouts
            .iter()
            .flat_map(|l| &l.elements)
            .any(|e| matches!(&e.kind, ElementKind::MapFrame { map, .. } if map.eq_ignore_ascii_case(n)))
    };
    let ours = |n: &str| {
        n.strip_prefix(base.as_str())
            .is_some_and(|rest| rest.is_empty() || rest.strip_prefix(' ').is_some_and(|k| k.parse::<u32>().is_ok()))
    };
    // And made as this command makes them: no web tiles, only unlabelled polygon layers,
    // so a globe map made by hand under that name is left alone.
    let made_here = |x: &rustgis_map::Map| {
        x.tiles.is_empty() && x.layers.iter().all(|l| l.geometry_type() == rustgis_data::GeometryType::Polygon && !l.labels.enabled)
    };
    s.project.maps.iter().position(|x| x.projection.is_globe() && ours(&x.name) && !shown(&x.name) && x.name != src.name && made_here(x))
}

/// Where the publication writes the coverage grid its placement searched.
pub(in crate::cmd::layout) fn publication_coverage_path(p: &Value) -> Result<Option<&str>, String> {
    match p.get("coverage") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(path)) if path.trim().to_ascii_lowercase().ends_with(".png") => Ok(Some(path.trim())),
        Some(_) => Err("coverage is the path of a .png file to write the coverage grid to".into()),
    }
}

/// Binds the active shown inputs, the optional output file and the generated map replacement.
pub(in crate::cmd::layout) fn publication_inputs(input: &crate::cmd::InputContext<'_>, p: &Value) -> Result<crate::cmd::Inputs, String> {
    let s = input;
    let (_, profile) = publication_profile(p)?;
    let locators = publication_locators(p, profile.sheet, shows_whole_globe(s.map(), p))?;
    let map = s.map();
    let mut inputs = crate::cmd::Inputs::layers(map.layers.iter().filter(|l| map.shows(l)).map(|l| (map, l)));
    inputs.maps.push(map.instance_id());
    if let Some(path) = publication_coverage_path(p)? {
        inputs.review_places.push(path.into());
        if map.view.terrain.is_none() && !map.layers.iter().any(|l| map.shows(l) && (l.is_streamed() || l.is_raster())) {
            inputs.file_places = Some(vec![path.into()]);
        }
    }
    // Another map's inset (#3739) is framed by that map's layers; the active map's are listed above.
    let asked =
        ps(p, "locatorMap").filter(|_| locators.contains(&Locator::Inset)).and_then(|n| super::publication::locator_map_named(s, n));
    if let Some(other) = asked.filter(|other| other.instance_id() != map.instance_id()) {
        inputs.maps.push(other.instance_id());
        inputs.layers.extend(other.layers.iter().filter(|l| other.shows(l)).map(|l| (other.instance_id(), l.id)));
    }
    if locators.contains(&Locator::Globe) {
        // The locator an inset is asked to draw is kept, never replaced, as the command keeps it.
        let orphan = locator_orphan(input)
            .and_then(|i| s.project.maps.get(i))
            .filter(|old| asked.is_none_or(|asked| asked.instance_id() != old.instance_id()));
        if let Some(old) = orphan {
            inputs.maps.push(old.instance_id());
            inputs.layers.extend(old.layers.iter().map(|l| (old.instance_id(), l.id)));
        } else {
            inputs.state = json!({"locator":"new map"});
        }
    }
    Ok(inputs)
}

/// String names select another map; other values retain the active-map convention.
pub(in crate::cmd::layout) fn added_frame_map<'a>(
    input: &'a impl crate::cmd::InputSource,
    p: &Value,
) -> Result<&'a rustgis_map::Map, String> {
    let context = input.input_context();
    let s = &context;
    match ps(p, "map") {
        Some(n) => s.project.maps.iter().find(|m| m.name.eq_ignore_ascii_case(n)).ok_or_else(|| format!("no map '{n}'")),
        None => Ok(s.map()),
    }
}
/// Records the map whose current view initializes the new frame.
pub(in crate::cmd::layout) fn add_frame_inputs(input: &crate::cmd::InputContext<'_>, p: &Value) -> Result<crate::cmd::Inputs, String> {
    let mut inputs = object_inputs(input, p)?;
    let map = added_frame_map(input, p)?;
    inputs.maps.push(map.instance_id());
    // The polygon layer that shapes it (#3457), which its notices read.
    if let Ok(rustgis_map::layout::FrameShape::Layer { layer, .. }) = super::frame::frame_shape(p) {
        inputs.extend(crate::cmd::Inputs::named(map, [layer.as_str()])?);
    }
    Ok(inputs)
}
/// Records only stored references actually validated by this element update.
pub(in crate::cmd::layout) fn update_inputs(input: &crate::cmd::InputContext<'_>, p: &Value) -> Result<crate::cmd::Inputs, String> {
    let mut inputs = update_reads(input, p)?;
    let layout = input.project.layouts.get(index(input, p)?).ok_or("no layout")?;
    let kind = layout.element(element_id(input, p)?).map(|e| &e.kind);
    let unlisted = match kind {
        Some(ElementKind::Profile(_)) => true,
        Some(ElementKind::Legend { frame, .. }) => legend_may_read_source(input, layout, *frame),
        _ => false,
    };
    if !unlisted {
        let file = match kind {
            Some(ElementKind::Picture { .. }) => Some("picture"),
            Some(ElementKind::NorthArrow { .. }) => Some("northArrow"),
            _ => None,
        };
        bind_picture_file(&mut inputs, p, file)?;
    }
    Ok(inputs)
}

fn update_reads(input: &crate::cmd::InputContext<'_>, p: &Value) -> Result<crate::cmd::Inputs, String> {
    let s = input;
    let li = index(input, p)?;
    let id = element_id(input, p)?;
    let l = s.project.layouts.get(li).ok_or("no layout")?;
    let mut inputs = crate::cmd::Inputs::layers(std::iter::empty());
    if let Some((name, _)) = checked_update(input, p, li, id)?
        && let Some(ElementKind::Table { frame, .. } | ElementKind::Chart { frame, .. }) = l.element(id).map(|e| &e.kind)
    {
        inputs.extend(crate::cmd::Inputs::named(frame_map(input, l, *frame)?, [name.as_str()])?);
    }
    // A map frame's new shape from a layer's polygons (#3457), in its new map or its own.
    if let Some(ElementKind::MapFrame { .. }) = l.element(id).map(|e| &e.kind)
        && let Ok(rustgis_map::layout::FrameShape::Layer { layer, .. }) = super::frame::frame_shape(p)
    {
        let map = if ps(p, "map").is_some() { added_frame_map(input, p)? } else { frame_map(input, l, id)? };
        inputs.extend(crate::cmd::Inputs::named(map, [layer.as_str()])?);
    }
    // The line layer a path section copies its feature from (#5194), in the same map.
    if let Some(ElementKind::MapFrame { .. }) = l.element(id).map(|e| &e.kind)
        && let Some(section) = p.get("section").filter(|v| gives_layer(v))
    {
        let map = if ps(p, "map").is_some() { added_frame_map(input, p)? } else { frame_map(input, l, id)? };
        if let Some(layer) = crate::cmd::Inputs::given(map, section, "layer")? {
            inputs.extend(layer);
        }
    }
    match l.element(id).map(|e| &e.kind) {
        Some(ElementKind::MapFrame { .. }) if ps(p, "map").is_some() || gives(p, "theme") => {
            let map = if ps(p, "map").is_some() { added_frame_map(input, p)? } else { frame_map(input, l, id)? };
            inputs.maps.push(map.instance_id());
        }
        Some(ElementKind::Colorbar { frame, .. }) if gives_layer(p) => {
            let named = given_layer_in(frame_map(input, l, *frame)?, p, COLORBAR_LAYER_NAMES)?;
            if let Some(name) = colorbar_layer(input, l, *frame, named)? {
                inputs.extend(crate::cmd::Inputs::named(frame_map(input, l, *frame)?, [name.as_str()])?);
            }
        }
        // A bivariate key's new layer, or its own, whose classes a new order names, or null puts
        // back in their usual order (#5197).
        Some(ElementKind::Bivariate(key)) if gives(p, "layer") || p.get("xClasses").is_some() || p.get("yClasses").is_some() => {
            let map = &*frame_shown(input, l, key.frame)?;
            let name = if gives(p, "layer") { added_bivariate_layer(map, p)? } else { key.layer.clone() };
            inputs.extend(crate::cmd::Inputs::named(map, [name.as_str()])?);
        }
        // A profile's new raster (#2863 part 2), and the polygons that fill it (#5194).
        Some(ElementKind::Profile(profile)) if gives_layer(p) || p.get("fills").is_some_and(Value::is_object) => {
            let map = &*frame_shown(input, l, profile.frame)?;
            let raster = if gives_layer(p) { Some(added_profile_layer(map, p)?) } else { None };
            let fills = added_fills_layer(map, p, profile.fills.as_ref())?;
            let names = raster.as_deref().into_iter().chain(fills);
            inputs.extend(crate::cmd::Inputs::named(map, names)?);
        }
        Some(ElementKind::Legend { frame, hidden_classes, headings, patches, .. }) => {
            let (names, labels) = (legend_exclude(input, l, *frame, p)?, legend_labels(input, l, *frame, p)?);
            let classes = (
                legend_class_labels(input, l, *frame, p)?,
                legend_hidden_classes(input, (l, *frame), hidden_classes, p)?,
                legend_headings(input, (l, *frame), &headings.list, p)?,
                legend_patches(input, (l, *frame), patches, p)?,
                legend_class_details(input, (l, *frame), p)?,
            );
            let lists = [legend_layer_order(input, l, *frame, p)?, legend_column_breaks(input, l, *frame, p)?];
            let others = names.is_some()
                || lists.iter().any(Option::is_some)
                || labels.is_some()
                || classes.0.is_some()
                || classes.1.is_some()
                || classes.3.is_some()
                || classes.4.is_some();
            if !others && classes.2.as_ref().is_some_and(Vec::is_empty) {
                // Headings taken off name no layer: no map to read, so one deleted since doesn't block it.
                inputs.state = json!({"headings": []});
            } else if others || classes.2.is_some() {
                legend_inputs(&mut inputs, frame_map(input, l, *frame)?, names, lists, labels, classes);
            }
        }
        _ => {}
    }
    inputs.state = json!({"layout":li,"instance":l.instance_id(),"element":id,"kind":l.element(id).map(|e|e.kind.code()),"stored":l.element(id).and_then(|e|element_selectors(&e.kind)),"selectors":inputs.state});
    Ok(inputs)
}

/// The layers a legend's `exclude`, `layerOrder`, `columnBreaks`, `labels`, `classLabels`, `hiddenClasses`,
/// `headings`, `patches` and `classDetails` name,
/// as inputs: every layer of a name, in any case, as the legend applies its lists, each once. Tile
/// layers' names are stored selector text, not invented layer/table identities.
pub(in crate::cmd::layout) fn legend_inputs(
    inputs: &mut crate::cmd::Inputs,
    map: &Map,
    names: Option<Vec<String>>,
    [order, breaks]: [Option<Vec<String>>; 2],
    labels: Option<Vec<(String, Option<String>)>>,
    (classes, hidden, headings, patches, details): (
        Option<GivenClassLabels>,
        Option<GivenHiddenClasses>,
        Option<Vec<LegendHeading>>,
        Option<GivenPatches>,
        Option<GivenClassDetails>,
    ),
) {
    let named = names
        .iter()
        .flatten()
        .chain(order.iter().flatten())
        .chain(breaks.iter().flatten())
        .chain(labels.iter().flatten().map(|(n, _)| n))
        .chain(classes.iter().flatten().map(|(n, _)| n))
        .chain(hidden.iter().flatten().map(|(n, _)| n))
        .chain(headings.iter().flatten().flat_map(|h| h.layers.iter().chain(h.classes.keys())))
        .chain(patches.iter().flatten().map(|(n, _)| n))
        .chain(details.iter().flatten().map(|(n, _)| n));
    // Walking the map's layers, not the names, binds a layer two lists name once.
    let reached = map.layers.iter().filter(|l| named.clone().any(|n| l.name.eq_ignore_ascii_case(n)));
    inputs.layers.extend(reached.map(|l| (map.instance_id(), l.id)));
    inputs.state = json!({"exclude": names, "layerOrder": order, "columnBreaks": breaks, "labels": labels, "classLabels": classes, "hiddenClasses": hidden, "headings": headings, "patches": patches, "classDetails": details});
}

/// Reference-only operations bind the actual chosen layout, without reading its stored maps.
pub(in crate::cmd::layout) fn object_inputs(input: &crate::cmd::InputContext<'_>, p: &Value) -> Result<crate::cmd::Inputs, String> {
    let s = input;
    let i = index(input, p)?;
    let layout = s.project.layouts.get(i).ok_or("no layout")?;
    let mut inputs = crate::cmd::Inputs::layers(std::iter::empty());
    inputs.state = json!({"layout":i,"name":layout.name,"instance":layout.instance_id()});
    // A name is approved as the element that has it then.
    if p.get("element").is_some_and(Value::is_string) {
        inputs.state["element"] = json!(element_id(input, p).ok());
    }
    Ok(inputs)
}
/// `layout.align` and `layout.distribute`: the layout, and the elements their names stand for now,
/// so an approval is of those elements (#4352).
pub(in crate::cmd::layout) fn elements_inputs(input: &crate::cmd::InputContext<'_>, p: &Value) -> Result<crate::cmd::Inputs, String> {
    let mut inputs = object_inputs(input, p)?;
    let i = index(input, p)?;
    if let (Some(list), Some(l)) = (p.get("elements").and_then(Value::as_array), input.project.layouts.get(i)) {
        let ids: Vec<Value> = list
            .iter()
            .take(l.elements.len())
            .map(|v| match v {
                Value::String(name) => element_named(l, name).ok().map_or(Value::Null, |id| json!(id)),
                v => v.clone(),
            })
            .collect();
        inputs.state["elements"] = Value::Array(ids);
    }
    Ok(inputs)
}
/// Browser name-based actions use their existing name-to-layout parameter projection.
pub(in crate::cmd::layout) fn named_object_inputs(input: &crate::cmd::InputContext<'_>, p: &Value) -> Result<crate::cmd::Inputs, String> {
    object_inputs(input, &by_name(p))
}
/// Closing the layout view succeeds even when none is open.
pub(in crate::cmd::layout) fn close_inputs(input: &crate::cmd::InputContext<'_>, _: &Value) -> Result<crate::cmd::Inputs, String> {
    let s = input;
    let mut inputs = crate::cmd::Inputs::layers(std::iter::empty());
    let open = s.active_layout.and_then(|i| s.project.layouts.get(i));
    inputs.state = json!({"activeLayout":s.active_layout,"instance":open.map(|l|l.instance_id())});
    Ok(inputs)
}

/// Stored surround references consumed by rendering or validation, kept as private selector text.
pub(in crate::cmd::layout) fn element_selectors(kind: &ElementKind) -> Option<Value> {
    Some(match kind {
        ElementKind::MapFrame { map, theme, .. } => {
            let of: Vec<u32> = kind.extent_indicators().iter().map(|i| i.of).collect();
            json!({"map":map,"theme":theme,"extentOf":of})
        }
        ElementKind::Table { frame, layer, .. } => json!({"frame":frame,"layer":layer}),
        ElementKind::Chart { frame, layer, field, label, group, stack, .. } => {
            json!({"frame":frame,"layer":layer,"field":field,"label":label,"group":group,"stack":stack})
        }
        ElementKind::Legend {
            frame,
            exclude,
            layer_order,
            column_breaks,
            labels,
            class_labels,
            hidden_classes,
            headings,
            class_details,
            patches,
            ..
        } => {
            json!({"frame":frame,"exclude":exclude,"layerOrder":layer_order,"columnBreaks":column_breaks,"labels":labels,"classLabels":class_labels,"hiddenClasses":hidden_classes,"headings":headings,"classDetails":class_details,"patches":patches})
        }
        ElementKind::Colorbar { frame, layer, .. } => json!({"frame":frame,"layer":layer}),
        ElementKind::Bivariate(key) => json!({"frame":key.frame,"layer":key.layer}),
        ElementKind::Profile(p) => json!({"frame":p.frame,"layer":p.layer,"section":p.section,"fills":p.fills}),
        ElementKind::NorthArrow { frame, .. } | ElementKind::ScaleBar { frame, .. } => json!({"frame":frame}),
        _ => return None,
    })
}
