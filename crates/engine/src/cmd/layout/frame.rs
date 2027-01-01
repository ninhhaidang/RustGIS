//! Map frames: their grid, view and scale box.

use super::*;

/// The most points a polygon or lasso frame takes.
const MAX_FRAME_SHAPE_POINTS: usize = 10_000;

/// A map frame's `shape` as `p` gives it: a rectangle (none given), circle, ellipse, a polygon or
/// lasso of `points` in the frame's unit square, or the polygons of a layer of the frame's map
/// that a `where` picks (#3457), grown by a `buffer` of millimetres on the page (shrunk when it is
/// negative), an object `{"layer", "where"?, "selectedOnly"?, "buffer"?}`; `selectedOnly` takes only
/// its selected features (#5083).
pub(crate) fn frame_shape(p: &Value) -> Result<FrameShape, String> {
    if let Some(o) = p.get("shape").and_then(Value::as_object) {
        let layer = o.get("layer").and_then(Value::as_str).map(str::trim).filter(|l| !l.is_empty());
        let layer = layer
            .ok_or("shape is {\"layer\": name, \"where\"?: filter, \"selectedOnly\"?: true, \"buffer\"?: mm} when it is an object, and this one names no layer")?;
        let filter = match o.get("where") {
            None | Some(Value::Null) => None,
            Some(Value::String(w)) => Some(w.trim()).filter(|w| !w.is_empty()).map(str::to_string),
            Some(_) => return Err("a frame shape's where is a filter's text".into()),
        };
        let most = rustgis_map::layout::MAX_FRAME_SHAPE_BUFFER;
        let buffer = match o.get("buffer") {
            None | Some(Value::Null) => 0.0,
            Some(b) => b
                .as_f64()
                .filter(|b| b.abs() <= most)
                .ok_or_else(|| format!("a frame shape's buffer is millimetres on the page, from -{most} (inward) to {most} (outward)"))?,
        };
        let selected_only = match o.get("selectedOnly") {
            None | Some(Value::Null) => false,
            Some(v) => v.as_bool().ok_or("a frame shape's selectedOnly is true or false")?,
        };
        return Ok(FrameShape::Layer { layer: layer.to_string(), filter, buffer, selected_only });
    }
    Ok(match given_name(p, "shape", "rectangle, circle, ellipse, polygon or lasso, or {\"layer\": name}")?.unwrap_or("rectangle") {
        "rectangle" => FrameShape::Rectangle,
        "circle" => FrameShape::Circle,
        "ellipse" => FrameShape::Ellipse,
        "polygon" | "lasso" => {
            let given = p.get("points").and_then(Value::as_array);
            if let Some(a) = given
                && a.len() > MAX_FRAME_SHAPE_POINTS
            {
                return Err(format!("points has {} entries: a polygon or lasso frame takes at most {MAX_FRAME_SHAPE_POINTS}", a.len()));
            }
            let pts: Vec<(f64, f64)> = given
                .map(|a| {
                    a.iter()
                        .filter_map(|v| Some((v.get(0)?.as_f64()?, v.get(1)?.as_f64()?)))
                        .filter(|(u, v)| u.is_finite() && v.is_finite())
                        .map(|(u, v)| (u.clamp(0.0, 1.0), v.clamp(0.0, 1.0)))
                        .collect()
                })
                .unwrap_or_else(|| vec![(0.5, 0.0), (1.0, 0.38), (0.81, 1.0), (0.19, 1.0), (0.0, 0.38)]);
            if pts.len() < 3 {
                return Err("a polygon frame needs at least three points".into());
            }
            FrameShape::Polygon(pts)
        }
        o => return Err(format!("unknown frame shape '{o}'")),
    })
}

/// Says why the map frame `id` of the layout `li`, shaped by a layer's polygons (#3457), is drawn
/// as its rectangle, when its map gives it none to take, as a draw of it notes; else what thinning
/// their outline left out ([`rustgis_render::layout::frame_shape_lost`]). Polygons that lie outside
/// the frame, or are thinned at its scale, are said as it is drawn.
///
/// One pass over the layer's rows and each picked ring's corners once, kept (`Outline::of`) for the
/// draws that follow, which read it again only after the layer is edited; and a second when those
/// polygons are all too narrow for that outline, kept for them too. The desktop's layout view has
/// it done with the page's drawing, off its thread ([`super::checks`]).
pub(in crate::cmd::layout) fn say_frame_shape(s: &mut Session, li: usize, id: u32) {
    super::checks::say(s, li, id, ElementCheck::FrameShape);
}

/// [`say_frame_shape`] for frame `id` of `layout`, showing one of `maps`.
pub(in crate::cmd::layout) fn check_frame_shape(layout: &Layout, maps: &[Map], id: u32, say: &mut Said) {
    let Some(e) = layout.element(id) else { return };
    let ElementKind::MapFrame { map, shape: FrameShape::Layer { .. }, .. } = &e.kind else { return };
    let Some(m) = maps.iter().find(|m| m.is_called(map)) else { return };
    let name = if e.name.trim().is_empty() { "Map Frame" } else { e.name.as_str() };
    let Some(said) = rustgis_render::layout::frame_shape_lost(m, e) else { return };
    let (code, said) = match said {
        Err(why) => (
            rustgis_data::loss::LossCode::ChangedFrameShape,
            format!("{name}: the map frame is drawn as its rectangle, not shaped by the layer's polygons: {why}"),
        ),
        Ok(lost) => (rustgis_data::loss::LossCode::ApproximatedFrameShape, format!("{name}: {lost}")),
    };
    say.loss(code, said);
}

/// `"mapGraticule"`: `false` leaves the map's own graticule out of a frame (#3261), so this is
/// whether it is hidden; none when not given.
pub(in crate::cmd::layout) fn map_graticule_off(p: &Value) -> Result<Option<bool>, String> {
    match p.get("mapGraticule").filter(|v| !v.is_null()) {
        None => Ok(None),
        Some(v) => v.as_bool().map(|on| Some(!on)).ok_or_else(|| "mapGraticule is true or false".into()),
    }
}

/// `"theme"`: the theme of `map` a frame follows (#4887), as the map spells it; `null` for none.
/// None when not given.
pub(in crate::cmd::layout) fn frame_theme(map: &Map, p: &Value) -> Result<Option<Option<String>>, String> {
    let name = match p.get("theme") {
        None => return Ok(None),
        Some(Value::Null) => return Ok(Some(None)),
        Some(v) => v.as_str().map(str::trim).filter(|n| !n.is_empty()).ok_or("theme is a map theme's name, or null for none")?,
    };
    let theme = map.theme_index(name).and_then(|i| map.themes.get(i));
    theme.map(|t| Some(Some(t.name.clone()))).ok_or_else(|| format!("no map theme '{name}'"))
}

pub(in crate::cmd::layout) fn add_frame(s: &mut Session, p: &Value) -> CmdResult {
    let shape = frame_shape(p)?;
    let hide = map_graticule_off(p)?.unwrap_or(false);
    let shown = added_frame_map(s, p)?;
    let (map, follows) = (shown.name.clone(), frame_theme(shown, p)?.flatten());
    let i = index(s, p)?;
    let l = s.project.layouts.get(i).ok_or("no layout")?;
    let n = l.elements.len() as f64;
    let rect = place(p, l, (15.0 + n * 5.0, 25.0 + n * 5.0, l.width * 0.5, l.height * 0.5))?;
    let mut kind = frame_kind(s, &map, rect.2, shape);
    if let ElementKind::MapFrame { hide_graticule, theme, .. } = &mut kind {
        *hide_graticule = hide;
        *theme = follows;
    }
    let l = s.project.layouts.get_mut(i).ok_or("no layout")?;
    let first = l.first_frame();
    let id = l.add("Map Frame", rect, kind);
    // Placed past the page's edge, it is said (#3389).
    say_off_page(s, i, id);
    say_frame_shape(s, i, id);
    crate::cmd::themes::say_frame_theme(s, i, id);
    // The first frame decides the figures of the texts (#2853): a layout that had none reads them
    // from this one now, and what its map lacks is said.
    if first.is_none() {
        say_layout_text_statistics(s, i);
    }
    Ok(json!({"element": id}))
}

/// The map frame `p` gives as `frame` in `l`: its id or its name, and the layout's first frame
/// when it gives none.
///
/// A name is resolved as an element's is (#4398, #4407). A name no element has, an element that
/// isn't a map frame, and a `frame` that is neither an id nor text are errors, never the first
/// frame: taking that would draw a legend, scale bar or series from another map than the one
/// asked for, without a word.
pub(in crate::cmd::layout) fn frame_of(l: &Layout, p: &Value) -> Result<u32, String> {
    let id = match p.get("frame") {
        None | Some(Value::Null) => return l.first_frame().ok_or_else(|| "add a map frame first".to_string()),
        Some(Value::String(name)) => element_named(l, name)?,
        Some(_) => {
            let id = crate::cmd::uint(p, "frame").ok_or("frame must be a map frame's name or id")?;
            u32::try_from(id).map_err(|_| "no such frame")?
        }
    };
    match l.element(id).map(|e| &e.kind) {
        Some(ElementKind::MapFrame { .. }) => Ok(id),
        _ => Err(format!("element {id} isn't a map frame")),
    }
}

pub(in crate::cmd::layout) const ONLY_GRID_LABEL_SIZE: &str = "only grids take labelSize (a map frame's in its \"grid\" options)";

/// What a change of grid type in `p` cleared of `base`'s steps (#4067), for a notice with its loss
/// code: none when the type stays or the grid had no step of its own. A step the call gives itself
/// takes the old one's place, so it isn't lost; a null step is no step given ([`grid_params`]
/// reads it so), while a null step across asks for the step's.
pub(in crate::cmd::layout) fn cleared_steps(p: &Value, base: &Grid, new: &Grid) -> Option<crate::notice_text::NoticeText> {
    use crate::notice_text::NoticeText;
    if base.kind == new.kind {
        return None;
    }
    // In the old type's units: degrees for a graticule, its system's (map units: metres, feet...)
    // for a measured grid.
    let shown = |v: f64| match base.kind {
        GridKind::Graticule => format!("{v}\u{b0}"),
        GridKind::Measured => format!("{v} map units"),
    };
    let step = (base.step > 0.0 && p.get("step").is_none_or(Value::is_null)).then(|| shown(base.step));
    let across = base.step_y.filter(|_| p.get("stepY").is_none()).map(shown);
    let kind = NoticeText::term(match new.kind {
        GridKind::Graticule => "a graticule",
        GridKind::Measured => "a measured grid",
    });
    Some(match (step, across) {
        (Some(step), Some(across)) => NoticeText::format(
            "The grid is now {kind}, so its step of {step} and its step across of {across} are cleared, as degrees and map units don't carry over: it picks its own step",
            [("kind", kind), ("step", step.into()), ("across", across.into())],
        ),
        (Some(step), None) => NoticeText::format(
            "The grid is now {kind}, so its step of {step} is cleared, as degrees and map units don't carry over: it picks its own step",
            [("kind", kind), ("step", step.into())],
        ),
        (None, Some(across)) => NoticeText::format(
            "The grid is now {kind}, so its step across of {across} is cleared, as degrees and map units don't carry over: the lines across take its step",
            [("kind", kind), ("across", across.into())],
        ),
        (None, None) => return None,
    })
}

/// A grid with the options in `p` over `base`'s; a bad value is an error, leaving nothing changed.
pub(in crate::cmd::layout) fn grid_params(p: &Value, base: Grid) -> Result<Grid, String> {
    let mut g = base;
    // A graticule or a measured grid; a change of type without a step picks one, as degrees and
    // metres don't carry over.
    if let Some(v) = given_name(p, "type", "graticule or measured")? {
        let kind = GridKind::from_name(v).ok_or_else(|| format!("unknown grid type '{v}' (graticule or measured)"))?;
        if kind != g.kind {
            g.kind = kind;
            g.step = 0.0;
            g.step_y = None;
            // (MGRS labels are a measured grid's; a graticule doesn't keep them.)
            if kind == GridKind::Graticule {
                g.mgrs = false;
            }
        }
    }
    // A measured grid's coordinate system, projected ("" or null: the map's, else the UTM zone).
    match p.get("crs") {
        None => {}
        Some(Value::Null) => g.crs = None,
        Some(Value::String(c)) if c.trim().is_empty() => g.crs = None,
        Some(Value::String(c)) if c.trim().chars().count() > rustgis_map::layout::MAX_GRID_CRS => {
            return Err(format!("crs: at most {} characters", rustgis_map::layout::MAX_GRID_CRS));
        }
        Some(Value::String(c)) => {
            let crs =
                rustgis_data::raster::Crs::parse_coded(c.trim()).map_err(|e| rustgis_data::error::ErrorCode::with_context(&e, "crs"))?;
            if crs == rustgis_data::raster::Crs::Engineering {
                return Err(crate::cmd::ENGINEERING_GRID.into());
            }
            if crs.is_geographic() {
                return Err(format!(
                    "crs: {} is geographic; a measured grid needs a projected system (a graticule draws degrees)",
                    c.trim()
                ));
            }
            g.crs = Some(c.trim().to_string());
        }
        Some(_) => {
            return Err(rustgis_data::error::ErrorCode::InvalidParameter
                .message("crs must be a coordinate system (EPSG:25832, WKT or a PROJ string), or \"\""));
        }
    }
    if let Some(v) = b(p, "short") {
        g.short = v;
    }
    if let Some(pt) = text_size_param(p, "labelSize", GRID_LABEL_PT)? {
        g.label_size = pt;
    }
    g.halo = text_halo(p, g.halo)?;
    if let Some(v) = b(p, "mgrs") {
        if v && g.kind != GridKind::Measured {
            return Err("mgrs labels a measured grid: give \"type\": \"measured\" with it".into());
        }
        g.mgrs = v;
    }
    // MGRS names a WGS 84 UTM zone's squares, so a measured grid with them is in one.
    if g.mgrs
        && let Some(c) = g.crs.as_deref().filter(|c| !c.trim().is_empty() && rustgis_map::layout::utm_zone_of(c).is_none())
    {
        return Err(format!(
            "crs: MGRS labels need a WGS 84 UTM zone by its EPSG code (EPSG:32601–32660 north, 32701–32760 south), not {}; give none for the map's own zone, else the one at the frame's centre",
            rustgis_map::graticule::short_crs(c)
        ));
    }
    if let Some(v) = given_num(p, "step", "a number of degrees or metres")? {
        g.step = match g.kind {
            GridKind::Graticule => v.clamp(0.0, rustgis_map::layout::MAX_GRATICULE_STEP),
            // (0 picks one; a step below a metre is a metre.)
            GridKind::Measured if v <= 0.0 => 0.0,
            GridKind::Measured => v.clamp(rustgis_map::layout::MIN_MEASURED_STEP, rustgis_map::layout::MAX_MEASURED_STEP),
        };
    }
    // The step between the lines across: 0 or null takes the first step's again.
    if let Some(v) = p.get("stepY") {
        g.step_y = if v.is_null() {
            None
        } else {
            let v = given_num(p, "stepY", "a number of degrees or metres")?.unwrap_or(0.0);
            if v < 0.0 {
                return Err("stepY is a number of degrees or metres, 0 or more (0 or null: the same as step)".into());
            }
            match g.kind {
                _ if v <= 0.0 => None,
                GridKind::Graticule => Some(v.clamp(0.0, rustgis_map::layout::MAX_GRATICULE_STEP)),
                GridKind::Measured => Some(v.clamp(rustgis_map::layout::MIN_MEASURED_STEP, rustgis_map::layout::MAX_MEASURED_STEP)),
            }
        };
    }
    // An MGRS grid has one step both ways: a step across asked for with it is a mistake. One
    // already set is kept, not drawn while MGRS is on, and back when it is off (nothing is lost).
    if g.mgrs && p.get("stepY").is_some_and(|v| !v.is_null()) && g.step_y.is_some() {
        return Err("stepY: an MGRS grid has one step both ways".into());
    }
    g.color = color(p, "color", g.color)?;
    if let Some(v) = b(p, "labels") {
        g.labels = v;
    }
    if let Some(v) = given_name(p, "style", "lines, ticks or linesAndTicks")? {
        g.style = GridStyle::from_name(v).ok_or_else(|| format!("unknown grid style '{v}' (lines, ticks or linesAndTicks)"))?;
    }
    if let Some(v) = given_num(p, "tickLength", "a number of mm")? {
        g.tick_length = v.clamp(0.0, MAX_TICK_MM);
    }
    if let Some(v) = given_num(p, "width", "a number of points")? {
        g.width = v.clamp(0.0, MAX_GRID_WIDTH);
    }
    if let Some(v) = given_name(p, "format", "decimal or dms")? {
        g.format = CoordFormat::from_name(v).ok_or_else(|| format!("unknown format '{v}' (decimal or dms)"))?;
    }
    if let Some(v) = b(p, "hemisphere") {
        g.hemisphere = v;
    }
    if let Some(v) = p.get("edges") {
        g.edges = edges(v)?;
    }
    if let Some(o) = orientation_of(p, "labelOrientation")? {
        g.label_orientation = o;
    }
    if let Some(v) = given_name(p, "labelPosition", "inside or outside")? {
        g.label_position = LabelPosition::from_name(v).ok_or_else(|| format!("unknown labelPosition '{v}' (inside or outside)"))?;
    }
    Ok(g)
}

/// Labelled edges from `["top", "bottom", "left", "right"]` (any of them) or `"bottom,left"`.
pub(in crate::cmd::layout) fn edges(v: &Value) -> Result<GridEdges, String> {
    let names: Vec<String> = match v {
        Value::Array(a) => a.iter().map(|n| n.as_str().map(str::to_string).ok_or("edges are names")).collect::<Result<_, _>>()?,
        Value::String(t) => t.split(',').map(str::to_string).collect(),
        _ => return Err("edges is a list of top, bottom, left and right".into()),
    };
    let mut e = GridEdges { top: false, bottom: false, left: false, right: false };
    for n in names.iter().map(|n| n.trim().to_ascii_lowercase()).filter(|n| !n.is_empty()) {
        match n.as_str() {
            "top" => e.top = true,
            "bottom" => e.bottom = true,
            "left" => e.left = true,
            "right" => e.right = true,
            o => return Err(format!("unknown edge '{o}' (top, bottom, left or right)")),
        }
    }
    Ok(e)
}

/// The width (mm) of a publication's scale bar box (#1379), for a frame `frame_w` mm wide at
/// `scale` and `ground_per_pt` ground metres a point: the bar a box 30 % of the frame's width (25
/// mm at least) would draw sets its length and divisions, and the box is the narrowest that draws
/// that same bar (at least its length over the 85 % of a box the renderer gives a bar), its last
/// label included at the bar's text size, with every setting the bar has, as the renderer draws it
/// ([`crate::render::layout::scale_bar_box_width_pt`]), and holds the text written under it, which
/// takes `text_mm` ([`scale_text_mm`]).
pub(in crate::cmd::layout) fn scale_box_width(ground_per_pt: f64, frame_w_mm: f64, bar: &ElementKind, comma: bool, text_mm: f64) -> f64 {
    let (widest, pt_per_mm) = ((frame_w_mm * 0.3).max(25.0), rustgis_map::layout::PT_PER_MM);
    let bar_w = crate::render::layout::scale_bar_box_width_pt(ground_per_pt, widest * pt_per_mm, bar, comma, 1.5 * pt_per_mm)
        .map_or(widest, |w| w / pt_per_mm);
    bar_w.max(text_mm).min(widest)
}

/// The width (mm) a scale bar box gives the text under its bar, its tokens filled: its longest
/// line in `text_pt` points, bold or not, and a millimetre each side.
pub(in crate::cmd::layout) fn scale_text_mm(text: &str, text_pt: f64, bold: bool) -> f64 {
    text.lines().map(|line| crate::render::report::width_mm(line, text_pt as f32, bold)).fold(0.0, f64::max) + 2.0
}

/// The names a publication gives what it places over its map, which a scale bar box measured again
/// must stay off, a copy's number aside ([`unnumbered`], #4406).
const PLACED_OVER_MAP: [&str; 5] = ["Legend Box", "Locator", "Locator Inset", "Locator Globe", "North Arrow"];

/// `name` without the ` <digits>` tokens [`crate::cmd::numbered_within`] appends, one for each copy
/// made from it, so the name a publication gives an element is found again however often it has
/// been copied (#4406).
fn unnumbered(mut name: &str) -> &str {
    while let Some((base, number)) = name.rsplit_once(' ') {
        if base.is_empty() || number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
            break;
        }
        name = base;
    }
    name
}

/// How far outside a legend its own box may reach on a side: the publication insets the legend 2 mm
/// inside its box (`legend_pad = 2.0` in `cmd/layout/publication/mod.rs`), leaving 2 mm more for a
/// box drawn by hand (#4406).
const LEGEND_BOX_REACH_MM: f64 = 4.0;

/// A rounding, for a side that is on the legend's own rather than outside it.
const LEGEND_BOX_EPSILON_MM: f64 = 0.01;

/// `(x, y)` turned `degrees` clockwise about `(cx, cy)`: the turn
/// [`rustgis_map::layout::Element::unturned`] turns back, so a legend's box can be read in the
/// unturned frame of the box drawn round it, each turning about its own centre (#4406).
fn turned_about((x, y): (f64, f64), (cx, cy): (f64, f64), degrees: f64) -> (f64, f64) {
    if degrees == 0.0 {
        return (x, y);
    }
    let (sin, cos) = degrees.to_radians().sin_cos();
    let (dx, dy) = (x - cx, y - cy);
    (cx + dx * cos - dy * sin, cy + dx * sin + dy * cos)
}

/// What a publication places over its map, which a scale bar box measured again must stay off, as
/// a notice names it: `None` for anything else. A kind says what it is for a north arrow, a legend,
/// a locator (a map frame that outlines another frame) and the legend's box, a rectangle named as
/// the publication names it or hugging the legend (#4406); any other kind is one of
/// [`PLACED_OVER_MAP`] by the name it was given, a copy's number aside, as it always was: a name is
/// the user's to change (#4398), so kind and name are each asked. The name still says which one.
fn placed_over_map(l: &Layout, e: &rustgis_map::layout::Element) -> Option<String> {
    let what = |e: &rustgis_map::layout::Element| e.name.to_lowercase().replace(" box", "");
    // A rectangle hugging a legend is the box drawn round it; one reaching further is a banner,
    // veil or frame of the user's own, which the scale bar has always grown over.
    let hugs_legend = |boxed: &rustgis_map::layout::Element| {
        let (bx, by, bw, bh) = boxed.background_box();
        let (br, bb) = (bx + bw, by + bh);
        // A side outside the legend's own, or on it, by no more than the reach; the reach itself
        // takes the rounding of the turn and the unturn.
        let starts = |b: f64, l: f64| b <= l + LEGEND_BOX_EPSILON_MM && b >= l - LEGEND_BOX_REACH_MM - LEGEND_BOX_EPSILON_MM;
        let ends = |b: f64, l: f64| b >= l - LEGEND_BOX_EPSILON_MM && b <= l + LEGEND_BOX_REACH_MM + LEGEND_BOX_EPSILON_MM;
        l.elements.iter().filter(|x| matches!(x.kind, ElementKind::Legend { .. })).any(|legend| {
            let (lx, ly, lw, lh) = legend.background_box();
            let centre = (legend.x + legend.w / 2.0, legend.y + legend.h / 2.0);
            // Its box read in the rectangle's own unturned frame: each corner turned with the
            // legend, then through the rectangle, as the two turn about their own centres.
            let corners = [(lx, ly), (lx + lw, ly), (lx, ly + lh), (lx + lw, ly + lh)]
                .map(|p| turned_about(p, centre, legend.rotation()))
                .map(|(x, y)| boxed.unturned(x, y));
            let (min_x, max_x) = corners.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), p| (lo.min(p.0), hi.max(p.0)));
            let (min_y, max_y) = corners.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), p| (lo.min(p.1), hi.max(p.1)));
            starts(bx, min_x) && ends(br, max_x) && starts(by, min_y) && ends(bb, max_y)
        })
    };
    match &e.kind {
        ElementKind::NorthArrow { .. } => Some("north arrow".to_string()),
        ElementKind::Legend { .. } => Some(what(e)),
        ElementKind::MapFrame { extent_of, more_extents, .. } if extent_of.is_some() || !more_extents.is_empty() => {
            Some(e.name.to_lowercase())
        }
        ElementKind::Rectangle { .. } if unnumbered(&e.name) == "Legend Box" || hugs_legend(e) => Some(what(e)),
        _ if PLACED_OVER_MAP.contains(&unnumbered(&e.name)) => Some(what(e)),
        _ => None,
    }
}

/// What a publication's scale bar box is measured from: its frame (id, map, centre, scale, width),
/// its bar (id, and the bar as it is set: every setting changes its labels or their room) and the
/// text under the bar (id, text, whether its marks are read, size, boldness, case).
#[derive(Clone)]
pub(in crate::cmd::layout) struct BoxBasis {
    pub(in crate::cmd::layout) frame: u32,
    pub(in crate::cmd::layout) map: String,
    pub(in crate::cmd::layout) center: Coord,
    pub(in crate::cmd::layout) scale: f64,
    pub(in crate::cmd::layout) frame_w: f64,
    pub(in crate::cmd::layout) bar_id: u32,
    pub(in crate::cmd::layout) bar: ElementKind,
    pub(in crate::cmd::layout) text_id: u32,
    pub(in crate::cmd::layout) text: String,
    pub(in crate::cmd::layout) markup: bool,
    /// Its dynamic text is drawn as typed (#5303).
    pub(in crate::cmd::layout) literal: bool,
    pub(in crate::cmd::layout) size: f64,
    pub(in crate::cmd::layout) bold: bool,
    pub(in crate::cmd::layout) case: TextCase,
}

/// The width (mm) the box gives the text under a publication's scale bar ([`scale_text_mm`]) as the
/// page draws it from `b`: `{scale}` filled as `layout.publication` fills it, the other tokens from
/// the frame's map, then in its case; of one whose marks are read (#5198), each part in its weight.
fn basis_text_mm(l: &Layout, m: &rustgis_map::Map, b: &BoxBasis) -> f64 {
    let info = crate::render::layout::PageInfo { page: 1, pages: 1, page_name: String::new() };
    let cam = rustgis_map::layout::frame_camera(m, b.center, b.scale, 0.0, 0.0);
    let ratio = crate::render::layout::scale_ratio_text(b.scale, l.decimal_comma);
    let filled = |t: &str| match b.literal {
        true => t.to_string(),
        false => crate::render::layout::expand(&t.replace("{scale}", &ratio), l, &info, Some((m, cam))),
    };
    if !b.markup {
        return scale_text_mm(&b.case.kept().apply(filled(&b.text)), b.size, b.bold);
    }
    // The parts as the page fills them in, in one pass over a layer's figures.
    let mut lines = vec![0.0];
    for part in crate::render::layout::filled_parts(&b.text, filled) {
        for (i, line) in b.case.kept().apply(part.text).split('\n').enumerate() {
            if i > 0 {
                lines.push(0.0);
            }
            let wide = crate::render::report::width_mm(
                line.trim_end_matches('\r'),
                part.look.size.unwrap_or(b.size as f32),
                b.bold || part.look.bold,
            );
            if let Some(last) = lines.last_mut() {
                *last += wide;
            }
        }
    }
    lines.into_iter().fold(0.0, f64::max) + 2.0
}

/// The automatic width (mm) of a publication's scale bar box measured from `b`: the one
/// `layout.publication` gives it for that frame, bar and text.
pub(in crate::cmd::layout) fn basis_width(l: &Layout, m: &rustgis_map::Map, b: &BoxBasis) -> f64 {
    let ground_per_pt = m.ground_res_at(&rustgis_map::layout::frame_camera(m, b.center, b.scale, 0.0, 0.0));
    scale_box_width(ground_per_pt, b.frame_w, &b.bar, l.decimal_comma, basis_text_mm(l, m, b))
}

/// The automatic width (mm) of layout `li`'s publication scale bar box as things are now.
#[cfg(test)]
pub(crate) fn scale_box_auto(s: &Session, li: usize) -> Option<f64> {
    let b = scale_box_basis(s, li)?;
    let l = s.project.layouts.get(li)?;
    let ElementKind::MapFrame { map, .. } = &l.element(b.frame)?.kind else { return None };
    let m = s.project.maps.iter().find(|m| m.is_called(map))?;
    Some(basis_width(l, m, &b))
}

/// The basis of a layout's publication scale bar box as it is now (#1379); `None` without one.
pub(in crate::cmd::layout) fn scale_box_basis(s: &Session, li: usize) -> Option<BoxBasis> {
    let l = s.project.layouts.get(li)?;
    let named = |name: &str| l.elements.iter().find(|e| e.name == name);
    let (bar, written) = (named("Scale Bar")?, named("Scale")?);
    let (ElementKind::ScaleBar { frame, .. }, ElementKind::Text { text, size, bold, case, markup, literal, .. }) =
        (&bar.kind, &written.kind)
    else {
        return None;
    };
    let fr = l.element(*frame)?;
    let ElementKind::MapFrame { map, center, scale, .. } = &fr.kind else { return None };
    Some(BoxBasis {
        frame: *frame,
        map: map.clone(),
        center: *center,
        scale: *scale,
        frame_w: fr.w,
        bar_id: bar.id,
        bar: bar.kind.clone(),
        text_id: written.id,
        text: text.clone(),
        markup: *markup,
        literal: *literal,
        size: *size,
        bold: *bold,
        case: *case,
    })
}

/// A map frame `frame` of the layout `li` drawn at another view: a publication's scale bar box of
/// it measured again from `basis` ([`refit_scale_box`], #1379), then the scale bars of the frame
/// whose labels no longer fit told, one notice a kind (#2581), as their lengths and labels follow
/// the frame's scale.
pub(in crate::cmd::layout) fn frame_view_changed(s: &mut Session, li: usize, frame: u32, basis: Option<&BoxBasis>) {
    if let Some(basis) = basis.filter(|b| b.frame == frame) {
        refit_scale_box(s, li, basis);
    }
    let bars: Vec<u32> = s.project.layouts.get(li).map_or_else(Vec::new, |l| {
        l.elements.iter().filter(|e| matches!(e.kind, ElementKind::ScaleBar { frame: f, .. } if f == frame)).map(|e| e.id).collect()
    });
    // A profile at the frame's scale is as wide as that says now (#5194).
    if let Some(l) = s.project.layouts.get_mut(li) {
        l.fit_scale_widths();
    }
    // A bar of asked divisions grows or shrinks with the frame's scale (#3741).
    super::text::say_bars_needed_width(s, li, &bars);
    let losses = text_fit_losses(s, li, &bars);
    for said in rustgis_render::layout::scale_bar_fit_notices(&losses) {
        s.warn(said);
    }
}

/// A publication's scale bar box measured again after its frame's scale, width, centre or map
/// changed (#1379, #2581), each measured on its own map and centre:
/// the "Scale Box", the "Scale Bar" of `frame` and the "Scale" under it, as a publication lays
/// them out (one place, one width, none locked), take the width that bar and the text under it
/// (its tokens filled as the page draws them, measured as drawn) now need, kept on the side of the
/// frame they are nearer, the text measured in its case. A layout without them, with them moved
/// apart, with that text spaced out or in another font, naming a map series page (which differs
/// from page to page), or of a frame other than the first (whose map the page fills the text
/// from) is left as it is; so is a text longer than the widest box a publication gives. Only a
/// box as wide as `before` (what it was measured from before the change: its frame, bar and text)
/// is measured again: one set by hand keeps its width. A change to the text under the bar or to
/// anything of the bar's that changes its labels or their room (its units, divisions, text size,
/// subdivisions, divisions before zero, labels, unit label and where it sits, decimals, fit or font)
/// measures it again too, with every setting the bar has. A box that would then newly cover the
/// legend's box, a legend, a locator or a north arrow — told by their kinds, or by the names a
/// publication gives them, a copy's number aside ([`placed_over_map`]) — stays as it was, which is
/// said.
pub(in crate::cmd::layout) fn refit_scale_box(s: &mut Session, li: usize, before: &BoxBasis) {
    let frame = before.frame;
    let Some(now) = scale_box_basis(s, li).filter(|b| b.frame == frame) else { return };
    let Some(l) = s.project.layouts.get(li) else { return };
    let Some(fr) = l.element(frame) else { return };
    // Each basis measured on its own map: a frame given another map fills the text from it.
    let map_of = |b: &BoxBasis| s.project.maps.iter().find(|m| m.is_called(&b.map));
    let (Some(m), Some(was)) = (map_of(&now), map_of(before)) else { return };
    let named = |name: &str| l.elements.iter().find(|e| e.name == name);
    let (Some(boxed), Some(bar), Some(text)) = (named("Scale Box"), named("Scale Bar"), named("Scale")) else { return };
    let (ElementKind::ScaleBar { frame: of, .. }, ElementKind::Text { text: written, letter_spacing, font, font_name, .. }) =
        (&bar.kind, &text.kind)
    else {
        return;
    };
    if *letter_spacing != 0.0
        || *font != FontFamily::Sans
        || font_name.is_some()
        || (l.series.is_some() && !now.literal && written.contains("{page"))
        || l.first_frame() != Some(frame)
    {
        return;
    }
    let together = [bar, text].iter().all(|e| (e.x - boxed.x).abs() < 1e-6 && (e.w - boxed.w).abs() < 1e-6 && !e.locked);
    if *of != frame || !together || boxed.locked {
        return;
    }
    // A text longer than the widest box a publication gives: a width set by hand for it is kept.
    if basis_text_mm(l, m, &now) > (fr.w * 0.3).max(25.0) {
        return;
    }
    // The width the box had from its basis before the change: another one was set by hand.
    if (boxed.w - basis_width(l, was, before)).abs() > 0.01 {
        return;
    }
    let w = basis_width(l, m, &now);
    let x = if boxed.x + boxed.w / 2.0 > fr.x + fr.w / 2.0 { boxed.x + boxed.w - w } else { boxed.x };
    let covers = |(x, w): (f64, f64), e: &rustgis_map::layout::Element| {
        let (ex, ey, ew, eh) = e.bounds();
        x < ex + ew && ex < x + w && boxed.y < ey + eh && ey < boxed.y + boxed.h
    };
    let newly = l
        .elements
        .iter()
        .filter_map(|e| placed_over_map(l, e).map(|what| (e, what)))
        .find(|(e, _)| e.visible && covers((x, w), e) && !covers((boxed.x, boxed.w), e))
        .map(|(_, what)| what);
    if let Some(what) = newly {
        s.notify(
            format!("the scale bar's box would now cover the {what}, so it is left as it was: move or widen it by hand, or make the layout again with layout.publication"),
            false,
        );
        return;
    }
    let ids = [boxed.id, bar.id, text.id];
    if let Some(l) = s.project.layouts.get_mut(li) {
        for id in ids {
            if let Some(e) = l.element_mut(id) {
                (e.x, e.w) = (x, w);
            }
        }
    }
}

/// Points a frame at an extent.
pub(in crate::cmd::layout) fn set_frame(s: &mut Session, li: usize, frame: u32, e: &Extent) -> Result<(), String> {
    let l = s.project.layouts.get(li).ok_or("no layout")?;
    let el = l.element(frame).ok_or("no such frame")?;
    let (w, h) = (el.w, el.h);
    let ElementKind::MapFrame { map, .. } = &el.kind else { return Err("that isn't a map frame".into()) };
    let m = s.project.maps.iter().find(|m| m.is_called(map)).ok_or_else(|| format!("no map '{map}'"))?;
    let (c, sc) = fit_scale(m, e, w, h).ok_or("nothing to zoom to")?;
    if let Some(ElementKind::MapFrame { center, scale, .. }) =
        s.project.layouts.get_mut(li).and_then(|l| l.element_mut(frame)).map(|e| &mut e.kind)
    {
        *center = c;
        *scale = sc;
    }
    Ok(())
}

/// The map (its position) and layers a frame zoom fits to ("full" or "layer"), whose shown
/// extent a layer read in place measures ([`crate::cmd::shown`]). `None` for any other zoom, or
/// one the command refuses.
pub(crate) fn frame_zoom_layers(s: &Session, p: &Value) -> Option<(usize, Vec<u32>)> {
    let l = s.project.layouts.get(index(s, p).ok()?)?;
    let frame = zoom_frame(l, p).ok()?;
    unlocked(l, frame).ok()?;
    let m = frame_map(s, l, frame).ok()?;
    let ids = match ps(p, "to").unwrap_or("view") {
        "full" => {
            let shown = frame_shown(s, l, frame).ok()?;
            shown.layers.iter().filter(|x| shown.shows(x)).map(|x| x.id).collect()
        }
        "layer" => vec![crate::cmd::given_layer(m, p, "layer")?.ok()?.id],
        _ => return None,
    };
    Some((s.project.maps.iter().position(|x| std::ptr::eq(x, m))?, ids))
}

/// The map (its identity) the frame Zoom Frame with `p` zooms shows.
pub(crate) fn frame_zoom_map(s: &Session, p: &Value) -> Option<u64> {
    let (li, frame) = frame_zoom_target(s, p).ok()?;
    let l = s.project.layouts.get(li)?;
    frame_map(s, l, frame).ok().map(rustgis_map::Map::instance_id)
}

/// The layout (its index) and the map frame Zoom Frame with `p` zooms, to pin them while it
/// measures off the window thread.
pub(crate) fn frame_zoom_target(s: &Session, p: &Value) -> Result<(usize, u32), String> {
    let li = index(s, p)?;
    let l = s.project.layouts.get(li).ok_or("no layout")?;
    Ok((li, zoom_frame(l, p)?))
}

/// The layout `p` names, its map frame (`frame`, else its first) and a detached copy of the map the
/// frame shows, for `labels.report` to place the frame's labels on a thread of its own.
pub(crate) fn frame_for_labels(s: &Session, p: &Value) -> Result<(Layout, rustgis_map::layout::Element, rustgis_map::Map), String> {
    let (li, frame) = frame_zoom_target(s, p)?;
    let l = s.project.layouts.get(li).ok_or("no layout")?;
    let map = frame_shown(s, l, frame)?.detached();
    let e = l.element(frame).ok_or("no such frame")?.clone();
    Ok((l.clone(), e, map))
}

pub(in crate::cmd::layout) fn frame_zoom(s: &mut Session, p: &Value) -> CmdResult {
    // Measured ahead, the layout it was asked for, found by its identity.
    let li = match crate::cmd::shown::measure(s, "layout.frameZoom", p)? {
        Some(li) => li,
        None => index(s, p)?,
    };
    let basis = scale_box_basis(s, li);
    let l = s.project.layouts.get(li).ok_or("no layout")?;
    let frame = zoom_frame(l, p)?;
    unlocked(l, frame)?;
    let m = frame_map(s, l, frame)?;
    match ps(p, "to").unwrap_or("view") {
        "view" => {
            let w = l.element(frame).map(|e| e.w).unwrap_or(100.0);
            let ground_w = s.view_size.0 * m.ground_res();
            let (c, sc) = (
                m.center_lonlat(),
                (ground_w / (w / 1000.0)).clamp(rustgis_map::layout::MIN_FRAME_SCALE, rustgis_map::layout::MAX_FRAME_SCALE),
            );
            let (b, t) = view_turn(s);
            if let Some(ElementKind::MapFrame { center, scale, bearing, pitch, .. }) =
                s.project.layouts.get_mut(li).and_then(|l| l.element_mut(frame)).map(|e| &mut e.kind)
            {
                *center = c;
                *scale = sc;
                (*bearing, *pitch) = (b, t);
            }
        }
        "full" => {
            let e = frame_shown(s, l, frame)?.shown_extent();
            set_frame(s, li, frame, &e)?;
        }
        "selection" => {
            let e = m.selection_extent();
            set_frame(s, li, frame, &e)?;
        }
        "layer" => {
            let e = crate::cmd::given_layer(m, p, "layer").ok_or("layer is required")??.shown_extent();
            set_frame(s, li, frame, &e)?;
        }
        o => return Err(format!("unknown zoom '{o}'")),
    }
    frame_view_changed(s, li, frame, basis.as_ref());
    super::profile::say_profiles_unscaled(s, li, frame);
    Ok(json!({"element": frame}))
}

/// The frame `element` gives, else the one `frame` gives (a null `element` is not given, so it
/// never hides a named `frame`): an id or a name either way ([`frame_of`]).
pub(in crate::cmd::layout) fn zoom_frame(l: &Layout, p: &Value) -> Result<u32, String> {
    match p.get("element") {
        // Refused by the key it came in, not as a `frame`.
        Some(element) if !element.is_null() && !element.is_string() && crate::cmd::uint(p, "element").is_none() => {
            Err("element must be a map frame's name or id".into())
        }
        Some(element) if !element.is_null() => frame_of(l, &json!({"frame": element})),
        _ => frame_of(l, p),
    }
}
