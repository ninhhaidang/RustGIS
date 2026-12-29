//! A raster's profile beside its map frame (#2863 part 2): what `layout.addElement` and
//! `layout.update` read for one, and what they say of it.

use rustgis_map::layout::{
    HIGHLIGHT_COLOUR, MAX_HIGHLIGHT_KM, MAX_PROFILE_BAND, MAX_PROFILE_TEXT, MIN_ELEMENT_MM, PROFILE_EXAGGERATIONS, PROFILE_GAP,
    PROFILE_GAPS, PROFILE_LINE_WIDTHS, PROFILE_THICKNESS, PROFILE_THICKNESSES, Profile, ProfileFills, ProfileHighlight, ProfileSide,
};

use super::*;

/// The keys of a profile's own, which `layout.addElement` and `layout.update` read.
const PROFILE_KEYS: &[&str] = &[
    "section",
    "layer",
    "band",
    "side",
    "gap",
    "thickness",
    "title",
    "unit",
    "lineColor",
    "lineWidth",
    "fill",
    "fills",
    "highlight",
    "min",
    "max",
    "units",
    "guides",
    "color",
    "exaggeration",
    "scale",
];
/// What places a profile beside its frame, which one along a section over the ground has not.
const ATTACHED_KEYS: [&str; 3] = ["side", "gap", "thickness"];
/// What `layout.addElement` reads for a profile, besides [`PROFILE_KEYS`].
const ADD_PROFILE_KEYS: &[&str] = &["layout", "kind", "frame", "background", "rotation"];
/// What `layout.update` reads for a profile, besides [`PROFILE_KEYS`]: `x`, `y`, `w` and `h` as its
/// gap and thickness ([`Profile::take_rect`]).
const UPDATE_PROFILE_KEYS: &[&str] = &["layout", "element", "name", "visible", "locked", "background", "rotation", "x", "y", "w", "h"];

/// Whether element `id` of layout `li` is a profile.
pub(in crate::cmd::layout) fn is_profile(s: &Session, li: usize, id: u32) -> bool {
    s.project.layouts.get(li).and_then(|l| l.element(id)).is_some_and(|e| e.kind.is_profile())
}

/// A frame's map, its section lines and its box (x, y, w, h in mm).
fn frame_parts<'a>(s: &'a Session, l: &'a Layout, frame: u32) -> Result<(&'a Map, &'a [Section], (f64, f64, f64, f64)), String> {
    let e = l.element(frame).ok_or_else(|| format!("no element {frame}"))?;
    let ElementKind::MapFrame { map, sections, .. } = &e.kind else {
        return Err(format!("element {frame} isn't a map frame"));
    };
    let m = s.project.maps.iter().find(|m| m.is_called(map)).ok_or_else(|| format!("no map '{map}'"))?;
    Ok((m, sections, (e.x, e.y, e.w, e.h)))
}

/// Why `layer` can't be profiled, if it can't: a profile reads a raster held whole, as a remote or
/// tiled one read in place gives only the overview drawn, which changes with the scale.
fn not_held_whole(layer: &rustgis_map::Layer) -> Option<String> {
    let rl = layer.raster.as_ref()?;
    let why = if rl.in_place || rl.tiled {
        "is read in place, a part at a time"
    } else if rl.data.as_ref().is_some_and(|pixels| pixels.whole().is_none()) {
        "holds only an overview of its file"
    } else {
        return None;
    };
    Some(format!("'{}' {why}: a profile reads a raster held whole", layer.name))
}

/// The raster layer of `map` named `name` (any case), as the map spells it, if a profile can read it.
fn profile_layer(map: &Map, name: &str) -> Result<String, String> {
    let layer =
        map.layer_by_name(name).filter(|l| l.is_raster()).ok_or_else(|| format!("no raster layer '{}' in {}", name.trim(), map.name))?;
    match not_held_whole(layer) {
        Some(why) => Err(why),
        None => Ok(layer.name.clone()),
    }
}

/// The top raster the map shows that a profile can read: a new profile's layer unless given one.
fn first_profile_layer(map: &Map) -> Result<String, String> {
    let found = map.layers.iter().filter(|l| l.is_raster() && map.shows(l)).find(|l| not_held_whole(l).is_none());
    found.map(|l| l.name.clone()).ok_or_else(|| format!("{} shows no raster a profile can read: give a layer", map.name))
}

/// The bands of `map`'s layer `name` when its pixels are read.
fn bands_of(map: &Map, name: &str) -> Option<usize> {
    map.layer_by_name(name)
        .and_then(|l| l.raster.as_ref())
        .and_then(|r| r.preview_ok("checking the profile's full-resolution input requirements"))
        .map(|r| r.bands.len())
}

/// A profile's `fills` as given in `v` over `base`'s, its layer a polygon layer of `map`.
fn fills_param(map: &Map, v: &Value, base: Option<ProfileFills>) -> Result<ProfileFills, String> {
    const SHAPE: &str = "fills is {\"layer\": a polygon layer, \"field\"?: one of its fields, \"labels\"?: true or false}, or null";
    let given = v.as_object().ok_or(SHAPE)?;
    if let Some(k) = given.keys().find(|k| !["layer", "field", "labels"].contains(&k.as_str())) {
        return Err(format!("fills takes no \"{k}\": {SHAPE}"));
    }
    let new_layer = given_layer_in(map, v, "a polygon layer's name")?;
    let other = new_layer.zip(base.as_ref()).is_some_and(|(n, b)| !n.trim().eq_ignore_ascii_case(&b.layer));
    let mut fills = base.unwrap_or(ProfileFills { layer: String::new(), field: None, labels: false });
    let name = new_layer.unwrap_or(&fills.layer).to_string();
    if name.trim().is_empty() {
        return Err(SHAPE.into());
    }
    let layer = map.layer_by_name(&name).ok_or_else(|| format!("no layer '{}' in {}", name.trim(), map.name))?;
    if layer.is_raster() || layer.graphics || layer.geometry_type() != rustgis_data::GeometryType::Polygon {
        return Err(format!("'{}' isn't a polygon layer: fills takes one", layer.name));
    }
    if layer.source.as_ref().is_some_and(|s| s.chunk_source().is_some()) {
        return Err(format!("'{}' is read in place, a part at a time: fills reads a layer held whole", layer.name));
    }
    fills.layer = layer.name.clone();
    // Another layer's field isn't this one's.
    if other {
        fills.field = None;
    }
    match given.get("field") {
        None => {}
        Some(Value::Null) => fills.field = None,
        Some(Value::String(f)) => {
            let i = layer.dataset.field_index(f).ok_or_else(|| format!("'{}' has no field '{f}'", layer.name))?;
            fills.field = layer.dataset.fields.get(i).map(|f| f.name.clone());
        }
        Some(_) => return Err(SHAPE.into()),
    }
    match given.get("labels").filter(|v| !v.is_null()) {
        None => {}
        Some(Value::Bool(v)) => fills.labels = *v,
        Some(_) => return Err(SHAPE.into()),
    }
    Ok(fills)
}

/// A profile's `highlight` as given in `v` over `base`'s, saying in `held` what was held.
fn highlight_param(v: &Value, base: Option<ProfileHighlight>, held: &mut Vec<String>) -> Result<ProfileHighlight, String> {
    const SHAPE: &str = "highlight is {\"from\": km from A, \"to\": km from A, \"color\"?: a colour, \"label\"?: text}, or null";
    let given = v.as_object().ok_or(SHAPE)?;
    if let Some(k) = given.keys().find(|k| !["from", "to", "color", "label"].contains(&k.as_str())) {
        return Err(format!("highlight takes no \"{k}\": {SHAPE}"));
    }
    let mut km = |k: &str, kept: Option<f64>| -> Result<f64, String> {
        let Some(n) = given_num(v, k, "a number of km from A")? else { return kept.ok_or_else(|| SHAPE.to_string()) };
        let in_range = n.clamp(0.0, MAX_HIGHLIGHT_KM);
        if in_range != n {
            held.push(format!("highlight {k} {n} held to {in_range} (0 to {MAX_HIGHLIGHT_KM} km)"));
        }
        Ok(in_range)
    };
    let (from, to) = (km("from", base.as_ref().map(|h| h.from))?, km("to", base.as_ref().map(|h| h.to))?);
    if from >= to {
        return Err(format!("highlight from ({from} km) isn't before to ({to} km)"));
    }
    let (colour, mut label) = base.map_or((HIGHLIGHT_COLOUR, String::new()), |h| (h.color, h.label));
    if let Some(t) = given_name(v, "label", "text")? {
        let t = crate::cmd::within("label", "a highlight's label", t, MAX_PROFILE_TEXT)?;
        if t.contains(['\n', '\r']) {
            return Err("label is one line".into());
        }
        label = t.trim().to_string();
    }
    Ok(ProfileHighlight { from, to, color: color(v, "color", colour)?, label })
}

/// A number given as `k`, or null for none, when `p` has it: `Some(None)` for null.
fn number_or_null(p: &Value, k: &str) -> Result<Option<Option<f64>>, String> {
    match p.get(k) {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(v) => v.as_f64().filter(|v| v.is_finite()).map(|v| Some(Some(v))).ok_or_else(|| format!("{k} is a number, or null")),
    }
}

/// A profile with the options in `p` over `base`'s, in layout `l`, and what was held to its limits;
/// a bad value is an error, leaving nothing changed.
fn profile_params(s: &Session, l: &Layout, p: &Value, mut base: Profile) -> Result<(Profile, Vec<String>), String> {
    let (map, sections, _) = frame_parts(s, l, base.frame)?;
    let mut held = Vec::new();
    if let Some(n) = given_name(p, "section", "a section line's name")? {
        let found = Section::find(sections, n).and_then(|i| sections.get(i));
        base.section = found.map(|s| s.name.clone()).ok_or_else(|| format!("the frame has no section line '{}'", n.trim()))?;
    }
    let line = Section::find(sections, &base.section).and_then(|i| sections.get(i)).map(|s| &s.line);
    if line.is_some_and(|line| line.path().is_some()) {
        if let Some(k) = ATTACHED_KEYS.iter().find(|k| gives(p, k)) {
            return Err(format!("a profile of a section over the ground takes no \"{k}\": place it with x, y, w and h (mm)"));
        }
        base.side = ProfileSide::Bottom;
    }
    match given_name(p, "side", "bottom, top, left or right")? {
        Some(v) => {
            let side = ProfileSide::from_name(v).ok_or_else(|| format!("unknown side '{v}' (bottom, top, left or right)"))?;
            if let Some(line) = line.filter(|line| !side.suits(line)) {
                let sides = if side.is_horizontal() { "left or right" } else { "bottom or top" };
                return Err(format!("a profile of a {} section line goes {sides} of its frame", line.code()));
            }
            base.side = side;
        }
        // Moved to a line running the other way, it goes to that line's side.
        None => {
            if let Some(line) = line.filter(|line| !base.side.suits(line)) {
                base.side = ProfileSide::default_for(line);
            }
        }
    }
    let free = line.is_some_and(|line| line.path().is_some());
    match p.get("scale") {
        None => {
            // Moved beside its frame, it is at the map's scale as that is. (One whose section is
            // gone keeps it for the line that takes its place.)
            if base.frame_scale && line.is_some() && !free {
                base.frame_scale = false;
                held.push(SCALE_DROPPED.to_string());
            }
        }
        Some(Value::Null) => base.frame_scale = false,
        Some(Value::String(v)) if v.trim().eq_ignore_ascii_case("frame") => {
            if !free {
                return Err("\"scale\": \"frame\" is for a profile of a line or path section: beside its frame a profile is already at the map's scale".into());
            }
            base.frame_scale = true;
        }
        Some(_) => return Err("scale is \"frame\", or null".into()),
    }
    if let Some(n) = given_layer_in(map, p, "a raster layer's name")? {
        base.layer = profile_layer(map, n)?;
    }
    if let Some(v) = given_num(p, "band", "a band number from 1")? {
        if v.fract() != 0.0 || v < 1.0 || v > f64::from(MAX_PROFILE_BAND) {
            return Err(format!("band is a whole number from 1 to {MAX_PROFILE_BAND}"));
        }
        base.band = v as u32;
    }
    // Only a band or layer given is checked: one left on a band its raster lost still takes the rest.
    if let Some(n) = bands_of(map, &base.layer).filter(|n| base.band as usize > *n && (gives(p, "band") || gives(p, "layer"))) {
        return Err(format!("'{}' has {n} band(s): band is 1 to {n}", base.layer));
    }
    let mut mm = |k: &str, range: (f64, f64), v: &mut f64| -> Result<(), String> {
        if let Some(n) = given_num(p, k, "a number of mm")? {
            let kept = n.clamp(range.0, range.1);
            if kept != n {
                held.push(format!("{k} {n} held to {kept} ({} to {} mm)", range.0, range.1));
            }
            *v = kept;
        }
        Ok(())
    };
    mm("gap", PROFILE_GAPS, &mut base.gap)?;
    mm("thickness", PROFILE_THICKNESSES, &mut base.thickness)?;
    for (k, text) in [("title", &mut base.title), ("unit", &mut base.unit)] {
        if let Some(t) = given_name(p, k, "text")? {
            let t = crate::cmd::within(k, "a profile's title or unit", t, MAX_PROFILE_TEXT)?;
            if t.contains(['\n', '\r']) {
                return Err(format!("{k} is one line"));
            }
            *text = t.trim().to_string();
        }
    }
    base.line_color = color(p, "lineColor", base.line_color)?;
    if let Some(w) = given_num(p, "lineWidth", "a number of points")? {
        let kept = w.clamp(PROFILE_LINE_WIDTHS.0, PROFILE_LINE_WIDTHS.1);
        if kept != w {
            held.push(format!("lineWidth {w} held to {kept} ({} to {} points)", PROFILE_LINE_WIDTHS.0, PROFILE_LINE_WIDTHS.1));
        }
        base.line_width = kept;
    }
    match p.get("fill") {
        None => {}
        Some(Value::Null) => base.fill = None,
        Some(_) => base.fill = Some(color(p, "fill", base.line_color)?),
    }
    match p.get("fills") {
        None => {}
        Some(Value::Null) => base.fills = None,
        Some(v) => base.fills = Some(fills_param(map, v, base.fills.take())?),
    }
    match p.get("highlight") {
        None => {}
        Some(Value::Null) => base.highlight = None,
        Some(v) => base.highlight = Some(highlight_param(v, base.highlight.take(), &mut held)?),
    }
    if let Some(v) = number_or_null(p, "min")? {
        base.min = v;
    }
    if let Some(v) = number_or_null(p, "max")? {
        base.max = v;
    }
    if let Some(v) = number_or_null(p, "exaggeration")? {
        let kept = v.map(|v| v.clamp(PROFILE_EXAGGERATIONS.0, PROFILE_EXAGGERATIONS.1));
        if kept != v
            && let (Some(v), Some(kept)) = (v, kept)
        {
            held.push(format!("exaggeration {v} held to {kept} ({} to {})", PROFILE_EXAGGERATIONS.0, PROFILE_EXAGGERATIONS.1));
        }
        base.exaggeration = kept;
    }
    if base.exaggeration.is_some() && base.max.is_some() && (gives(p, "max") || gives(p, "exaggeration")) {
        held.push("max not read: an exaggeration sets how high the value axis runs".to_string());
    }
    // (A `max` kept beside an exaggeration isn't read, so it holds no `min` back.)
    if let (Some(lo), Some(hi)) = (base.min, base.max)
        && base.exaggeration.is_none()
        && lo >= hi
    {
        return Err(format!("min ({lo}) isn't below max ({hi}): the value axis runs from min at its base up to max"));
    }
    if let Some(v) = given_name(p, "units", "auto, kilometers, meters, miles or feet")? {
        base.units = ScaleUnits::from_name(v).ok_or_else(|| format!("unknown units '{v}' (auto, kilometers, meters, miles or feet)"))?;
    }
    match p.get("guides").filter(|v| !v.is_null()) {
        Some(Value::Bool(v)) => base.guides = *v,
        Some(_) => return Err("guides is true or false".into()),
        None => {}
    }
    if p.get("color").is_some() {
        base.color = given_color(p, "color")?;
    }
    Ok((base, held))
}

/// `layout.addElement` for a profile (#2863 part 2): along a section line of its frame (its first
/// unless named), of a raster of the frame's map (the top one shown unless named), on the side the
/// line runs along, its box the frame's side ([`Profile::rect`]).
pub(in crate::cmd::layout) fn add_profile(s: &mut Session, p: &Value) -> CmdResult {
    let keys: Vec<&str> = ADD_PROFILE_KEYS.iter().chain(PROFILE_KEYS).copied().collect();
    only_add_keys(p, "a profile", &keys, &["name", "x", "y", "w", "h"])?;
    let turn = given_rotation(p)?;
    let background = match element_background(p, None)? {
        BackgroundParam::Set(b) => Some(b),
        BackgroundParam::Absent | BackgroundParam::Remove => None,
    };
    let li = index(s, p)?;
    let l = s.project.layouts.get(li).ok_or("no layout")?;
    let frame = frame_of(l, p)?;
    let (_, sections, frame_box) = frame_parts(s, l, frame)?;
    let first = sections.first().ok_or("the frame has no section line: add one first (layout.addElement with kind section)")?;
    let layer = if gives(p, "layer") { String::new() } else { first_profile_layer(&*frame_shown(s, l, frame)?)? };
    let base = Profile::new(frame, first.name.clone(), layer, ProfileSide::default_for(&first.line));
    let (mut new, mut held) = profile_params(s, l, p, base)?;
    // Titled with its layer's name unless given one ("" for none), as a colorbar is; a name
    // longer than a title holds is cut, and said.
    if p.get("title").is_none_or(Value::is_null) {
        new.title = new.layer.chars().take(MAX_PROFILE_TEXT).collect();
        if new.layer.chars().count() > MAX_PROFILE_TEXT {
            held.push(format!("title cut to the first {MAX_PROFILE_TEXT} characters of the layer's name"));
        }
    }
    let boxed = ["x", "y", "w", "h"].iter().any(|k| gives(p, k));
    let rect = if l.is_free_profile(&new) {
        // Under its frame, as wide, unless placed; at its frame's scale, as wide as that says.
        let (fx, fy, fw, fh) = frame_box;
        let mut rect = own_box(p, (fx, fy + fh + PROFILE_GAP, fw, PROFILE_THICKNESS), &mut held)?;
        if let Some((w, _)) = l.frame_scale_width(&new) {
            if gives(p, "w") {
                held.push(width_not_used(rect.2, w));
            }
            rect.2 = w;
        }
        rect
    } else if boxed {
        return Err("a profile's box is its frame's side: give it a gap and a thickness (mm), not x, y, w or h".into());
    } else {
        new.rect(frame_box)
    };
    let l = s.project.layouts.get_mut(li).ok_or("no layout")?;
    let id = l.add("Profile", rect, ElementKind::Profile(new));
    if let Some(e) = l.element_mut(id) {
        e.background = background;
        e.set_rotation(turn.unwrap_or(0.0));
    }
    say_held(s, "Add Element", held);
    if gives(p, "name") {
        s.notify("Add Element ignores \"name\" for a profile: only a section takes one (layout.update names an element)", false);
    }
    say_profile_drawn(s, li, id);
    // Along a frame near the page's edge, it can lie past it (#3389).
    say_off_page(s, li, id);
    Ok(json!({"element": id}))
}

/// What a width given to a profile at its frame's scale is told.
fn width_not_used(given: f64, kept: f64) -> String {
    format!("w {given} not used: at its frame's scale the profile is {kept:.2} mm wide")
}

/// The box of a profile placed by its own `x`, `y`, `w` and `h` (mm), over `now`, held to an
/// element's limits.
fn own_box(p: &Value, now: (f64, f64, f64, f64), held: &mut Vec<String>) -> Result<(f64, f64, f64, f64), String> {
    let mut at = |k: &str, now: f64, (lo, hi): (f64, f64)| -> Result<f64, String> {
        let v = given_num(p, k, "a number of mm")?.unwrap_or(now);
        let kept = v.clamp(lo, hi);
        if kept != v && gives(p, k) {
            held.push(format!("{k} {v} held to {kept} ({lo} to {hi} mm)"));
        }
        Ok(kept)
    };
    let (place, size) = ((-5000.0, 5000.0), (MIN_ELEMENT_MM, 5000.0));
    Ok((at("x", now.0, place)?, at("y", now.1, place)?, at("w", now.2, size)?, at("h", now.3, size)?))
}

/// Refuses a `layout.update` that gives `what`, a kind of element, a key not among `keys`.
pub(in crate::cmd::layout) fn only_reads(p: &Value, what: &str, keys: impl Iterator<Item = &'static &'static str>) -> Result<(), String> {
    let keys: Vec<&str> = keys.copied().collect();
    let Some(k) = p.as_object().and_then(|o| o.keys().find(|k| !keys.contains(&k.as_str()) && gives(p, k))) else { return Ok(()) };
    let shown: String = k.chars().take(40).map(|c| if c.is_control() { '?' } else { c }).collect();
    Err(format!("layout.update: {what} takes no \"{shown}\" (it reads {})", keys.join(", ")))
}

/// `layout.update` for a profile: its own options, its name, visibility, lock and background, and
/// `x`, `y`, `w` and `h` read as its gap and thickness, along its frame it keeping the frame's.
pub(in crate::cmd::layout) fn update_profile(s: &mut Session, p: &Value, li: usize, id: u32) -> CmdResult {
    only_reads(p, "a profile", UPDATE_PROFILE_KEYS.iter().chain(PROFILE_KEYS))?;
    let l = s.project.layouts.get(li).ok_or("no layout")?;
    let e = l.element(id).ok_or_else(|| format!("no element {id}"))?;
    let ElementKind::Profile(current) = &e.kind else { return Err(format!("element {id} isn't a profile")) };
    let changes = p.as_object().is_some_and(|o| {
        o.iter().any(|(k, v)| {
            // Null gives a key its default where the kind says so (no fill, the samples' own
            // ends, the dark grey ink), and a background none.
            (!v.is_null() || e.kind.null_resets(k) || k == "background") && !matches!(k.as_str(), "layout" | "element" | "locked")
        })
    });
    if changes && b(p, "locked") != Some(false) {
        unlocked(l, id)?;
    }
    let new_name = crate::cmd::name_given(p, "an element's name", 200)?;
    if let Some(n) = &new_name {
        name_free(l, id, n)?;
    }
    let new_rotation = given_rotation(p)?;
    let new_background = match element_background(p, e.background)? {
        BackgroundParam::Set(b) => Some(Some(b)),
        BackgroundParam::Remove => Some(None),
        BackgroundParam::Absent => None,
    };
    let boxed = ["x", "y", "w", "h"].iter().any(|k| gives(p, k));
    if boxed && (gives(p, "gap") || gives(p, "thickness")) {
        return Err("give a profile a gap and thickness, or x, y, w and h, not both".into());
    }
    let (mut new, mut held) = profile_params(s, l, p, current.clone())?;
    let (_, _, frame_box) = frame_parts(s, l, new.frame)?;
    let mut placed = None;
    if boxed && l.is_free_profile(&new) {
        let mut rect = own_box(p, (e.x, e.y, e.w, e.h), &mut held)?;
        if let Some((w, _)) = l.frame_scale_width(&new) {
            if given_num(p, "w", "a number of mm")?.is_some_and(|v| (v - w).abs() > 1e-9) {
                held.push(width_not_used(rect.2, w));
            }
            rect.2 = w;
        }
        placed = Some(rect);
    } else if boxed {
        // What isn't given is where it would sit now, on its side after this change.
        let (x, y, w, h) = new.rect(frame_box);
        let at = |k: &str, now: f64| given_num(p, k, "a number of mm").map(|v| v.unwrap_or(now));
        let rect = (at("x", x)?, at("y", y)?, at("w", w)?, at("h", h)?);
        if new.take_rect(frame_box, rect) {
            let ((g0, g1), (t0, t1)) = (PROFILE_GAPS, PROFILE_THICKNESSES);
            held.push(format!("its gap held to {} ({g0} to {g1} mm) and thickness to {} ({t0} to {t1} mm)", new.gap, new.thickness));
        }
        // Along its frame it keeps the frame's: what was given there and isn't that, said.
        let along = if new.side.is_horizontal() { [("x", x), ("w", w)] } else { [("y", y), ("h", h)] };
        for (k, kept) in along {
            if let Some(v) = f(p, k).filter(|v| (v - kept).abs() > 1e-9) {
                held.push(format!("{k} {v} not used: along its frame a profile keeps the frame's ({kept})"));
            }
        }
    }
    // A change of its box or its base can cut a profile at its exaggeration's top.
    let reread = ["section", "layer", "band", "side", "fills", "highlight", "scale"].iter().any(|k| gives(p, k))
        // A highlight's label can lose its room with what the profile's axes and names take.
        || (new.highlight.as_ref().is_some_and(|h| !h.label.is_empty())
            && (boxed || ["thickness", "title", "units"].iter().any(|k| gives(p, k))))
        // (Null too, which gives a `max` kept beside it back its reading.)
        || p.get("exaggeration").is_some()
        || (new.exaggeration.is_some() && (boxed || gives(p, "thickness") || p.get("min").is_some()))
        || (new.fills.as_ref().is_some_and(|f| f.labels)
            && (boxed || gives(p, "thickness") || p.get("min").is_some() || p.get("max").is_some() || p.get("unit").is_some()))
        || (placed.is_some() && (gives(p, "w") || gives(p, "h")));
    let off_before = off_page(s, li, id);
    let l = s.project.layouts.get_mut(li).ok_or("no layout")?;
    let e = l.element_mut(id).ok_or_else(|| format!("no element {id}"))?;
    e.kind = ElementKind::Profile(new);
    if let Some(rect) = placed {
        (e.x, e.y, e.w, e.h) = rect;
    }
    if let Some(n) = new_name {
        e.name = n;
    }
    if let Some(v) = b(p, "visible") {
        e.visible = v;
    }
    if let Some(v) = b(p, "locked") {
        e.locked = v;
    }
    if let Some(v) = new_background {
        e.background = v;
    }
    if let Some(r) = new_rotation {
        e.set_rotation(r);
    }
    l.fit_profiles();
    say_held(s, "Element Properties", held);
    if reread {
        say_profile_drawn(s, li, id);
    }
    // A gap, a thickness or a side can take it past the page's edge, as can showing it or a
    // background (#3389): said when how it runs off the page changes, not at each step of a
    // colour picked for a background already past it.
    if let Some(off) = off_page_changed(s, li, id, off_before.as_ref()) {
        s.warn(rustgis_render::layout::element_off_page_notice(&off));
    }
    Ok(Value::Null)
}

/// Says that profile `id` of layout `li` isn't drawn, and why, or that it is read at fewer samples
/// than its raster's cells along its section line, or what its `fills` left out, when it is.
///
/// Only profile `id` is sampled, polygons whose bounding box misses the section line are skipped
/// before edge tests, crossings and midpoint checks are capped (`MAX_CROSSINGS`,
/// `MAX_MIDPOINT_CHECKS`), and `profile_fills::split` checks `cancel` / `progress`, so a page's
/// drawing that makes this check can be stopped ([`super::checks`]).
pub(in crate::cmd::layout) fn say_profile_drawn(s: &mut Session, li: usize, id: u32) {
    super::checks::say(s, li, id, ElementCheck::Profile);
}

/// [`say_profile_drawn`] for the profiles `ids` of `layout`, of `maps`, one notice of a kind.
pub(in crate::cmd::layout) fn check_profiles(layout: &Layout, maps: &[Map], ids: &[u32], say: &mut Said) {
    let notes = ids.iter().filter_map(|&id| rustgis_render::layout::profile_not_drawn(layout, maps, id));
    for note in rustgis_render::layout::profiles_notice(&notes.map(|n| (n, 1)).collect(), 1) {
        say.note(note);
    }
}

/// Said of a profile at its frame's scale whose section line comes to lie beside the frame.
pub(in crate::cmd::layout) const SCALE_DROPPED: &str = "scale dropped: beside its frame a profile is already at the map's scale";

/// Takes the frame's scale from the profiles of section line `name` of frame `frame` when the line
/// isn't over the ground (#5194): turned so, it has no ground length to be as wide as. Gives what
/// to say of each.
pub(in crate::cmd::layout) fn drop_frame_scales(l: &mut Layout, frame: u32, name: &str) -> Vec<String> {
    let free = match l.element(frame).map(|e| &e.kind) {
        Some(ElementKind::MapFrame { sections, .. }) => {
            Section::find(sections, name).and_then(|i| sections.get(i)).is_none_or(|s| s.line.path().is_some())
        }
        _ => true,
    };
    if free {
        return Vec::new();
    }
    let mut dropped = Vec::new();
    for e in &mut l.elements {
        if let ElementKind::Profile(p) = &mut e.kind
            && p.frame == frame
            && p.frame_scale
            && p.section.trim().to_lowercase() == name.trim().to_lowercase()
        {
            p.frame_scale = false;
            dropped.push(format!("'{}': {SCALE_DROPPED}", e.name));
        }
    }
    dropped
}

/// Says which profiles of frame `frame` can't be as wide as its scale asks (#5194), after its view
/// or a section line changed.
pub(in crate::cmd::layout) fn say_profiles_unscaled(s: &mut Session, li: usize, frame: u32) {
    let Some(l) = s.project.layouts.get(li) else { return };
    let held = l.elements.iter().filter(|e| {
        matches!(&e.kind, ElementKind::Profile(p) if p.frame == frame
            && l.frame_scale_width(p).is_some_and(|(kept, natural)| kept != natural))
    });
    let held: Vec<u32> = held.filter(|e| e.visible).map(|e| e.id).collect();
    super::checks::say_each(s, li, &held, ElementCheck::Profile);
}

/// The profiles of section line `old` of frame `frame` named `new` instead, after the line was
/// renamed: they follow it. One on a side the line, turned the other way, has no profile on goes to
/// that line's own side, as one moved to such a line does; over the ground, to the bottom, as it
/// is drawn.
pub(in crate::cmd::layout) fn profiles_follow_section(l: &mut Layout, frame: u32, old: &str, new: &str) {
    let turned = match l.element(frame).map(|e| &e.kind) {
        Some(ElementKind::MapFrame { sections, .. }) => Section::find(sections, new)
            .and_then(|i| sections.get(i))
            .map(|s| (ProfileSide::default_for(&s.line), matches!(s.line, SectionLine::Vertical(_)))),
        _ => None,
    };
    for e in &mut l.elements {
        if let ElementKind::Profile(p) = &mut e.kind
            && p.frame == frame
            && p.section.eq_ignore_ascii_case(old)
        {
            p.section = new.to_string();
            if let Some((side, _)) = turned.filter(|(_, vertical)| p.side.is_horizontal() == *vertical) {
                p.side = side;
            }
        }
    }
}

/// The raster layer `layout.addElement` reads for a profile, for its inputs: the one given, else the
/// top one its frame's map shows that it can read.
pub(in crate::cmd::layout) fn added_profile_layer(map: &Map, p: &Value) -> Result<String, String> {
    match given_layer_in(map, p, "a raster layer's name")? {
        Some(n) => profile_layer(map, n),
        None => first_profile_layer(map),
    }
}

/// The polygon layer a profile's `fills` in `p` read, over the one it has (`current`).
pub(in crate::cmd::layout) fn added_fills_layer<'a>(
    map: &'a Map,
    p: &'a Value,
    current: Option<&'a ProfileFills>,
) -> Result<Option<&'a str>, String> {
    let Some(fills) = p.get("fills").filter(|v| v.is_object()) else { return Ok(None) };
    Ok(given_layer_in(map, fills, "a polygon layer's name")?.or_else(|| current.map(|f| f.layer.as_str())))
}
