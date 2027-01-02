//! Adding and duplicating elements, and the style shapes share.

use super::*;
use crate::cmd::workspace::same_place;
use rustgis_map::layout::LINE_BOX_MM;

/// Copies an element, offset a little so the copy shows, on top of the others.
pub(in crate::cmd::layout) fn duplicate_element(s: &mut Session, p: &Value) -> CmdResult {
    let id = element_id(s, p)?;
    let (dx, dy) = (f(p, "dx").unwrap_or(5.0), f(p, "dy").unwrap_or(5.0));
    if dx.abs() > 5000.0 || dy.abs() > 5000.0 {
        return Err("the copy's offset is up to 5000 mm".into());
    }
    let li = index(s, p)?;
    let l = active(s, p)?;
    let e = l.element(id).cloned().ok_or_else(|| format!("no element {id}"))?;
    let name = numbered(&e.name, |n| l.named(n).next().is_some());
    // One along a section over the ground has a box of its own, as any element's (#5194).
    let attached = matches!(&e.kind, ElementKind::Profile(p) if !l.is_free_profile(p));
    let copy = l.add(name.clone(), (e.x + dx, e.y + dy, e.w, e.h), e.kind);
    if let Some(c) = l.element_mut(copy) {
        c.visible = e.visible;
        c.background = e.background;
        c.rotation = e.rotation;
        c.anchor = e.anchor;
        c.shadow = e.shadow;
    }
    // A profile's copy keeps beside the same frame: its box is the frame's side.
    l.fit_profiles();
    if attached {
        let why = "Duplicate Element: a profile's copy is put beside its frame, over the original";
        s.notify(format!("{why}: its box is the frame's side, so it takes no offset"), false);
    }
    if e.anchor.is_some() {
        let why = "Duplicate Element: the copy follows the same place on its frame's map";
        s.notify(format!("{why}, so it sits over the original; change its anchor to move it"), false);
    }
    crate::cmd::say_name_cut(s, "Duplicate Element", "the copy's name", &e.name, &name);
    // Its offset can take a text's ink past the page's edge, as a move does (#2703); the lines it
    // loses are the original's, said when it was set.
    say_text_fit(s, li, copy, false);
    // And any other element's box past the page's edge (#3389).
    say_off_page(s, li, copy);
    Ok(json!({"element": copy, "name": name}))
}

/// A shape's "width" in points: `default` when it's not given (or null), an error when it's not a
/// number.
pub(in crate::cmd::layout) fn shape_width(p: &Value, default: f64) -> Result<f64, String> {
    match p.get("width").filter(|v| !v.is_null()) {
        Some(_) => f(p, "width").ok_or_else(|| "width is a number of points".to_string()),
        None => Ok(default),
    }
}

/// A line's "head": `default` when it's not given (or null), an error when it's not an
/// arrowhead's name.
pub(in crate::cmd::layout) fn line_head(p: &Value, default: LineHead) -> Result<LineHead, String> {
    match p.get("head").filter(|v| !v.is_null()) {
        Some(v) => v.as_str().and_then(LineHead::from_name).ok_or_else(|| format!("unknown arrowhead {v} (none, end, start or both)")),
        None => Ok(default),
    }
}

/// A number given as `k`, when it's given (and not null): an error when it's not a number.
pub(in crate::cmd::layout) fn given_num(p: &Value, k: &str, what: &str) -> Result<Option<f64>, String> {
    match p.get(k).filter(|v| !v.is_null()) {
        Some(_) => f(p, k).map(Some).ok_or_else(|| format!("{k} is {what}")),
        None => Ok(None),
    }
}

/// The fewest and the most rows a table shows.
const TABLE_ROWS: (f64, f64) = (1.0, 500.0);

/// A table's "rows", when it's given (and not null), held to [`TABLE_ROWS`]: an error when it's not
/// a whole number of 0 or more.
pub(in crate::cmd::layout) fn table_rows(p: &Value) -> Result<Option<usize>, String> {
    let what = "a whole number of 0 or more";
    match given_num(p, "rows", what)? {
        Some(n) if n >= 0.0 && n.fract() == 0.0 => Ok(Some(n.clamp(TABLE_ROWS.0, TABLE_ROWS.1) as usize)),
        Some(_) => Err(format!("rows is {what}")),
        None => Ok(None),
    }
}

/// The keys only a table takes.
pub(in crate::cmd::layout) const TABLE_ONLY_KEYS: [&str; 6] = ["fields", "header", "sort", "descending", "selectedOnly", "inFrameOnly"];

pub(in crate::cmd::layout) const ONLY_TABLE_LOOK: &str = "only tables take fields, header, sort, descending, selectedOnly and inFrameOnly";

/// The field names a table is given as `"fields"`, when it's given (and not null): an error when
/// it's not a list of names. [`table_columns`] reads them against its layer.
pub(in crate::cmd::layout) fn table_fields(p: &Value) -> Result<Option<Vec<&str>>, String> {
    let bad = || "fields is a list of field names".to_string();
    let Some(v) = p.get("fields").filter(|v| !v.is_null()) else { return Ok(None) };
    v.as_array().ok_or_else(bad)?.iter().map(|n| n.as_str().ok_or_else(bad)).collect::<Result<_, _>>().map(Some)
}

/// `names` as the fields of `ds` they name, spelled as it spells them: an error for one it hasn't,
/// or one named twice. A name the table already shows of this layer (`held`, spelled so) that no
/// field is spelled as stays as it is, as the table keeps a field the layer loses and draws one
/// added since under another case as lost too.
pub(in crate::cmd::layout) fn table_columns(ds: &rustgis_data::Dataset, names: &[&str], held: &[String]) -> Result<Vec<String>, String> {
    let mut taken = std::collections::HashSet::new();
    names
        .iter()
        .map(|&name| {
            let exact = ds.fields.iter().find(|f| f.name == name);
            let field = match exact {
                Some(f) => f.name.as_str(),
                None if held.iter().any(|h| h == name) => name,
                None => rustgis_map::layout::table_field(ds, name)
                    .and_then(|i| ds.fields.get(i))
                    .map(|f| f.name.as_str())
                    .ok_or_else(|| format!("no field '{name}' in {}", ds.name))?,
            };
            if !taken.insert(field) {
                return Err(format!("fields names '{field}' twice"));
            }
            Ok(field.to_string())
        })
        .collect()
}

/// A table's "header", when it's given (and not null): an error when it's not true or false.
pub(in crate::cmd::layout) fn table_header(p: &Value) -> Result<Option<bool>, String> {
    match p.get("header").filter(|v| !v.is_null()) {
        Some(v) => crate::cmd::bool_value(v).map(Some).ok_or_else(|| "header must be true or false".to_string()),
        None => Ok(None),
    }
}

/// A table's switch `k`, when it's given (and not null): an error when it's not true or false.
pub(in crate::cmd::layout) fn table_switch(p: &Value, k: &str) -> Result<Option<bool>, String> {
    match p.get(k).filter(|v| !v.is_null()) {
        Some(v) => crate::cmd::bool_value(v).map(Some).ok_or_else(|| format!("{k} must be true or false")),
        None => Ok(None),
    }
}

/// The field a table is given to sort by, when it's given (and not null), spelled as `ds` spells
/// it: the one it already sorts that layer by (`held`) stays, as a column the layer lost does.
pub(in crate::cmd::layout) fn table_sort(ds: &rustgis_data::Dataset, name: &str, held: Option<&str>) -> Result<String, String> {
    let held = held.map(str::to_string).into_iter().collect::<Vec<_>>();
    table_columns(ds, &[name], &held)?.pop().ok_or_else(|| format!("no field '{name}' in {}", ds.name))
}

/// A curve's box, in mm, and its points as fractions across it.
pub(in crate::cmd::layout) type CurveBox = ((f64, f64, f64, f64), Vec<(f64, f64)>);

/// A line's or arrow's `points` (#5199): the box of the curve through them and the points across it,
/// `Some(None)` for `null`, which makes it straight again, and `None` when not given.
pub(in crate::cmd::layout) fn line_points(p: &Value) -> Result<Option<Option<CurveBox>>, String> {
    let (least, most) = rustgis_map::layout::LINE_POINTS;
    let given = match p.get("points") {
        None => return Ok(None),
        Some(Value::Null) => return Ok(Some(None)),
        Some(v) => v.as_array().ok_or("a line's points are a list: [[x, y], …], in mm on the page")?,
    };
    if !(least..=most).contains(&given.len()) {
        return Err(format!("a line's curve goes through {least} to {most} points, not {}", given.len()));
    }
    let mut points = Vec::with_capacity(given.len());
    for (i, v) in given.iter().enumerate() {
        let at = match v.as_array().map(Vec::as_slice) {
            Some([x, y]) => x.as_f64().zip(y.as_f64()),
            _ => None,
        };
        let at = at.ok_or_else(|| format!("point {} isn't [x, y], in mm on the page", i + 1))?;
        if at.0.abs() > 5000.0 || at.1.abs() > 5000.0 {
            return Err("element positions are up to 5000 mm".into());
        }
        if points.last().is_some_and(|(x, y): &(f64, f64)| (at.0 - x).hypot(at.1 - y) < MIN_ELEMENT_MM) {
            return Err(format!("points {i} and {} are at the same place", i + 1));
        }
        points.push(at);
    }
    // The points set the box and the direction, so any of these as well would be overruled.
    if let Some(k) = ["x", "y", "w", "h", "dir", "angle", "length"].into_iter().find(|k| p.get(k).is_some_and(|v| !v.is_null())) {
        return Err(format!("give a line its points or its {k}, not both"));
    }
    Ok(Some(Some(checked_curve_box(&points)?)))
}

/// The box of the curve through `points` and the points across it, refused past what an element's
/// place and size can be.
pub(in crate::cmd::layout) fn checked_curve_box(points: &[(f64, f64)]) -> Result<CurveBox, String> {
    let (rect, across) = rustgis_map::layout::curve_box(points);
    if rect.0.abs() > 5000.0 || rect.1.abs() > 5000.0 || rect.2 > 5000.0 || rect.3 > 5000.0 {
        return Err("a line's curve is up to 5000 mm across, and within 5000 mm of the page's corner".into());
    }
    Ok((rect, across))
}

/// A line's "dir": `default` when it's not given (or null), an error when it's not a direction's
/// name.
pub(in crate::cmd::layout) fn line_dir(p: &Value, default: LineDir) -> Result<LineDir, String> {
    match p.get("dir").filter(|v| !v.is_null()) {
        Some(v) => v
            .as_str()
            .and_then(LineDir::from_name)
            .ok_or_else(|| format!("unknown line direction {v} (horizontal, vertical, falling or rising)")),
        None => Ok(default),
    }
}

/// The element's box: given values, else a default inside the page.
pub(in crate::cmd::layout) fn place(p: &Value, l: &Layout, (dx, dy, dw, dh): (f64, f64, f64, f64)) -> Result<(f64, f64, f64, f64), String> {
    let v = |k: &str, d: f64| f(p, k).unwrap_or(d);
    let (x, y, w, h) = (v("x", dx), v("y", dy), v("w", dw.min(l.width - 10.0).max(5.0)), v("h", dh.min(l.height - 10.0).max(5.0)));
    if w <= 0.0 || h <= 0.0 || w > 5000.0 || h > 5000.0 || x.abs() > 5000.0 || y.abs() > 5000.0 {
        return Err("element sizes are more than 0 and up to 5000 mm".into());
    }
    Ok((x, y, w, h))
}

/// The shortest and the longest `length` (mm) `layout.addElement` and `layout.update` give a line.
/// The shortest is the least that keeps a diagonal's box above [`MIN_ELEMENT_MM`] a side (0.0972),
/// so no side is raised and the line is as long as asked.
pub(in crate::cmd::layout) const LINE_LENGTH_MM: (f64, f64) = (0.1, 5000.0);

/// How much shorter or longer than asked (mm) a line drawn at an angle may come out: half the least
/// an element can show. `line_at_angle` draws a line whose ends are less than 0.25 mm apart across
/// as level or upright, so a short one at another angle comes out much shorter than asked; a long
/// one that near-level snap shortens by less than this keeps its length for all purposes (a line
/// 1.3 mm or longer is always within it, a diagonal one is exact).
const LINE_LENGTH_SLACK_MM: f64 = MIN_ELEMENT_MM / 2.0;

type AngledLine = ((f64, f64, f64, f64), LineDir, LineHead);

/// Adding and updating a line must both refuse a length the snapped box cannot draw.
pub(in crate::cmd::layout) fn checked_line_at_angle(
    center: (f64, f64),
    length: f64,
    angle: f64,
    head: LineHead,
) -> Result<AngledLine, String> {
    let (rect, dir, head) = line_at_angle(center, length, angle, head);
    if (line_length(rect, dir) - length).abs() > LINE_LENGTH_SLACK_MM {
        // Turning an existing diagonal can supply a length above the limit even if both sides fit.
        let size = if length > LINE_LENGTH_MM.1 { "long" } else { "short" };
        return Err(format!("length {length} mm at {angle}° is too {size} to draw at that angle"));
    }
    Ok((rect, dir, head))
}

/// A diagonal line's default box is this much as high as it is wide.
const DIAGONAL_ASPECT: f64 = 0.6;

/// The box (width, height in mm) of a line `length` mm long along `dir`: a level or upright line's is
/// [`LINE_BOX_MM`] across, a diagonal's keeps the default shape ([`DIAGONAL_ASPECT`]).
fn line_box(dir: LineDir, length: f64) -> (f64, f64) {
    let (w, h) = match dir {
        LineDir::Horizontal => (length, LINE_BOX_MM),
        LineDir::Vertical => (LINE_BOX_MM, length),
        LineDir::Falling | LineDir::Rising => {
            // The diagonal is the hypotenuse of a box of width w and height w * DIAGONAL_ASPECT.
            let w = length / DIAGONAL_ASPECT.hypot(1.0);
            (w, w * DIAGONAL_ASPECT)
        }
    };
    (w.max(MIN_ELEMENT_MM), h.max(MIN_ELEMENT_MM))
}

/// Said when a map frame is given a background: it draws its map and its paper itself.
pub(in crate::cmd::layout) const NO_FRAME_BACKGROUND: &str = "a map frame takes no background: it draws its map and the paper behind it";
/// Said when a grid, an extent indicator or a section is added with a background: they go on a map
/// frame.
pub(in crate::cmd::layout) const NO_OVERLAY_BACKGROUND: &str =
    "a grid, an extent indicator or a section goes on a map frame, which takes no background";
/// What an element's `background` object takes.
pub(in crate::cmd::layout) const BACKGROUND_KEYS: [&str; 5] = ["fill", "outline", "width", "radius", "padding"];

/// What a command's `background` asks for (#2257).
pub(in crate::cmd::layout) enum BackgroundParam {
    /// Not given: the element keeps what it has.
    Absent,
    /// `null`: none.
    Remove,
    /// The box to draw.
    Set(Background),
}

/// An element's `background` from `p` (#2257): `null` for none, else the box `{"fill"?, "outline"?,
/// "width"?, "radius"?, "padding"?}` over `current`, the keys it doesn't give keeping theirs (a new
/// one is white, with no outline, square corners and no padding). A negative number or a bad colour
/// is refused; a number past its limit is held to it, as a rectangle's radius is.
pub(in crate::cmd::layout) fn element_background(p: &Value, current: Option<Background>) -> Result<BackgroundParam, String> {
    let Some(v) = p.get("background") else { return Ok(BackgroundParam::Absent) };
    let o = match v {
        Value::Null => return Ok(BackgroundParam::Remove),
        Value::Object(o) => o,
        _ => return Err("background is an object of fill, outline, width, radius and padding, or null for none".into()),
    };
    if let Some(k) = o.keys().find(|k| !BACKGROUND_KEYS.contains(&k.as_str())) {
        return Err(format!("background takes fill, outline, width, radius and padding, not '{k}'"));
    }
    let base = current.unwrap_or(Background::filled(Rgba::rgb(0xFF, 0xFF, 0xFF)));
    let amount = |k: &str, d: f64, unit: &str| -> Result<f64, String> {
        match o.get(k).filter(|x| !x.is_null()) {
            None => Ok(d),
            Some(x) => x.as_f64().filter(|n| n.is_finite() && *n >= 0.0).ok_or_else(|| format!("a background's {k} is {unit}, 0 or more")),
        }
    };
    let colour = |k: &str, d: Rgba| color(v, k, d).map_err(|e| format!("a background's {e}"));
    Ok(BackgroundParam::Set(
        Background {
            fill: colour("fill", base.fill)?,
            outline: colour("outline", base.outline)?,
            width: amount("width", base.width, "points")?,
            radius: amount("radius", base.radius, "millimetres")?,
            padding: amount("padding", base.padding, "millimetres")?,
        }
        .clamped(),
    ))
}

/// What a command's `shadow` asks for (#3458).
pub(in crate::cmd::layout) enum ShadowParam {
    /// Not given: the element keeps what it has.
    Absent,
    /// `null`: none.
    Remove,
    /// The shadow to cast.
    Set(Shadow),
}

/// Said when a shadow is given to a kind that doesn't draw one.
pub(in crate::cmd::layout) const NO_SHADOW: &str =
    "only a rectangle, an ellipse, a map frame, a picture or a text with a background casts a shadow";

/// Said when a shadow is given to a text without a background (#3458).
pub(in crate::cmd::layout) const NO_TEXT_SHADOW: &str =
    "a text casts the shadow of its background: give it a background first, or in the same call";

/// Said when a text's background is taken away and its shadow with it (#3458).
pub(in crate::cmd::layout) const SHADOW_TAKEN_WITH_BACKGROUND: &str =
    "Layout element: its shadow was removed with its background, as a text casts the shadow of its background";

/// Why an element of `kind` can't be given a shadow: a text needs a background first.
pub(in crate::cmd::layout) fn no_shadow(kind: &ElementKind) -> &'static str {
    if matches!(kind, ElementKind::Text { .. }) { NO_TEXT_SHADOW } else { NO_SHADOW }
}

/// An element's `shadow` from `p` (#3458): `null` for none, else `{"dx"?, "dy"?, "blur"?, "color"?,
/// "opacity"?}` over `current`, the keys it doesn't give keeping theirs (a new one is 1.5 mm right,
/// 2 mm down, blurred by 3 mm, black at 0.35). A number out of its range, or a bad colour, is refused.
pub(in crate::cmd::layout) fn element_shadow(p: &Value, current: Option<Shadow>) -> Result<ShadowParam, String> {
    let Some(v) = p.get("shadow") else { return Ok(ShadowParam::Absent) };
    let o = match v {
        Value::Null => return Ok(ShadowParam::Remove),
        Value::Object(o) => o,
        _ => return Err("shadow is an object of dx, dy, blur, color and opacity, or null for none".into()),
    };
    if let Some(k) = o.keys().find(|k| !matches!(k.as_str(), "dx" | "dy" | "blur" | "color" | "opacity")) {
        return Err(format!("shadow takes dx, dy, blur, color and opacity, not '{k}'"));
    }
    let base = current.unwrap_or_default();
    let amount = |k: &str, d: f64| -> Result<f64, String> {
        match o.get(k).filter(|x| !x.is_null()) {
            None => Ok(d),
            Some(x) => x.as_f64().ok_or_else(|| format!("a shadow's {k} is a number")),
        }
    };
    let shadow = Shadow {
        dx: amount("dx", base.dx)?,
        dy: amount("dy", base.dy)?,
        blur: amount("blur", base.blur)?,
        color: color(v, "color", base.color).map_err(|e| format!("a shadow's {e}"))?,
        opacity: amount("opacity", base.opacity)?,
    };
    shadow.check()?;
    Ok(ShadowParam::Set(shadow))
}

/// What a command's `anchor` asks for (#3925).
pub(in crate::cmd::layout) enum AnchorParam {
    /// Not given: the element keeps what it has.
    Absent,
    /// `null`: none.
    Remove,
    /// The place to follow.
    Set(Anchor),
}

/// Said when an anchor is given to a kind that sits by its own box or points.
pub(in crate::cmd::layout) const NO_ANCHOR: &str =
    "a map frame, line, arrow, profile, grid, extent indicator or section takes no anchor: each sits by its own box, points or frame";

/// An element's `anchor` from `p` (#3925): `null` for none, else `{"frame", "lon", "lat"}` over
/// `current`, the keys it doesn't give keeping theirs; a new anchor gives all three. The frame is a
/// map frame of `l`, the longitude within -540 to 540 and the latitude within -90 to 90.
pub(in crate::cmd::layout) fn element_anchor(p: &Value, l: &Layout, current: Option<Anchor>) -> Result<AnchorParam, String> {
    let Some(v) = p.get("anchor") else { return Ok(AnchorParam::Absent) };
    let o = match v {
        Value::Null => return Ok(AnchorParam::Remove),
        Value::Object(o) => o,
        _ => return Err("anchor is an object of frame, lon and lat, or null for none".into()),
    };
    if let Some(k) = o.keys().find(|k| !matches!(k.as_str(), "frame" | "lon" | "lat")) {
        return Err(format!("anchor takes frame, lon and lat, not '{k}'"));
    }
    let number = |k: &str, range: std::ops::RangeInclusive<f64>, said: &str| -> Result<Option<f64>, String> {
        match o.get(k) {
            None => Ok(None),
            Some(x) => x.as_f64().filter(|n| range.contains(n)).map(Some).ok_or_else(|| format!("an anchor's {k} is {said}")),
        }
    };
    let frame = match o.get("frame") {
        None => current.map(|a| a.frame),
        Some(x) => Some(x.as_u64().and_then(|id| u32::try_from(id).ok()).ok_or("an anchor's frame is the id of a map frame")?),
    };
    let lon = number("lon", -540.0..=540.0, "a longitude in degrees, -540 to 540")?.or(current.map(|a| a.lon));
    let lat = number("lat", -90.0..=90.0, "a latitude in degrees, -90 to 90")?.or(current.map(|a| a.lat));
    let (Some(frame), Some(lon), Some(lat)) = (frame, lon, lat) else {
        return Err("a new anchor gives its frame, lon and lat".into());
    };
    if !matches!(l.element(frame).map(|e| &e.kind), Some(ElementKind::MapFrame { .. })) {
        return Err(format!("an anchor's frame, element {frame}, isn't a map frame"));
    }
    Ok(AnchorParam::Set(Anchor { frame, lon, lat }))
}

/// A rectangle's or ellipse's outline `width` in points: the least and the most a command keeps.
pub(in crate::cmd::layout) const SHAPE_WIDTH: (f64, f64) = (0.0, 50.0);
/// A line's or arrow's `width` in points: the least and the most a command keeps.
pub(in crate::cmd::layout) const LINE_WIDTH: (f64, f64) = (0.1, 50.0);
pub(in crate::cmd::layout) use rustgis_map::layout::MAX_CORNER_RADIUS;

/// A rectangle's `radius`: its corners rounded by up to [`MAX_CORNER_RADIUS`] mm; `d` when not given.
pub(in crate::cmd::layout) fn corner_radius(p: &Value, d: f64) -> Result<f64, String> {
    match p.get("radius").filter(|v| !v.is_null()) {
        None => Ok(d),
        Some(v) => v
            .as_f64()
            .filter(|r| r.is_finite() && *r >= 0.0)
            .map(|r| r.min(MAX_CORNER_RADIUS))
            .ok_or_else(|| "radius is millimetres, 0 or more".into()),
    }
}

/// The shape whose outline `width` (and a rectangle's `radius`) a layout command reads, by the
/// element's kind: what [`held_to_limits`] checks.
#[derive(Clone, Copy, PartialEq)]
pub(in crate::cmd::layout) enum Shape {
    Rectangle,
    Ellipse,
    Line,
    /// A picture, whose `radius` rounds its corners when it is cut to a rounded rectangle (#5200).
    Picture,
}

impl Shape {
    pub(in crate::cmd::layout) fn of_kind(kind: &ElementKind) -> Option<Shape> {
        match kind {
            ElementKind::Rectangle { .. } => Some(Shape::Rectangle),
            ElementKind::Ellipse { .. } => Some(Shape::Ellipse),
            ElementKind::Line { .. } => Some(Shape::Line),
            ElementKind::Picture { .. } => Some(Shape::Picture),
            _ => None,
        }
    }

    pub(in crate::cmd::layout) fn of_name(kind: &str) -> Option<Shape> {
        match kind {
            "rectangle" => Some(Shape::Rectangle),
            "ellipse" | "circle" => Some(Shape::Ellipse),
            "line" | "arrow" => Some(Shape::Line),
            "picture" => Some(Shape::Picture),
            _ => None,
        }
    }
}

/// What a layout command holds to a limit instead of taking as given (#2639): a shape's outline
/// `width` (0 to 50 points; a line's from 0.1), a rectangle's `radius` (up to 50 mm), a chart's
/// `barOutline` width (0 to 5 points) and a background's width, radius and padding, each said with
/// the value asked and the one kept. A value the command refuses (not a number, negative where that
/// isn't taken) isn't said here.
pub(in crate::cmd::layout) fn held_to_limits(p: &Value, shape: Option<Shape>) -> Vec<String> {
    use rustgis_map::layout::{MAX_BACKGROUND_PADDING, MAX_BACKGROUND_RADIUS, MAX_BACKGROUND_WIDTH};
    let mut said = Vec::new();
    let mut hold = |key: &str, asked: f64, kept: f64, range: &str| {
        if asked != kept {
            said.push(format!("{key} {asked} held to {kept} ({range})"));
        }
    };
    if let Some(shape) = shape {
        if let Some(w) = f(p, "width").filter(|_| shape != Shape::Picture) {
            let (least, most) = if shape == Shape::Line { LINE_WIDTH } else { SHAPE_WIDTH };
            hold("width", w, w.clamp(least, most), &format!("{least} to {most} points"));
        }
        if matches!(shape, Shape::Rectangle | Shape::Picture)
            && let Some(r) = p.get("radius").and_then(Value::as_f64).filter(|r| r.is_finite() && *r >= 0.0)
        {
            hold("radius", r, r.min(MAX_CORNER_RADIUS), &format!("up to {MAX_CORNER_RADIUS} mm"));
        }
    }
    if let Some(w) = p.get("barOutline").and_then(|o| f(o, "width")) {
        hold("barOutline width", w, w.clamp(0.0, MAX_CHART_OUTLINE_WIDTH), &format!("0 to {MAX_CHART_OUTLINE_WIDTH} points"));
    }
    if let Some(o) = p.get("background").and_then(Value::as_object) {
        for (k, max, unit) in
            [("width", MAX_BACKGROUND_WIDTH, "points"), ("radius", MAX_BACKGROUND_RADIUS, "mm"), ("padding", MAX_BACKGROUND_PADDING, "mm")]
        {
            if let Some(v) = o.get(k).and_then(Value::as_f64).filter(|v| v.is_finite() && *v >= 0.0) {
                hold(&format!("background {k}"), v, v.min(max), &format!("up to {max} {unit}"));
            }
        }
    }
    said
}

/// A frame's extent indicator's or border's `width` in `p` (that object) held to `range` points,
/// said as [`held_to_limits`] says it; `what` names the setting ("extent indicator width").
pub(in crate::cmd::layout) fn held_width(p: &Value, what: &str, range: (f64, f64)) -> Option<String> {
    let w = f(p, "width")?;
    let kept = w.clamp(range.0, range.1);
    (w != kept).then(|| format!("{what} {w} held to {kept} ({} to {} points)", range.0, range.1))
}

/// A table's "rows" in `p` held to [`TABLE_ROWS`], said as [`held_to_limits`] says it. Only for a
/// table, and after [`table_rows`], which refuses a value that isn't a number of rows.
pub(in crate::cmd::layout) fn held_rows(p: &Value) -> Option<String> {
    let (least, most) = TABLE_ROWS;
    let n = f(p, "rows")?;
    let kept = n.clamp(least, most);
    (n != kept).then(|| format!("rows {n} held to {kept} ({least} to {most})"))
}

/// Says the rows and columns the box of the table `id` of layout `li` leaves out (#3416), and a
/// sort field its layer no longer has (#3409), measured as [`super::text::text_fit_losses`] measures
/// a text; nothing of another element. With a definition query on the table's layer, the count
/// reads it over every feature, once, on the command's thread and without a look at Cancel, as
/// drawing the table does on every draw of the page.
///
/// Of a table listing only what its frame shows it says no rows: finding them projects the layer,
/// which an export and a report do as they draw the page.
pub(in crate::cmd::layout) fn say_table_cut(s: &mut Session, li: usize, id: u32) {
    let Some(l) = s.project.layouts.get(li) else { return };
    // The counts don't depend on the resolution: the box, its columns and its rows scale with it.
    // Nothing is drawn here, so a layer read in place counts the rows it holds now.
    let cut = rustgis_render::layout::table_cut(l, id, &s.project.maps, 300.0);
    for note in rustgis_render::layout::table_notices(cut.as_slice()) {
        s.say_warning(note);
    }
}

/// What a table is given that changes what its box holds or the rows it lists, or shows it.
pub(in crate::cmd::layout) const TABLE_FIT_KEYS: [&str; 12] =
    ["w", "h", "rows", "fields", "textSize", "header", "sort", "descending", "selectedOnly", "inFrameOnly", "layer", "visible"];

/// Says what [`held_to_limits`] found, in one notice for the command `title`.
pub(in crate::cmd::layout) fn say_held(s: &mut Session, title: &str, held: Vec<String>) {
    if !held.is_empty() {
        s.notify(format!("{title}: {}", held.join("; ")), false);
    }
}

/// The colour `p` gives as `k`, `None` when it gives none (absent or null). Any other value is
/// refused rather than ignored.
pub(in crate::cmd::layout) fn given_color(p: &Value, k: &str) -> Result<Option<Rgba>, String> {
    if gives(p, k) { color(p, k, Rgba::rgb(0, 0, 0)).map(Some) } else { Ok(None) }
}

/// The colour `p` gives as `k`, or `d` when it gives none (absent or null). Any other value is
/// refused rather than ignored.
pub(crate) fn color(p: &Value, k: &str, d: Rgba) -> Result<Rgba, String> {
    let bad = || format!("{k} must be #RRGGBB or #RRGGBBAA");
    match p.get(k).filter(|v| !v.is_null()) {
        Some(v) => v.as_str().and_then(Rgba::from_hex).ok_or_else(bad),
        None => Ok(d),
    }
}

pub(in crate::cmd::layout) fn add_element(s: &mut Session, p: &Value) -> CmdResult {
    const NO_PICTURE: &str = "a picture needs an image or a path";
    let kind = ps(p, "kind").ok_or("kind is required")?;
    // What a new chart says of its form and of the keys its form doesn't read (#2860).
    let mut chart_said: Vec<String> = Vec::new();
    // Whether a new colorbar's layer has a longer name than its title takes.
    let mut title_cut = false;
    // What a new legend says of the class details it reads from fields (#5196).
    let mut details_said = DetailsSaid::new();
    // A profile reads its own keys (#2863 part 2), several of them other kinds' too.
    if kind == "profile" {
        // A scale bar's division (#3741), even null, is no profile's: refused, not ignored.
        if p.get("divisionValue").is_some() {
            return Err(ONLY_SCALE_BAR_DETAILS.into());
        }
        return add_profile(s, p);
    }
    only_bivariate(p, kind)?;
    if !matches!(kind, "legend" | "scaleBar" | "table" | "colorbar" | "bivariate") && p.get("textSize").is_some_and(|v| !v.is_null()) {
        return Err(ONLY_LAYOUT_TEXT_SIZE.into());
    }
    if kind != "table" && TABLE_ONLY_KEYS.iter().any(|k| gives(p, k)) {
        return Err(ONLY_TABLE_LOOK.into());
    }
    if kind != "grid" && p.get("labelSize").is_some_and(|v| !v.is_null()) {
        return Err(ONLY_GRID_LABEL_SIZE.into());
    }
    if kind != "legend" && p.get("showNoData").is_some_and(|v| !v.is_null()) {
        return Err(ONLY_LEGEND_NO_DATA.into());
    }
    if kind != "legend" && p.get("exclude").is_some_and(|v| !v.is_null()) {
        return Err("only legends leave layers out".into());
    }
    if kind != "legend" && gives(p, "layerOrder") {
        return Err(ONLY_LEGEND_ORDER.into());
    }
    if kind != "legend" && gives(p, "columnBreaks") {
        return Err(ONLY_LEGEND_BREAKS.into());
    }
    if kind != "legend" && gives(p, "oneRow") {
        return Err(ONLY_LEGEND_ONE_ROW.into());
    }
    if kind != "legend" && p.get("columns").is_some_and(|v| !v.is_null()) {
        return Err(ONLY_LEGEND_COLUMNS.into());
    }
    // A value that isn't true or false is refused on any kind first, as the legend's arm would.
    if legend_counts_param(p)?.is_some() && kind != "legend" {
        return Err(ONLY_LEGEND_COUNTS.into());
    }
    if kind != "legend" && gives(p, "subtitle") {
        return Err(ONLY_LEGEND_SUBTITLE.into());
    }
    if kind != "legend" && gives(p, "sizes") {
        return Err(ONLY_LEGEND_SIZES.into());
    }
    if kind != "legend" && gives(p, "patchWidth") {
        return Err(ONLY_LEGEND_PATCH_WIDTH.into());
    }
    if kind != "legend" && gives(p, "patchHeight") {
        return Err(ONLY_LEGEND_PATCH_HEIGHT.into());
    }
    if kind != "legend" && gives(p, "wrapWidth") {
        return Err(ONLY_LEGEND_WRAP_WIDTH.into());
    }
    if kind != "legend" && gives(p, "patchShape") {
        return Err(ONLY_LEGEND_PATCH_SHAPE.into());
    }
    if kind != "legend" && gives(p, "linePatch") {
        return Err(ONLY_LEGEND_LINE_PATCH.into());
    }
    if kind != "legend" {
        only_legend_scaling(p)?;
        only_legend_levels(p)?;
    }
    if legend_names_param(p)?.is_some() && kind != "legend" {
        return Err(ONLY_LEGEND_NAMES.into());
    }
    // A legend and a scale bar each read `fit` as their own (their names don't overlap).
    if !matches!(kind, "legend" | "scaleBar") && gives(p, "fit") {
        return Err(ONLY_FIT.into());
    }
    // A grid's "labels" is a bool and a legend's an object (read with it); on any other kind, or as
    // anything else on a grid, it is refused rather than left unread.
    match p.get("labels").filter(|v| !v.is_null()) {
        Some(v) if kind == "grid" && !v.is_boolean() => return Err("a grid's \"labels\" is true or false".into()),
        Some(_) if kind != "legend" && kind != "grid" => return Err(ONLY_LEGEND_LABELS.into()),
        _ => {}
    }
    if kind != "legend" && gives(p, "classLabels") {
        return Err(ONLY_LEGEND_CLASS_LABELS.into());
    }
    if kind != "legend" && gives(p, "hiddenClasses") {
        return Err(ONLY_LEGEND_HIDDEN_CLASSES.into());
    }
    if kind != "legend" && gives(p, "classDetails") {
        return Err(ONLY_LEGEND_CLASS_DETAILS.into());
    }
    if kind != "legend" && gives(p, "headings") {
        return Err(ONLY_LEGEND_HEADINGS.into());
    }
    if kind != "legend" && gives(p, "patches") {
        return Err(ONLY_LEGEND_PATCHES.into());
    }
    // A family is a text's: refused elsewhere, as a legend's left-out layers are, so a script
    // doesn't take it as applied.
    if !matches!(kind, "text" | "dynamicText" | "northArrow" | "scaleBar" | "legend") && gives_font(p) {
        return Err(ONLY_TEXT_FONT.into());
    }
    if !matches!(kind, "rectangle" | "picture") && p.get("radius").is_some_and(|v| !v.is_null()) {
        return Err(ONLY_RECTANGLE_RADIUS.into());
    }
    if kind != "picture" && gives(p, "clip") {
        return Err(ONLY_PICTURE_CLIP.into());
    }
    // `null` too: on a line it means solid, so elsewhere it is refused rather than ignored.
    if !matches!(kind, "line" | "arrow" | "section" | "rectangle" | "ellipse" | "circle") && p.get("dash").is_some() {
        return Err(ONLY_DASH.into());
    }
    if matches!(kind, "line" | "arrow" | "section" | "grid" | "extentIndicator") && gives(p, "rotation") {
        return Err(NO_ROTATION.into());
    }
    // Read before anything is added; a text's is put in its kind below.
    let turn = given_rotation(p)?;
    if !matches!(kind, "text" | "dynamicText") && gives(p, "wrap") {
        return Err(ONLY_TEXT_WRAP.into());
    }
    if !matches!(kind, "text" | "dynamicText") && gives(p, "markup") {
        return Err(super::text::ONLY_TEXT_MARKUP.into());
    }
    let flow_polygon = super::text::flow_change(p, matches!(kind, "text" | "dynamicText"))?.flatten();
    if !matches!(kind, "text" | "dynamicText") && gives(p, "literal") {
        return Err(super::text::ONLY_TEXT_LITERAL.into());
    }
    if !matches!(kind, "text" | "dynamicText") && gives_text_block(p) {
        return Err(ONLY_TEXT_BLOCK.into());
    }
    if kind != "chart" && gives_chart_options_to(p, matches!(kind, "scaleBar" | "colorbar")) {
        return Err(ONLY_CHART_OPTIONS.into());
    }
    if kind != "section" && (gives(p, "direction") || gives(p, "at")) {
        return Err(ONLY_SECTION.into());
    }
    // "unitLabel": null too, as layout.update refuses it, since it means something on a scale bar.
    // But a grid's "labelPosition" is its own (#3847): inside or outside its frame.
    let bar_detail = |k: &str| k != "fit" && !(kind == "grid" && k == "labelPosition");
    if kind != "scaleBar"
        && (SCALE_BAR_KEYS.iter().any(|k| bar_detail(k) && gives(p, k)) || p.get("unitLabel").is_some() || p.get("divisionValue").is_some())
    {
        return Err(ONLY_SCALE_BAR_DETAILS.into());
    }
    if kind == "northArrow" && gives(p, "color") {
        return Err(NORTH_ARROW_NO_COLOR.into());
    }
    if !matches!(
        kind,
        "text"
            | "dynamicText"
            | "rectangle"
            | "ellipse"
            | "circle"
            | "line"
            | "arrow"
            | "extentIndicator"
            | "grid"
            | "section"
            | "scaleBar"
            | "legend"
            | "colorbar"
            | "table"
            | "chart"
            | "bivariate"
    ) && gives(p, "color")
    {
        return Err(ONLY_COLOR_ADDED.into());
    }
    // A legend's, colorbar's, table's or chart's ink (#2257), checked before anything is added:
    // none, absent or null, is the default dark grey. The other kinds read "color" as their own.
    let ink = given_color(p, "color")?;
    let shape = matches!(kind, "northArrow" | "rectangle" | "ellipse" | "circle");
    // A text's fill and outline (#3459) are its letters', read with it.
    let text = matches!(kind, "text" | "dynamicText");
    if gives(p, "fill") && !shape && !text && !matches!(kind, "scaleBar" | "extentIndicator") {
        return Err(ONLY_FILL.into());
    }
    if kind == "scaleBar" && gives(p, "outline") {
        return Err(SCALE_BAR_NO_OUTLINE.into());
    }
    if gives(p, "outline") && !shape && !text {
        return Err(ONLY_OUTLINE.into());
    }
    // Its soft shadow (#3458), refused on a kind that casts none before its keys are: a text casts
    // the shadow of the background the same call gives it.
    let shadow = match element_shadow(p, None)? {
        ShadowParam::Set(_) if matches!(kind, "text" | "dynamicText") && !gives(p, "background") => return Err(NO_TEXT_SHADOW.into()),
        ShadowParam::Set(_) if !matches!(kind, "rectangle" | "ellipse" | "circle" | "picture" | "text" | "dynamicText") => {
            return Err(NO_SHADOW.into());
        }
        ShadowParam::Set(sh) => Some(sh),
        ShadowParam::Absent | ShadowParam::Remove => None,
    };
    // A key the kind doesn't read is refused before anything is read or added (#3074), as a grid's
    // and an extent indicator's are (#2890).
    if let Some((what, keys)) = added_keys(kind) {
        only_add_keys(p, what, keys, ADD_ACCEPTED_KEYS)?;
    }
    // The box the new element sits on (#2257). A grid, an extent indicator or a section goes on a
    // map frame, which has none: refused rather than dropped.
    let background = match element_background(p, None)? {
        BackgroundParam::Set(_) if matches!(kind, "grid" | "extentIndicator" | "section") => return Err(NO_OVERLAY_BACKGROUND.into()),
        BackgroundParam::Set(b) => Some(b),
        BackgroundParam::Absent | BackgroundParam::Remove => None,
    };
    let i = index(s, p)?;
    // Where it follows its frame's map (#3925); a kind that sits by its own box refuses it.
    let anchor = match element_anchor(p, s.project.layouts.get(i).ok_or("no layout")?, None)? {
        AnchorParam::Set(_) if matches!(kind, "line" | "arrow" | "section" | "grid" | "extentIndicator" | "profile") => {
            return Err(NO_ANCHOR.into());
        }
        AnchorParam::Set(a) => Some(a),
        AnchorParam::Absent | AnchorParam::Remove => None,
    };
    // A picture's image, read and checked to draw before anything is added.
    let picture = if kind == "picture" { Some(picture_given(p)?.ok_or(NO_PICTURE)?) } else { None };
    // Its shape (#5200), checked before anything is added.
    let unclipped = (rustgis_map::layout::PictureClip::Rectangle, 0.0);
    let (clip, radius) = if kind == "picture" { picture_clip_param(p, unclipped)?.unwrap_or(unclipped) } else { unclipped };
    let unremembered = picture.as_ref().is_some_and(|g| g.unremembered);
    let l = s.project.layouts.get(i).ok_or("no layout")?;
    let (pw, ph) = (l.width, l.height);
    let (name, rect, k) = match kind {
        "northArrow" => {
            let frame = frame_of(l, p)?;
            let k = restyle(&ElementKind::north_arrow(frame), p)?.unwrap_or(ElementKind::north_arrow(frame));
            ("North Arrow", place(p, l, (pw - 30.0, 15.0, 16.0, 24.0))?, k)
        }
        "scaleBar" => {
            let frame = frame_of(l, p)?;
            let k = restyle(&ElementKind::scale_bar(frame), p)?.unwrap_or(ElementKind::scale_bar(frame));
            ("Scale Bar", place(p, l, (15.0, ph - 25.0, 70.0, 12.0))?, k)
        }
        "legend" => {
            let frame = frame_of(l, p)?;
            let title = crate::cmd::within(
                "title",
                "a legend's title",
                given_name(p, "title", "text")?.unwrap_or("Legend"),
                rustgis_map::layout::MAX_TITLE_CHARS,
            )?;
            let all_classes = b(p, "allClasses").unwrap_or(false);
            let hide_other = b(p, "hideOther").unwrap_or(false);
            let show_no_data = b(p, "showNoData").unwrap_or(false);
            let exclude = legend_exclude(s, l, frame, p)?.unwrap_or_default();
            let layer_order = legend_layer_order(s, l, frame, p)?.unwrap_or_default();
            let columns = legend_columns_param(p)?.unwrap_or(1);
            let column_breaks = legend_column_breaks(s, l, frame, p)?.unwrap_or_default();
            let labels = match legend_labels(s, l, frame, p)? {
                Some(given) => with_labels(&BTreeMap::new(), given)?,
                None => BTreeMap::new(),
            };
            let class_labels = match legend_class_labels(s, l, frame, p)? {
                Some(given) => with_class_labels(&ClassLabels::default(), given)?,
                None => ClassLabels::default(),
            };
            let hidden_classes = match legend_hidden_classes(s, (l, frame), &HiddenClasses::NONE, p)? {
                Some(given) => with_hidden_classes(&HiddenClasses::default(), given)?,
                None => HiddenClasses::default(),
            };
            let headings = LegendHeadings::new(legend_headings(s, (l, frame), &[], p)?.unwrap_or_default());
            let (read, said) = read_class_details(s, (l, frame), p)?;
            let class_details = match legend_class_details(s, (l, frame), &read)? {
                Some(given) => with_class_details(&ClassDetails::default(), given)?,
                None => ClassDetails::default(),
            };
            titles_beside_labels(&read, &class_labels, &class_details)?;
            details_said = said;
            let patches = match legend_patches(s, (l, frame), &LegendPatches::NONE, p)? {
                Some(given) => with_patches(&LegendPatches::default(), given)?,
                None => LegendPatches::default(),
            };
            let text_size =
                text_size_param(p, "textSize", rustgis_map::layout::LEGEND_TEXT_PT)?.unwrap_or(rustgis_map::layout::LEGEND_TEXT_PT);
            let fit = legend_fit_param(p)?.unwrap_or_default();
            let show_layer_names = legend_names_param(p)?.map_or(LayerNames::Shown, LayerNames::from_shown);
            let show_counts = legend_counts_param(p)?.map_or(FeatureCounts::Hidden, FeatureCounts::from_shown);
            let subtitle = legend_subtitle_param(p)?.unwrap_or_default();
            let sizes = legend_sizes_param(p)?.unwrap_or_default();
            let patch_width = legend_patch_width_param(p)?.unwrap_or(rustgis_map::layout::LEGEND_PATCH_WIDTH_PT);
            let patch_height = legend_patch_height_param(p)?.unwrap_or(rustgis_map::layout::LEGEND_PATCH_HEIGHT_PT);
            let patch_shape = legend_patch_shape_param(p)?.unwrap_or_default();
            let line_patch = legend_line_patch_param(p)?.unwrap_or_default();
            let scaling = legend_scaling_param(p, Default::default())?;
            let wrap_width = legend_wrap_width_param(p)?.flatten();
            let one_row = legend_one_row_param(p)?.unwrap_or(false);
            columns_set_elsewhere(one_row, (&column_breaks, true), (columns, true), (fit, true))?;
            headings_beside_breaks(!headings.is_empty(), one_row, &column_breaks)?;
            let (font, font_name) = text_font(p, (rustgis_map::layout::FontFamily::Sans, None))?;
            let styles = legend_styles_param(p, Default::default())?;
            let halo = text_halo(p, TextHalo::default())?;
            (
                "Legend",
                place(p, l, (pw - 70.0, 45.0, 60.0, 80.0))?,
                ElementKind::Legend {
                    frame,
                    title,
                    all_classes,
                    hide_other,
                    show_no_data,
                    exclude,
                    layer_order,
                    column_breaks,
                    one_row,
                    columns,
                    labels,
                    color: ink,
                    text_size,
                    fit,
                    show_layer_names,
                    class_labels,
                    hidden_classes,
                    headings,
                    class_details,
                    patches,
                    show_counts,
                    subtitle,
                    sizes,
                    patch_width,
                    patch_height,
                    patch_shape,
                    line_patch,
                    scaling,
                    wrap_width,
                    font,
                    font_name,
                    styles,
                    halo,
                },
            )
        }
        "colorbar" => {
            let frame = frame_of(l, p)?;
            let named = given_layer_in(frame_map(s, l, frame)?, p, COLORBAR_LAYER_NAMES)?;
            let layer = colorbar_layer(s, l, frame, named)?;
            let title = match given_name(p, "title", "text")? {
                Some(t) => crate::cmd::within("title", "a colorbar's title", t, rustgis_map::layout::MAX_TITLE_CHARS)?,
                None => {
                    // The layer's name, as far as a title goes (one from an import may be longer).
                    let name = layer.clone().unwrap_or_default();
                    let title: String = name.chars().take(rustgis_map::layout::MAX_TITLE_CHARS).collect();
                    title_cut = title.len() < name.len();
                    title
                }
            };
            let orientation = orientation(p)?.unwrap_or_default();
            let rect = match orientation {
                Orientation::Horizontal => (15.0, ph - 45.0, 80.0, 16.0),
                Orientation::Vertical => (pw - 40.0, 45.0, 25.0, 80.0),
            };
            let k = ElementKind::Colorbar {
                frame,
                // Kept only when named: otherwise (none, or "") it follows the map's top shown raster with a
                // colour scale, not drawn by classes.
                layer: named.filter(|n| !n.trim().is_empty()).and(layer),
                title,
                orientation,
                ticks: ticks(p)?.unwrap_or(5),
                tick_side: tick_side(p)?.unwrap_or_default(),
                reverse: b(p, "reverse").unwrap_or(false),
                color: ink,
                text_size: text_size_param(p, "textSize", COLORBAR_TEXT_PT)?.unwrap_or(COLORBAR_TEXT_PT),
                decimals: given_decimals(p, usize::from(MAX_COLORBAR_DECIMALS))?.flatten(),
            };
            ("Colorbar", place(p, l, rect)?, k)
        }
        "bivariate" => {
            let key = new_bivariate(s, l, p)?;
            ("Bivariate Key", place(p, l, (15.0, ph - 65.0, 50.0, 50.0))?, ElementKind::Bivariate(key))
        }
        "text" | "dynamicText" => {
            let default = if kind == "text" { "Text" } else { "{map} · {scale} · {date}" };
            let text =
                crate::cmd::within("text", "a text element's text", ps(p, "text").unwrap_or(default), rustgis_map::layout::MAX_TEXT_CHARS)?;
            let fonts = rustgis_map::graphics::FONT_SIZE;
            let size = f(p, "size").unwrap_or(12.0).clamp(*fonts.start(), *fonts.end());
            let (italic, (align, justify), letter_spacing) = text_style(p, false, (TextAlign::Left, Some(false)), 0.0)?;
            let (font, font_name) = text_font(p, (FontFamily::Sans, None))?;
            let rotation = turn.unwrap_or(0.0);
            let wrap = text_wrap(p)?.unwrap_or(false);
            let (valign, line_spacing, case) = text_block_settings(p, (TextVAlign::Top, LINE_SPACING, TextCase::None))?;
            let ink = color(p, "color", Rgba::rgb(0x1F, 0x29, 0x37))?;
            let (outline, fill) = text_outline_fill(p, (None, TextFill::Solid), (ink, size))?;
            let k = ElementKind::Text {
                text,
                size,
                color: ink,
                bold: b(p, "bold").unwrap_or(false),
                italic,
                align,
                justify,
                letter_spacing,
                font,
                font_name,
                rotation,
                wrap,
                valign,
                line_spacing,
                case,
                halo: text_halo(p, TextHalo::default())?,
                outline,
                fill,
                markup: super::text::text_markup(p)?.unwrap_or(false),
                literal: super::text::text_literal(p)?.unwrap_or(false),
                flow_polygon,
            };
            (if kind == "text" { "Text" } else { "Dynamic Text" }, place(p, l, (15.0, 12.0, 120.0, (size * 0.5).max(8.0)))?, k)
        }
        "picture" => {
            let GivenPicture { image, source, .. } = picture.ok_or(NO_PICTURE)?;
            ("Picture", place(p, l, (pw - 60.0, ph - 50.0, 45.0, 35.0))?, ElementKind::Picture { image, source, clip, radius })
        }
        "table" => {
            let frame = frame_of(l, p)?;
            let layer = frame_layer_name(s, l, frame, p)?;
            let rows = table_rows(p)?.unwrap_or(12);
            let fields = match table_fields(p)? {
                Some(names) => table_columns(frame_dataset(s, l, frame, &layer).ok_or("no such layer")?, &names, &[])?,
                None => Vec::new(),
            };
            let text_size = text_size_param(p, "textSize", TABLE_TEXT_PT)?.unwrap_or(TABLE_TEXT_PT);
            let header = table_header(p)?.unwrap_or(true);
            let sort = match given_name(p, "sort", "a field's name")? {
                Some(name) => Some(table_sort(frame_dataset(s, l, frame, &layer).ok_or("no such layer")?, name, None)?),
                None => None,
            };
            let descending = table_switch(p, "descending")?.unwrap_or(false);
            let selected_only = table_switch(p, "selectedOnly")?.unwrap_or(false);
            let in_frame_only = table_switch(p, "inFrameOnly")?.unwrap_or(false);
            let k = ElementKind::Table {
                frame,
                layer,
                rows,
                color: ink,
                fields,
                text_size,
                header,
                sort,
                descending,
                selected_only,
                in_frame_only,
            };
            ("Table Frame", place(p, l, (15.0, ph * 0.6, pw * 0.5, ph * 0.35))?, k)
        }
        "chart" => {
            let frame = frame_of(l, p)?;
            let layer = frame_layer_name(s, l, frame, p)?;
            let ds = frame_dataset(s, l, frame, &layer).ok_or("no such layer")?;
            let mut o = chart_options(p, ChartOptions::default(), ds)?;
            // A new chart's stack is the one given, so one it can't draw is refused, never let go.
            if let Some(said) = stack_or_refuse(p, &mut o)? {
                return Err(said);
            }
            // So is its form: a new chart's form is the one given, so one it can't take is refused
            // (the error) rather than let go; whatever else it says is said. The keys it doesn't read
            // are kept, and said.
            chart_said.extend(form_or_refuse(p, &mut o, true)?);
            chart_said.extend(unread_by_form(p, &o));
            // Not given: the first numeric field, or for a count the field it groups by.
            let field = match given_name(p, "field", "a field's name")? {
                Some(fl) => ds.field_index(fl).and_then(|i| ds.fields.get(i)).ok_or_else(|| format!("no field '{fl}'"))?,
                None => ds
                    .fields
                    .iter()
                    .find(|f| f.ty.is_numeric())
                    .or_else(|| {
                        o.group.as_deref().filter(|_| o.statistic == StatKind::Count).and_then(|g| ds.fields.iter().find(|f| f.name == g))
                    })
                    .ok_or("the layer has no numeric field")?,
            };
            chart_measures(field, &o)?;
            let k = ElementKind::Chart {
                frame,
                layer,
                field: field.name.clone(),
                label: o.label,
                color: ink,
                group: o.group,
                statistic: o.statistic,
                order: o.order,
                bars: o.bars,
                other: o.other,
                orientation: o.orientation,
                values: o.values,
                decimals: o.decimals,
                title: o.title,
                bar_color: o.bar_color,
                label_align: o.label_align,
                classes: o.classes,
                stack: o.stack,
                mirror: o.mirror,
                max: o.max,
                hide_labels: o.hide_labels,
                bar_outline: o.bar_outline,
                form: o.form,
                percent: o.percent,
                field2: o.field2,
                end_colors: o.end_colors,
                end_names: o.end_names,
                min: o.min,
            };
            ("Chart Frame", place(p, l, (pw * 0.55, ph * 0.6, pw * 0.4, ph * 0.35))?, k)
        }
        "rectangle" => {
            let k = ElementKind::Rectangle {
                fill: color(p, "fill", Rgba::new(0, 0, 0, 0))?,
                outline: color(p, "outline", color(p, "color", Rgba::rgb(0x22, 0x22, 0x22))?)?,
                width: shape_width(p, 1.0)?.clamp(SHAPE_WIDTH.0, SHAPE_WIDTH.1),
                radius: corner_radius(p, 0.0)?,
                dash: element_dash(p)?.flatten(),
            };
            // Without a box it frames the page, as a neatline does; with any part of one it's a shape.
            if ["x", "y", "w", "h"].iter().any(|k| p.get(k).is_some_and(|v| !v.is_null())) {
                ("Rectangle", place(p, l, (pw * 0.4, ph * 0.4, pw * 0.2, ph * 0.2))?, k)
            } else {
                ("Neatline", place(p, l, (5.0, 5.0, pw - 10.0, ph - 10.0))?, k)
            }
        }
        "ellipse" | "circle" => {
            let k = ElementKind::Ellipse {
                fill: color(p, "fill", Rgba::new(0, 0, 0, 0))?,
                outline: color(p, "outline", color(p, "color", Rgba::rgb(0x22, 0x22, 0x22))?)?,
                width: shape_width(p, 1.0)?.clamp(SHAPE_WIDTH.0, SHAPE_WIDTH.1),
                dash: element_dash(p)?.flatten(),
            };
            // A circle is an ellipse in a square box.
            let d = (pw.min(ph) * 0.25).max(5.0);
            let (w, h) = if kind == "circle" { (d, d) } else { (d * 1.5, d) };
            let name = if kind == "circle" { "Circle" } else { "Ellipse" };
            (name, place(p, l, ((pw - w) / 2.0, (ph - h) / 2.0, w, h))?, k)
        }
        "line" | "arrow" => {
            let arrow = kind == "arrow";
            let head = line_head(p, if arrow { LineHead::End } else { LineHead::None })?;
            let color = color(p, "color", Rgba::rgb(0x22, 0x22, 0x22))?;
            let width = shape_width(p, if arrow { 1.5 } else { 1.0 })?.clamp(LINE_WIDTH.0, LINE_WIDTH.1);
            let dash = element_dash(p)?.flatten();
            let len = (pw.min(ph) * 0.4).max(10.0);
            let name = if head == LineHead::None { "Line" } else { "Arrow" };
            // Held to the same range with or without an angle: line_at_angle would change a length
            // outside it.
            let given_length = given_num(p, "length", "a number of mm")?;
            if given_length.is_some_and(|n| n < LINE_LENGTH_MM.0 || n > LINE_LENGTH_MM.1) {
                return Err("length is 0.1 mm or more and up to 5000 mm".into());
            }
            // At an angle, centred on the page unless x or y moves it; else the box is the
            // direction's, with room either side of a level or upright line to pick it up by.
            let curve = line_points(p)?.flatten();
            let (rect, dir, head) = match given_num(p, "angle", "a number of degrees")? {
                _ if let Some((rect, _)) = &curve => (*rect, LineDir::Horizontal, head),
                Some(angle) => {
                    // The angle sets the direction, so a "dir" as well would be overruled.
                    if p.get("dir").is_some_and(|v| !v.is_null()) {
                        return Err("give a line a dir or an angle, not both".into());
                    }
                    // The box is exact for the angle and length: place() would resize it.
                    let length = given_length.unwrap_or(len);
                    let ((x, y, w, h), dir, head) = checked_line_at_angle((pw / 2.0, ph / 2.0), length, angle, head)?;
                    let (x, y) = (f(p, "x").unwrap_or(x), f(p, "y").unwrap_or(y));
                    if x.abs() > 5000.0 || y.abs() > 5000.0 {
                        return Err("element positions are up to 5000 mm".into());
                    }
                    ((x, y, w, h), dir, head)
                }
                None => {
                    let dir = line_dir(p, LineDir::Horizontal)?;
                    if let Some(length) = given_length {
                        // A length sizes the line itself, so a w or h as well would be overruled.
                        if ["w", "h"].iter().any(|k| p.get(k).is_some_and(|v| !v.is_null())) {
                            return Err("give a line a length or a w and h, not both".into());
                        }
                        // The box is exact for the length: place() would hold it inside the page.
                        let (w, h) = line_box(dir, length);
                        let (x, y) = (f(p, "x").unwrap_or((pw - w) / 2.0), f(p, "y").unwrap_or((ph - h) / 2.0));
                        if x.abs() > 5000.0 || y.abs() > 5000.0 {
                            return Err("element positions are up to 5000 mm".into());
                        }
                        ((x, y, w, h), dir, head)
                    } else {
                        let (w, h) = match dir {
                            LineDir::Horizontal => (len, LINE_BOX_MM),
                            LineDir::Vertical => (LINE_BOX_MM, len),
                            LineDir::Falling | LineDir::Rising => (len, len * DIAGONAL_ASPECT),
                        };
                        (place(p, l, ((pw - w) / 2.0, (ph - h) / 2.0, w, h))?, dir, head)
                    }
                }
            };
            let points = curve.map_or_else(Vec::new, |(_, points)| points);
            (name, rect, ElementKind::Line { color, width, dir, head, dash, points })
        }
        "extentIndicator" => {
            only_add_keys(p, "an extent indicator", ADD_EXTENT_INDICATOR_KEYS, &[])?;
            let frame = frame_of(l, p)?;
            let of =
                p.get("of").and_then(Value::as_u64).and_then(|v| u32::try_from(v).ok()).ok_or("of (the frame to outline) is required")?;
            if of == frame || !matches!(l.element(of).map(|e| &e.kind), Some(ElementKind::MapFrame { .. })) {
                return Err("of must be another map frame".into());
            }
            unlocked(l, frame)?;
            let kind = &l.element(frame).ok_or_else(|| format!("no element {frame}"))?.kind;
            let indicators = with_indicator(kind, of, p)?;
            let l = active(s, p)?;
            if let Some(e) = l.element_mut(frame) {
                e.kind.set_extent_indicators(indicators);
            }
            let range = (rustgis_map::layout::MIN_INDICATOR_WIDTH, rustgis_map::layout::MAX_INDICATOR_WIDTH);
            say_held(s, "Add Element", held_width(p, "extent indicator width", range).into_iter().collect());
            return Ok(json!({"element": frame}));
        }
        "grid" => {
            only_add_keys(p, "a grid", ADD_GRID_KEYS, &[])?;
            let frame = frame_of(l, p)?;
            unlocked(l, frame)?;
            let kind = &l.element(frame).ok_or("no such map frame")?.kind;
            // A grid of another type over one of the frame's clears its steps (#4067).
            let (new, cleared) = grids_changed(kind, p, b(p, "off").unwrap_or(false))?;
            let l = active(s, p)?;
            if let Some(e) = l.element_mut(frame) {
                e.kind.set_grid_list(new);
            }
            if let Some(text) = cleared {
                s.notify_loss(rustgis_data::loss::LossCode::ChangedGridTypeStep, text);
            }
            if !b(p, "off").unwrap_or(false)
                && let Some(text) = ps(p, "crs")
            {
                crate::cmd::say_crs_note(s, text);
            }
            return Ok(json!({"element": frame}));
        }
        "section" => {
            // The frame's box is its own, and a line has no text: refused rather than dropped.
            let given = p.as_object().and_then(|o| o.keys().find(|k| !ADDED_SECTION_KEYS.contains(&k.as_str()) && gives(p, k)));
            if let Some(k) = given {
                return Err(format!("a section takes no \"{k}\" (it reads {})", ADDED_SECTION_KEYS.join(", ")));
            }
            let frame = frame_of(l, p)?;
            unlocked(l, frame)?;
            let Some(ElementKind::MapFrame { sections, center, map, scale, .. }) = l.element(frame).map(|e| &e.kind) else {
                return Err(format!("element {frame} isn't a map frame"));
            };
            let on = s.project.maps.iter().find(|m| m.is_called(map)).map(|m| (m, *scale));
            if sections.len() >= MAX_SECTIONS {
                return Err(format!("a map frame holds at most {MAX_SECTIONS} section lines"));
            }
            // The options given, over a horizontal line through the frame's middle.
            let name = if gives(p, "name") { section_name(p, "name")? } else { Section::free_name(sections).unwrap_or_default() };
            let turn = if center.x.abs() > 180.0 { 360.0 * (center.x / 360.0).round() } else { 0.0 };
            let middle = Coord::new(center.x - turn, center.y);
            let new = section_params(p, Section::new(name.clone(), SectionLine::Horizontal(middle)), sections, None, on)?;
            let l = active(s, p)?;
            if let Some(ElementKind::MapFrame { sections, .. }) = l.element_mut(frame).map(|e| &mut e.kind) {
                sections.push(new);
            }
            let held = held_width(p, "section width", rustgis_map::layout::SECTION_WIDTHS).into_iter().chain(held_ticks(p)).collect();
            say_held(s, "Add Element", held);
            say_section_not_drawn(s, i, frame, &name);
            // The profiles of a line removed before follow the one that takes its name (#5194).
            let mut unscaled = Vec::new();
            if let Some(l) = s.project.layouts.get_mut(i) {
                unscaled = drop_frame_scales(l, frame, &name);
                l.fit_profiles();
            }
            say_held(s, "Add Element", unscaled);
            say_profiles_unscaled(s, i, frame);
            return Ok(json!({"element": frame, "section": name}));
        }
        o => return Err(format!("unknown element kind '{o}'")),
    };
    let warning = match &k {
        ElementKind::Text { font, font_name, bold, italic, text, markup, .. } => {
            let fallback_given = p.get("fallback").is_some_and(|v| !v.is_null());
            super::text::text_faces(text, *markup, (*bold, *italic))
                .into_iter()
                .find_map(|face| font_warning(*font, font_name.as_deref(), fallback_given, face))
        }
        // Its `N` is bold; a call that gives no font is told nothing.
        ElementKind::NorthArrow { font, font_name, .. } if gives_font(p) => {
            font_warning(*font, font_name.as_deref(), p.get("fallback").is_some_and(|v| !v.is_null()), (true, false))
        }
        ElementKind::ScaleBar { font, font_name, .. } if gives_font(p) => {
            font_warning(*font, font_name.as_deref(), p.get("fallback").is_some_and(|v| !v.is_null()), (false, false))
        }
        ElementKind::Legend { font, font_name, .. } if gives_font(p) => {
            legend_font_warning(*font, font_name.as_deref(), p.get("fallback").is_some_and(|v| !v.is_null()))
        }
        _ => None,
    };
    // A colorbar with nothing to show says why, as a notice the app shows.
    let empty_colorbar = match &k {
        ElementKind::Colorbar { frame, layer: None, .. } => colorbar_without_raster(s, i, *frame),
        _ => None,
    };
    let l = s.project.layouts.get_mut(i).ok_or("no layout")?;
    let id = l.add(name, rect, k);
    if let Some(e) = l.element_mut(id) {
        e.background = background;
        e.anchor = anchor;
        e.shadow = shadow;
        if let Some(turn) = turn {
            e.set_rotation(turn);
        }
    }
    if tells_legend_fit(s, i, id, p, true) {
        say_legend_fit(s, i, id);
    }
    say_details_read(s, details_said);
    if kind == "legend" {
        say_raster_keys(s, i, id);
    }
    if title_cut {
        let text = crate::notice_text::NoticeText::format(
            "the colorbar's title is the first {n} characters of its layer's name",
            [("n", rustgis_map::layout::MAX_TITLE_CHARS.to_string().into())],
        );
        s.notify_loss(rustgis_data::loss::LossCode::ChangedCut, text);
    }
    if kind == "chart" {
        for said in chart_said {
            s.notify(said, false);
        }
        say_chart_losses(s, i, id);
    }
    say_table_cut(s, i, id);
    // A legend's title lines its box has no height for are said when it is given a title or a
    // subtitle (#3129), as `layout.update` does; a legend given neither says nothing, as before.
    if kind != "legend"
        || ["title", "subtitle", "titleBold", "titleColor", "titleSizeFactor"].iter().any(|k| p.get(*k).is_some_and(|v| !v.is_null()))
    {
        say_text_fit(s, i, id, true);
    }
    super::text::say_justify_unwrapped(s, i, id, p);
    super::text::say_marks_unread(s, i, id, p);
    say_fit_unread(s, i, id, p);
    // An element placed past the page's edge, which an export cuts (#3389).
    say_off_page(s, i, id);
    say_text_statistics(s, i, id);
    if let Some(said) = empty_colorbar {
        s.warn(said);
    }
    say_colorbar_classes_off(s, i, id);
    say_bivariate(s, i, id, p);
    if unremembered {
        s.notify(picture_unremembered(), false);
    }
    let mut held = held_to_limits(p, Shape::of_name(kind));
    if kind == "table" {
        held.extend(held_rows(p));
    }
    say_held(s, "Add Element", held);
    if kind == "northArrow" {
        update::say_svg_arrow_keys_ignored(s, i, id, p, "Add Element");
    }
    if kind == "chart"
        && let Some(v) = p.get("barOutline")
        && let Some(said) = nested_ignored_keys("layout.addElement barOutline", v, OUTLINE_STYLE_KEYS)
    {
        s.warn(said);
    }
    say_name_ignored(s, p, kind);
    say_frame_ignored(s, p, kind);
    let mut out = json!({"element": id});
    if let Some(w) = warning {
        out["warning"] = json!(w);
    }
    Ok(out)
}

pub(in crate::cmd::layout) fn orientation(p: &Value) -> Result<Option<Orientation>, String> {
    orientation_of(p, "orientation")
}

pub(in crate::cmd::layout) fn orientation_of(p: &Value, key: &str) -> Result<Option<Orientation>, String> {
    match given_name(p, key, "horizontal or vertical")?.map(|o| o.trim().to_ascii_lowercase()) {
        None => Ok(None),
        Some(o) if o == "horizontal" => Ok(Some(Orientation::Horizontal)),
        Some(o) if o == "vertical" => Ok(Some(Orientation::Vertical)),
        Some(o) => Err(format!("unknown orientation '{o}' (horizontal or vertical)")),
    }
}

pub(in crate::cmd::layout) fn tick_side(p: &Value) -> Result<Option<TickSide>, String> {
    match given_name(p, "tickSide", "below, above, right or left")? {
        None => Ok(None),
        Some(t) => TickSide::from_name(t).map(Some).ok_or_else(|| format!("unknown tickSide '{t}' (below, above, right or left)")),
    }
}

/// A colorbar's tick count: one outside 2 to [`MAX_COLORBAR_TICKS`] is refused, not held to the
/// nearest end.
pub(in crate::cmd::layout) fn ticks(p: &Value) -> Result<Option<usize>, String> {
    given_count_from(p, "ticks", 2, MAX_COLORBAR_TICKS)
}

/// An extent indicator's outline colour and width (points) from `color` and `width` in `p`, each
/// keeping `current`'s when not given; one given but not a colour or a number is an error, not
/// left as it was.
pub(in crate::cmd::layout) fn indicator_style(p: &Value, current: (Rgba, f64)) -> Result<(Rgba, f64), String> {
    outline_style(p, current, (rustgis_map::layout::MIN_INDICATOR_WIDTH, rustgis_map::layout::MAX_INDICATOR_WIDTH))
}

/// An extent indicator's fill from `fill` in `p`: `current` when not given, none for `null`, else
/// a colour; one given but not a colour is an error, not left as it was (#4019).
pub(in crate::cmd::layout) fn indicator_fill(p: &Value, current: Option<Rgba>) -> Result<Option<Rgba>, String> {
    match p.get("fill") {
        None => Ok(current),
        Some(Value::Null) => Ok(None),
        Some(v) => {
            v.as_str().and_then(Rgba::from_hex).map(Some).ok_or_else(|| "fill must be #RRGGBB or #RRGGBBAA, or null for none".into())
        }
    }
}

/// A map frame's extent indicators with `of` outlined as `p` says: restyled when outlined
/// already, else added after the others (#3394). A frame's first takes the colour and width of one
/// removed before it.
fn with_indicator(kind: &ElementKind, of: u32, p: &Value) -> Result<Vec<ExtentIndicator>, String> {
    let mut list = kind.extent_indicators();
    let at = list.iter().position(|i| i.of == of);
    if at.is_none() && list.len() >= rustgis_map::layout::MAX_EXTENT_INDICATORS {
        return Err(format!("a map frame outlines at most {} other frames", rustgis_map::layout::MAX_EXTENT_INDICATORS));
    }
    let current = match (at.and_then(|i| list.get(i)), kind) {
        (Some(i), _) => (i.color, i.width, i.fill),
        (None, ElementKind::MapFrame { extent_color, extent_width, .. }) if list.is_empty() => (*extent_color, *extent_width, None),
        _ => (rustgis_map::layout::INDICATOR_COLOR, rustgis_map::layout::INDICATOR_WIDTH, None),
    };
    let (color, width) = indicator_style(p, (current.0, current.1))?;
    let fill = indicator_fill(p, current.2)?;
    let new = ExtentIndicator { of, color, width, fill };
    match at.and_then(|i| list.get_mut(i)) {
        Some(i) => *i = new,
        None => list.push(new),
    }
    Ok(list)
}

/// A map frame's border colour and width (points, 0 for none) from `color` and `width` in `p`,
/// each keeping the frame's when not given (#2557), as [`indicator_style`] reads them.
pub(in crate::cmd::layout) fn border_style(p: &Value, kind: &ElementKind) -> Result<(Rgba, f64), String> {
    let current = match kind {
        ElementKind::MapFrame { border_color, border_width, .. } => (*border_color, *border_width),
        _ => (rustgis_map::layout::FRAME_BORDER_COLOR, rustgis_map::layout::FRAME_BORDER_WIDTH),
    };
    outline_style(p, current, (0.0, rustgis_map::layout::MAX_FRAME_BORDER_WIDTH))
}

/// Says that a `name` given for an element that isn't a section is ignored, as it always was.
fn say_name_ignored(s: &mut Session, p: &Value, kind: &str) {
    if gives(p, "name") {
        s.notify(format!("Add Element ignores \"name\" for a {kind}: only a section takes one (layout.update names an element)"), false);
    }
}

/// Says a `frame` given a kind with no frame to read it for is ignored: taken rather than refused,
/// as every release before took it with every kind (the ribbon sent one, and recorded steps may
/// still), but not passed over without a word.
fn say_frame_ignored(s: &mut Session, p: &Value, kind: &str) {
    if gives(p, "frame") && !add_element_reads_frame(kind) {
        s.notify(format!("Add Element ignores \"frame\": {kind} isn't drawn from a map frame"), false);
    }
}

/// What a `direction` or an `at` given for an element that isn't a section is told.
const ONLY_SECTION: &str = "only sections take a direction and a place (at)";
/// What `layout.addElement` takes for a section.
const ADDED_SECTION_KEYS: [&str; 15] =
    ["layout", "kind", "frame", "name", "direction", "at", "from", "to", "layer", "where", "points", "color", "width", "dash", "ticks"];
/// What a map frame's `"section"` object takes in `layout.update`.
const SECTION_KEYS: [&str; 14] =
    ["name", "newName", "direction", "at", "from", "to", "layer", "where", "points", "color", "width", "dash", "remove", "ticks"];

/// The section name `p` gives as `key`, trimmed: refused blank or too long.
fn section_name(p: &Value, key: &str) -> Result<String, String> {
    let name = ps(p, key).map(str::trim).filter(|n| !n.is_empty()).ok_or_else(|| format!("{key} must be a section line's name"))?;
    crate::cmd::within(key, "a section line's name", name, rustgis_map::layout::MAX_SECTION_NAME)
}

/// The place `p` gives as `key`, when it gives one.
fn place_given(p: &Value, key: &str) -> Result<Option<Coord>, String> {
    let Some(v) = p.get(key).filter(|v| !v.is_null()) else { return Ok(None) };
    let place = v.as_array().filter(|a| a.len() == 2).and_then(|a| Some((a.first()?.as_f64()?, a.get(1)?.as_f64()?)));
    let (x, y) = place
        .filter(|(x, y)| (-180.0..=180.0).contains(x) && (-90.0..=90.0).contains(y))
        .ok_or_else(|| format!("{key} is [longitude, latitude], within ±180 and ±90"))?;
    Ok(Some(Coord::new(x, y)))
}

/// The vertices, in longitude/latitude, of the one feature of a line layer of the frame's map
/// that `where` matches among those drawn (#5194): its parts in order, each starting where the
/// last ended.
///
/// Runs on the UI thread with the command, which can't add the section without these vertices: one
/// pass of the filter over the layer's rows, which looks at Cancel, and one feature copied, of at
/// most [`MAX_SECTION_VERTICES`](rustgis_map::layout::MAX_SECTION_VERTICES).
fn feature_path(p: &Value, frame: Option<(&Map, f64)>) -> Result<Vec<Coord>, String> {
    use rustgis_data::GeometryType;
    let (map, scale) = frame.ok_or("its frame's map is missing")?;
    let (Some(name), Some(clause)) = (given_layer_in(map, p, "a line layer's name")?, ps(p, "where")) else {
        return Err("a section of direction path needs layer (a line layer) and where (matching one feature)".into());
    };
    let l = map
        .layer_by_name(name)
        .filter(|l| l.geometry_type() == GeometryType::Polyline)
        .ok_or_else(|| format!("no line layer '{}' in {}", name.trim(), map.name))?;
    let mut rows = rustgis_data::query::select_with_diagnostics_checked(clause, &l.dataset)?;
    if l.has_drawn_filter(scale) {
        let drawn = l.drawn_rows_checked(scale).map_err(|e| e.to_string())?;
        rows.retain(|r| drawn.get(*r).is_none_or(|d| *d));
    }
    let [row] = rows.as_slice() else {
        return Err(format!("where must match one feature of {}: it matches {}", l.name, rows.len()));
    };
    let to = l.dataset.lonlat_conversion().map_err(|e| format!("{}: {e}", l.name))?;
    let feature = l.dataset.features.row(*row);
    let geometry = feature.as_ref().and_then(|f| f.geometry()).ok_or("that feature has no geometry")?;
    let mut path = crate::cmd::workspace::section_run(&to, &geometry, &l.name, "that feature")?;
    if path.windows(2).all(|w| matches!(w, [a, b] if same_place(a, b))) {
        return Err("that feature has no length".into());
    }
    // As a reopened project has them: a longitude past ±180° a turn nearer.
    path.iter_mut().for_each(|c| *c = rustgis_map::layout::section_place(*c));
    Ok(path)
}

/// A path section's vertices given as `points` (#5194), in longitude/latitude, as
/// [`feature_path`] keeps a feature's.
fn points_path(p: &Value) -> Result<Vec<Coord>, String> {
    use rustgis_map::layout::MAX_SECTION_VERTICES;
    const SHAPE: &str = "points is [[longitude, latitude], …], two or more";
    let given = p.get("points").and_then(Value::as_array).filter(|a| a.len() > 1).ok_or(SHAPE)?;
    if given.len() > MAX_SECTION_VERTICES {
        return Err(format!("points has {} vertices, more than the {MAX_SECTION_VERTICES} a path section holds", given.len()));
    }
    let mut path = Vec::with_capacity(given.len());
    for v in given {
        let (x, y) = v
            .as_array()
            .filter(|a| a.len() == 2)
            .and_then(|a| Some((a.first()?.as_f64()?, a.get(1)?.as_f64()?)))
            .filter(|(x, y)| x.abs() <= 540.0 && y.abs() <= 90.0)
            .ok_or(SHAPE)?;
        path.push(rustgis_map::layout::section_place(Coord::new(x, y)));
    }
    if path.windows(2).all(|w| matches!(w, [a, b] if same_place(a, b))) {
        return Err("points make a line with no length".into());
    }
    Ok(path)
}

/// A section line with the options in `p` over `base`'s, its name one no other of its frame's
/// `sections` has (`own` is its own index there); a bad value is an error, leaving nothing changed.
/// `frame` is the frame's map and scale, which a path's feature is read from.
fn section_params(
    p: &Value,
    base: Section,
    sections: &[Section],
    own: Option<usize>,
    frame: Option<(&Map, f64)>,
) -> Result<Section, String> {
    let mut new = base;
    if let Some(other) = Section::find(sections, &new.name).filter(|i| Some(*i) != own).and_then(|i| sections.get(i)) {
        return Err(format!("the frame already has a section line '{}'", other.name));
    }
    let direction = match gives(p, "direction") {
        false => new.line.code().to_string(),
        true => ps(p, "direction").unwrap_or_default().trim().to_ascii_lowercase(),
    };
    let only = |keys: &[&str], of: &str| match keys.iter().find(|k| gives(p, k)) {
        Some(k) => Err(format!("\"{k}\" is for a section of direction {of}")),
        None => Ok(()),
    };
    match direction.as_str() {
        "horizontal" | "vertical" => {
            only(&["from", "to"], "line")?;
            only(&["layer", "where", "points"], "path")?;
            let at = place_given(p, "at")?.unwrap_or_else(|| new.line.at());
            new.line = SectionLine::from_name(&direction, at).ok_or("direction is horizontal, vertical, line or path")?;
        }
        "line" => {
            only(&["at"], "horizontal or vertical")?;
            only(&["layer", "where", "points"], "path")?;
            let kept = match new.line {
                SectionLine::Line(ends) => Some(ends),
                _ => None,
            };
            let from = place_given(p, "from")?.or(kept.map(|[a, _]| a));
            let to = place_given(p, "to")?.or(kept.map(|[_, b]| b));
            let (Some(from), Some(to)) = (from, to) else {
                return Err("a section of direction line needs from and to, each [longitude, latitude]".into());
            };
            if same_place(&from, &to) {
                return Err("from and to are the same place".into());
            }
            new.line = SectionLine::Line([from, to]);
        }
        "path" => {
            only(&["at"], "horizontal or vertical")?;
            only(&["from", "to"], "line")?;
            if gives(p, "points") {
                if gives(p, "layer") || gives(p, "where") {
                    return Err("give a section of direction path its points, or its layer and where, not both".into());
                }
                new.line = SectionLine::Path(points_path(p)?);
            } else if !matches!(new.line, SectionLine::Path(_)) || gives(p, "layer") || gives(p, "where") {
                new.line = SectionLine::Path(feature_path(p, frame)?);
            }
        }
        _ => return Err("direction is horizontal, vertical, line or path".into()),
    }
    (new.color, new.width) = outline_style(p, (new.color, new.width), rustgis_map::layout::SECTION_WIDTHS)?;
    new.dash = element_dash(p)?.unwrap_or(new.dash);
    match p.get("ticks") {
        None => {}
        Some(Value::Null) => new.ticks = None,
        Some(v) => {
            let km = v.as_f64().filter(|v| v.is_finite() && *v > 0.0).ok_or("ticks is a number of km over 0, or null")?;
            new.ticks = Some(km.clamp(SECTION_TICKS_KM.0, SECTION_TICKS_KM.1));
        }
    }
    Ok(new)
}

/// What is said of a section's `ticks` given past their limits ([`section_params`] holds them).
pub(in crate::cmd::layout) fn held_ticks(p: &Value) -> Option<String> {
    let (lo, hi) = rustgis_map::layout::SECTION_TICKS_KM;
    let km = p.get("ticks").and_then(Value::as_f64).filter(|v| *v > 0.0 && !(lo..=hi).contains(v))?;
    Some(format!("section ticks {km} held to {} ({lo} to {hi} km)", km.clamp(lo, hi)))
}

/// A map frame's section lines with the `"section"` object `v` of a `layout.update` applied, and
/// the one changed (`None` when it is removed).
pub(in crate::cmd::layout) fn sections_updated(
    v: &Value,
    sections: &[Section],
    frame: Option<(&Map, f64)>,
) -> Result<(Vec<Section>, Option<String>), String> {
    let o = v.as_object().ok_or("section is an object: the \"name\" of a section line and what changes of it")?;
    if let Some(k) = o.keys().find(|k| !SECTION_KEYS.contains(&k.as_str())) {
        return Err(format!("section takes no \"{k}\" (it reads {})", SECTION_KEYS.join(", ")));
    }
    let named = section_name(v, "name")?;
    let i = Section::find(sections, &named).ok_or_else(|| format!("the frame has no section line '{named}'"))?;
    let mut out = sections.to_vec();
    if let Some(remove) = v.get("remove").filter(|v| !v.is_null())
        && crate::cmd::bool_value(remove).ok_or("remove must be true or false")?
    {
        if let Some(k) = SECTION_KEYS.iter().find(|k| !matches!(**k, "name" | "remove") && gives(v, k)) {
            return Err(format!("a removed section line takes no \"{k}\""));
        }
        out.remove(i);
        return Ok((out, None));
    }
    let mut base = out.get(i).cloned().ok_or("no such section line")?;
    if gives(v, "newName") {
        base.name = section_name(v, "newName")?;
    }
    let new = section_params(v, base, sections, Some(i), frame)?;
    let name = new.name.clone();
    if let Some(slot) = out.get_mut(i) {
        *slot = new;
    }
    Ok((out, Some(name)))
}

/// Says that section line `name` of frame `frame` of layout `li` isn't drawn, when it isn't, and
/// why. A hidden frame's isn't said: nothing of it is drawn.
pub(in crate::cmd::layout) fn say_section_not_drawn(s: &mut Session, li: usize, frame: u32, name: &str) {
    let Some(l) = s.project.layouts.get(li) else { return };
    let gaps = rustgis_render::layout::sections_not_drawn(l, &s.project.maps);
    let gap = gaps.into_iter().filter(|g| g.frame == frame && g.section == name).map(|g| (g, 1)).collect();
    if let Some(note) = rustgis_render::layout::sections_notice(&gap, 1) {
        s.say_warning(note);
    }
}

/// Keys read by [`outline_style`] (`border` and `barOutline`).
pub(in crate::cmd::layout) const OUTLINE_STYLE_KEYS: &[&str] = &["color", "width"];

/// An outline's colour and width (points, kept within `range`) from `color` and `width` in `p`,
/// each keeping `current`'s when not given.
pub(in crate::cmd::layout) fn outline_style(p: &Value, (c, w): (Rgba, f64), range: (f64, f64)) -> Result<(Rgba, f64), String> {
    let given = |k: &str| p.get(k).is_some_and(|v| !v.is_null());
    let width = match (given("width"), f(p, "width")) {
        (_, Some(v)) => v.clamp(range.0, range.1),
        (true, None) => return Err("width must be a number of points".into()),
        (false, None) => w,
    };
    if given("color") && ps(p, "color").is_none() {
        return Err("color must be #RRGGBB or #RRGGBBAA".into());
    }
    Ok((color(p, "color", c)?, width))
}

/// What a `dash` given for an element that draws no line or outline is told.
pub(in crate::cmd::layout) const ONLY_DASH: &str = "only lines, arrows, sections, rectangles, ellipses and circles take a dash";

/// A line's or an outline's `dash` when given, read as a line layer's stroke reads it
/// (`layer.lineStrokes`): `Some(None)` for solid (`null` or `[]`), `Some(Some(_))` for a pattern,
/// `None` when not given; refused when it isn't one.
pub(in crate::cmd::layout) fn element_dash(p: &Value) -> Result<Option<Option<Dash>>, String> {
    let bad = || {
        format!(
            "dash is a list of 1 to {MAX_DASH_STEPS} lengths in points (dash, gap, …), each 0 to {MAX_DASH_STEP}, not all 0; [] or null for solid"
        )
    };
    match p.get("dash") {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(Value::Array(a)) if a.is_empty() => Ok(Some(None)),
        Some(Value::Array(a)) => {
            let steps: Vec<f32> = a.iter().map(|v| v.as_f64().map(|x| x.clamp(-1e6, 1e6) as f32)).collect::<Option<_>>().ok_or_else(bad)?;
            Dash::new(&steps).map(|d| Some(Some(d))).ok_or_else(bad)
        }
        Some(_) => Err(bad()),
    }
}

/// Rounded corners are a rectangle's, and a picture's cut to a rounded rectangle (#5200): refused
/// elsewhere, as a family is, so a script doesn't take them as applied.
pub(in crate::cmd::layout) const ONLY_RECTANGLE_RADIUS: &str = "only a rectangle or a picture rounds its corners";

/// Colours are refused for the elements that don't draw them, as a family is, so a script doesn't
/// take them as applied: "color" is a text's, a line's, an arrow's, a scale bar's or a shape's
/// outline (a rectangle's or an ellipse's), a legend's, colorbar's, table's or chart's ink (#2257),
/// and, when adding, also an extent indicator's or a grid's.
pub(in crate::cmd::layout) const ONLY_COLOR_ADDED: &str = "only text, lines, arrows, rectangles, ellipses, circles, extent indicators, grids, sections, \
scale bars, legends, colorbars, tables, charts and bivariate keys take a color";
pub(in crate::cmd::layout) const ONLY_COLOR_UPDATED: &str = "only text, lines, arrows, rectangles, ellipses, circles, scale bars, legends, colorbars, tables, charts and bivariate keys take a color";
/// A refusal that names the keys the kind does take (#3393), ahead of the general ones.
pub(in crate::cmd::layout) const NORTH_ARROW_NO_COLOR: &str = "a north arrow takes fill and outline, not color";
pub(in crate::cmd::layout) const SCALE_BAR_NO_OUTLINE: &str = "a scale bar takes color and fill, not outline";
pub(in crate::cmd::layout) const ONLY_FILL: &str =
    "only texts, north arrows, rectangles, ellipses, circles, scale bars and extent indicators take a fill";
pub(in crate::cmd::layout) const ONLY_OUTLINE: &str = "only texts, north arrows, rectangles, ellipses and circles take an outline";

/// Whether `p` gives `k`: `null` is not given.
pub(in crate::cmd::layout) fn gives(p: &Value, k: &str) -> bool {
    p.get(k).is_some_and(|v| !v.is_null())
}

/// Keys read by `layout.addElement` for an extent indicator (#2890).
pub(in crate::cmd::layout) const ADD_EXTENT_INDICATOR_KEYS: &[&str] = &["layout", "kind", "frame", "of", "color", "width", "fill"];

/// Keys read by [`grid_params`] (`layout.update`'s `"grid"` object and `layout.publication`'s).
pub(in crate::cmd::layout) const GRID_OPTION_KEYS: &[&str] = &[
    "type",
    "crs",
    "step",
    "stepY",
    "short",
    "mgrs",
    "color",
    "width",
    "labels",
    "labelSize",
    "style",
    "tickLength",
    "format",
    "hemisphere",
    "edges",
    "labelOrientation",
    "labelPosition",
    "halo",
    "haloColor",
    "haloWidth",
];

/// What `name` ("layout.update border") says of keys in `v` (when it is an object) that aren't in
/// `known`, as [`crate::ignored_keys`] says a command's own unread parameters (#3412).
pub(in crate::cmd::layout) fn nested_ignored_keys(name: &str, v: &Value, known: &[&str]) -> Option<String> {
    let given = v.as_object()?;
    let unknown = given.keys().map(String::as_str).filter(|k| !known.contains(k)).collect();
    crate::ignored_keys(name, unknown, known)
}

/// A map frame's grids after the one at `p`'s `"index"` (the first without one) is changed by
/// `p`'s grid options, added as the next one, or (`off`) removed, the later ones moving up (#4019).
/// Options not given keep that grid's, or the defaults for a new one. With them, the steps a change
/// of that grid's type cleared, for a notice ([`cleared_steps`], #4067).
pub(in crate::cmd::layout) fn grids_changed(
    kind: &ElementKind,
    p: &Value,
    off: bool,
) -> Result<(Vec<Grid>, Option<crate::notice_text::NoticeText>), String> {
    let mut list: Vec<Grid> = kind.grid_list().cloned().collect();
    let mut cleared = None;
    let index = match p.get("index").filter(|v| !v.is_null()) {
        None => 0,
        // Saturates: a plain cast would wrap a huge index into range on wasm32.
        Some(v) => usize::try_from(v.as_u64().ok_or("a grid's \"index\" is a whole number from 0")?).unwrap_or(usize::MAX),
    };
    if index >= rustgis_map::layout::MAX_GRIDS {
        return Err(format!("a frame has at most {} grids", rustgis_map::layout::MAX_GRIDS));
    }
    if off {
        // Past the end there is nothing to remove, whichever place it is.
        if index < list.len() {
            list.remove(index);
        }
    } else if let Some(g) = list.get_mut(index) {
        let changed = grid_params(p, g.clone())?;
        cleared = cleared_steps(p, g, &changed);
        *g = changed;
    } else if index == list.len() {
        list.push(grid_params(p, Grid::default())?);
    } else {
        return Err(format!("this frame's next grid is \"index\" {}", list.len()));
    }
    Ok((list, cleared))
}

/// Keys read by `layout.addElement` for a grid (#2890).
pub(in crate::cmd::layout) const ADD_GRID_KEYS: &[&str] = &[
    "layout",
    "kind",
    "frame",
    "type",
    "crs",
    "step",
    "stepY",
    "short",
    "mgrs",
    "color",
    "width",
    "labels",
    "labelSize",
    "style",
    "tickLength",
    "format",
    "hemisphere",
    "edges",
    "labelOrientation",
    "labelPosition",
    "off",
    "index",
    "halo",
    "haloColor",
    "haloWidth",
];

/// Keys `layout.addElement` takes of any kind though a kind may not read them, so its error does not
/// list them: `name`, which a kind that isn't a section says it ignores (`say_name_ignored`) rather
/// than refuses, and `frame`, which a text, picture, rectangle, ellipse, circle, line or arrow has
/// no frame to read for: it says so (`say_frame_ignored`), as steps recorded when the ribbon sent
/// it with every kind still give it. The ribbon now sends it only to the kinds that read it
/// ([`add_element_reads_frame`]).
const ADD_ACCEPTED_KEYS: &[&str] = &["frame", "name", "anchor"];

/// Whether `layout.addElement` reads a `frame` for an element of `kind`: a north arrow, scale bar,
/// legend, colorbar, table, chart, bivariate key, grid, extent indicator, section or profile
/// does; the others ignore one, and say so.
pub fn add_element_reads_frame(kind: &str) -> bool {
    added_keys(kind).is_none_or(|(_, keys)| keys.contains(&"frame"))
}

/// Keys read by `layout.addElement` for a north arrow (#3074).
const ADD_NORTH_ARROW_KEYS: &[&str] = &[
    "layout",
    "kind",
    "frame",
    "x",
    "y",
    "w",
    "h",
    "background",
    "rotation",
    "style",
    "fill",
    "outline",
    "font",
    "fallback",
    "halo",
    "haloColor",
    "haloWidth",
    "svg",
    "path",
];

/// Keys read by `layout.addElement` for a scale bar (#3074).
const ADD_SCALE_BAR_KEYS: &[&str] = &[
    "layout",
    "kind",
    "frame",
    "x",
    "y",
    "w",
    "h",
    "background",
    "rotation",
    "style",
    "units",
    "divisions",
    "subdivisions",
    "divisionsBeforeZero",
    "labelPosition",
    "unitLabel",
    "unitLabelPosition",
    "fit",
    "divisionValue",
    "decimals",
    "textSize",
    "color",
    "fill",
    "font",
    "fallback",
    "halo",
    "haloColor",
    "haloWidth",
];

/// Keys read by `layout.addElement` for a legend (#3074).
const ADD_LEGEND_KEYS: &[&str] = &[
    "layout",
    "kind",
    "frame",
    "x",
    "y",
    "w",
    "h",
    "background",
    "rotation",
    "title",
    "subtitle",
    "allClasses",
    "hideOther",
    "showNoData",
    "exclude",
    "layerOrder",
    "columnBreaks",
    "oneRow",
    "columns",
    "labels",
    "classLabels",
    "hiddenClasses",
    "headings",
    "classDetails",
    "patches",
    "textSize",
    "fit",
    "showLayerNames",
    "showCounts",
    "sizes",
    "patchWidth",
    "patchHeight",
    "patchShape",
    "linePatch",
    "pointSymbols",
    "pointScale",
    "rowGap",
    "wrapWidth",
    "titleBold",
    "titleColor",
    "titleSizeFactor",
    "layerNameBold",
    "layerNameColor",
    "layerNameSizeFactor",
    "labelBold",
    "labelColor",
    "labelSizeFactor",
    "font",
    "fallback",
    "halo",
    "haloColor",
    "haloWidth",
    "color",
];

/// Keys read by `layout.addElement` for a colorbar (#3074).
const ADD_COLORBAR_KEYS: &[&str] = &[
    "layout",
    "kind",
    "frame",
    "x",
    "y",
    "w",
    "h",
    "background",
    "rotation",
    "layer",
    "title",
    "orientation",
    "ticks",
    "tickSide",
    "reverse",
    "color",
    "textSize",
    "decimals",
];

/// Keys read by `layout.addElement` for a text or a dynamic text (#3074).
const ADD_TEXT_KEYS: &[&str] = &[
    "layout",
    "kind",
    "x",
    "y",
    "w",
    "h",
    "background",
    "text",
    "size",
    "color",
    "bold",
    "italic",
    "align",
    "letterSpacing",
    "font",
    "fallback",
    "rotation",
    "wrap",
    "valign",
    "lineSpacing",
    "case",
    "markup",
    "flowPolygon",
    "literal",
    "halo",
    "haloColor",
    "haloWidth",
    "outline",
    "fill",
    "shadow",
];

/// Keys read by `layout.addElement` for a picture (#3074).
const ADD_PICTURE_KEYS: &[&str] =
    &["layout", "kind", "x", "y", "w", "h", "background", "rotation", "image", "path", "clip", "radius", "shadow"];

/// Keys read by `layout.addElement` for a table (#3074).
const ADD_TABLE_KEYS: &[&str] = &[
    "layout",
    "kind",
    "frame",
    "x",
    "y",
    "w",
    "h",
    "background",
    "rotation",
    "layer",
    "rows",
    "color",
    "fields",
    "textSize",
    "header",
    "sort",
    "descending",
    "selectedOnly",
    "inFrameOnly",
];

/// Keys read by `layout.addElement` for a chart (#3074).
const ADD_CHART_KEYS: &[&str] = &[
    "layout",
    "kind",
    "frame",
    "x",
    "y",
    "w",
    "h",
    "background",
    "rotation",
    "layer",
    "field",
    "color",
    "label",
    "group",
    "statistic",
    "order",
    "bars",
    "other",
    "orientation",
    "values",
    "decimals",
    "title",
    "barColor",
    "labelAlign",
    "classes",
    "stack",
    "mirror",
    "max",
    "hideLabels",
    "barOutline",
    "form",
    "percent",
    "field2",
    "endColors",
    "endNames",
    "min",
];

/// Keys read by `layout.addElement` for a rectangle (#3074).
const ADD_RECTANGLE_KEYS: &[&str] =
    &["layout", "kind", "x", "y", "w", "h", "background", "rotation", "fill", "outline", "color", "width", "radius", "dash", "shadow"];

/// Keys read by `layout.addElement` for an ellipse or a circle (#3074).
const ADD_ELLIPSE_KEYS: &[&str] =
    &["layout", "kind", "x", "y", "w", "h", "background", "rotation", "fill", "outline", "color", "width", "dash", "shadow"];

/// Keys read by `layout.addElement` for a line or an arrow (#3074).
const ADD_LINE_KEYS: &[&str] =
    &["layout", "kind", "x", "y", "w", "h", "background", "color", "width", "dash", "dir", "head", "angle", "length", "points"];

/// What `layout.addElement` calls a kind of element in the error it gives for a key that kind
/// doesn't read, and the keys it reads; `None` for a kind that checks its own keys (a grid, an
/// extent indicator, a section) or isn't one.
fn added_keys(kind: &str) -> Option<(&'static str, &'static [&'static str])> {
    Some(match kind {
        "northArrow" => ("a north arrow", ADD_NORTH_ARROW_KEYS),
        "scaleBar" => ("a scale bar", ADD_SCALE_BAR_KEYS),
        "legend" => ("a legend", ADD_LEGEND_KEYS),
        "colorbar" => ("a colorbar", ADD_COLORBAR_KEYS),
        "bivariate" => ("a bivariate key", ADD_BIVARIATE_KEYS),
        "text" => ("a text", ADD_TEXT_KEYS),
        "dynamicText" => ("a dynamic text", ADD_TEXT_KEYS),
        "picture" => ("a picture", ADD_PICTURE_KEYS),
        "table" => ("a table", ADD_TABLE_KEYS),
        "chart" => ("a chart", ADD_CHART_KEYS),
        "rectangle" => ("a rectangle", ADD_RECTANGLE_KEYS),
        "ellipse" => ("an ellipse", ADD_ELLIPSE_KEYS),
        "circle" => ("a circle", ADD_ELLIPSE_KEYS),
        "line" => ("a line", ADD_LINE_KEYS),
        "arrow" => ("an arrow", ADD_LINE_KEYS),
        _ => return None,
    })
}

/// Refuses any non-null key in `p` that `what` does not read, nor `accepted` (which it takes without
/// listing them), naming it and what `what` reads. A key is shown cut to 40 characters, a control
/// character as `?`, since it is the caller's text.
pub(in crate::cmd::layout) fn only_add_keys(p: &Value, what: &str, allowed: &[&str], accepted: &[&str]) -> Result<(), String> {
    let Some(obj) = p.as_object() else { return Ok(()) };
    let unread = |k: &&String| !obj.get(*k).is_none_or(Value::is_null) && !allowed.contains(&k.as_str()) && !accepted.contains(&k.as_str());
    if let Some(key) = obj.keys().find(unread) {
        let shown: String = key.chars().map(|c| if c.is_control() { '?' } else { c }).collect();
        let shown = if shown.chars().count() > 40 { shown.chars().take(40).chain(['…']).collect() } else { shown };
        return Err(format!("layout.addElement: {what} takes no \"{shown}\" (it reads {})", allowed.join(", ")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use rustgis_map::Rgba;
    use rustgis_map::layout::{CoordFormat, ElementKind, GridEdges, GridKind, GridStyle, Orientation};
    use serde_json::{Value, json};

    use crate::{Project, Session};

    /// `layout.addElement`'s grid keys are `grid_params`'s and its own, so a grid option added to
    /// one list and not the other is caught here.
    #[test]
    fn a_grid_added_reads_the_options_a_grid_updated_reads() {
        let own = ["layout", "kind", "frame", "off", "index"];
        let added: std::collections::BTreeSet<_> = super::ADD_GRID_KEYS.iter().filter(|k| !own.contains(k)).collect();
        let options: std::collections::BTreeSet<_> = super::GRID_OPTION_KEYS.iter().collect();
        assert_eq!(added, options);
    }

    #[test]
    fn a_grid_takes_a_step_across_apart_from_its_step() {
        let (mut s, frame) = layout_session();
        let grid = |s: &Session| {
            let Some(ElementKind::MapFrame { grid: Some(g), .. }) = s.project.layouts[0].element(frame).map(|e| &e.kind) else {
                panic!("expected grid on frame");
            };
            g.clone()
        };
        s.run("layout.addElement", &json!({"layout": 0, "kind": "grid", "frame": frame, "step": 10, "stepY": 5})).unwrap();
        let g = grid(&s);
        assert_eq!((g.step, g.step_y), (10.0, Some(5.0)));
        // Past the limit it is held to it; 0 and null take the first step's again.
        s.run("layout.update", &json!({"layout": 0, "element": frame, "grid": {"stepY": 500}})).unwrap();
        assert_eq!(grid(&s).step_y, Some(90.0));
        s.run("layout.update", &json!({"layout": 0, "element": frame, "grid": {"stepY": 0}})).unwrap();
        assert_eq!(grid(&s).step_y, None);
        s.run("layout.update", &json!({"layout": 0, "element": frame, "grid": {"stepY": 4}})).unwrap();
        s.run("layout.update", &json!({"layout": 0, "element": frame, "grid": {"stepY": null}})).unwrap();
        assert_eq!(grid(&s).step_y, None);
        // A new type of grid starts with no step of its own either way, and MGRS has one.
        s.run("layout.update", &json!({"layout": 0, "element": frame, "grid": {"stepY": 4}})).unwrap();
        s.run("layout.update", &json!({"layout": 0, "element": frame, "grid": {"type": "measured"}})).unwrap();
        assert_eq!((grid(&s).step, grid(&s).step_y), (0.0, None));
        // MGRS turned on over a step across keeps it (not drawn then, back when MGRS is off), and
        // says nothing as nothing is lost; both asked together is refused.
        s.run("layout.update", &json!({"layout": 0, "element": frame, "grid": {"stepY": 4000}})).unwrap();
        let mark = s.notice_mark();
        s.run("layout.update", &json!({"layout": 0, "element": frame, "grid": {"mgrs": true}})).unwrap();
        assert_eq!(grid(&s).step_y, Some(4000.0));
        assert!(s.notices_since(mark).is_empty(), "{:?}", s.notices_since(mark));
        s.run("layout.update", &json!({"layout": 0, "element": frame, "grid": {"mgrs": false}})).unwrap();
        assert_eq!(grid(&s).step_y, Some(4000.0));
        let err = s.run("layout.update", &json!({"layout": 0, "element": frame, "grid": {"mgrs": true, "stepY": 4000}})).unwrap_err();
        assert!(err.contains("one step both ways"), "{err}");
    }

    fn layout_session() -> (Session, u32) {
        let mut s = Session::new(Project::default());
        s.run("layout.new", &json!({"name": "L", "template": "map"})).unwrap();
        let frame = s.project.layouts[0].first_frame().unwrap();
        (s, frame)
    }

    /// A curve's two points the shortest distance apart are kept as that through rounding, can still
    /// be straightened, and refuse a size that does bring them together (#6011).
    #[test]
    fn a_curve_keeps_its_closest_points_at_the_same_size() {
        let (mut s, _) = layout_session();
        s.run("layout.addElement", &json!({"kind": "line", "points": [[0, 0], [0.05, 0]]})).unwrap();
        let e = s.project.layouts[0].elements.last().unwrap();
        let (id, w) = (e.id, e.w);
        s.run("layout.update", &json!({"element": id, "w": w})).unwrap();
        let err = s.run("layout.update", &json!({"element": id, "w": w / 2.0})).unwrap_err();
        assert!(err.contains("same place"), "{err}");
        // Straightening the same curve accepts the same rounding slack as resizing.
        s.run("layout.update", &json!({"element": id, "points": null})).unwrap();
        let e = s.project.layouts[0].element(id).unwrap();
        let ElementKind::Line { points, .. } = &e.kind else { panic!("a line") };
        assert!(points.is_empty());
        assert!((e.w - rustgis_map::layout::MIN_ELEMENT_MM).abs() < 1e-9, "w = {}", e.w);
    }

    /// A curve whose box would start past 5000 mm is refused, as one past -5000 mm is (#6011).
    #[test]
    fn a_curve_starts_within_the_page_limits() {
        for points in [[(5010.0, 0.0), (5020.0, 0.0)], [(0.0, 5010.0), (0.0, 5020.0)]] {
            assert!(super::checked_curve_box(&points).is_err(), "{points:?}");
        }
        assert!(super::checked_curve_box(&[(4990.0, 0.0), (5000.0, 0.0)]).is_ok());
    }

    #[test]
    fn add_element_grid_refuses_unread_parameters_without_mutating() {
        let (mut s, frame) = layout_session();
        let before_layout = s.project.layouts[0].clone();
        let before_undo = s.undo_depth();

        for (key, val) in [
            ("x", json!(10)),
            ("y", json!(10)),
            ("w", json!(50)),
            ("h", json!(50)),
            ("text", json!("hi")),
            ("angle", json!(30)),
            ("divisions", json!(4)),
            ("of", json!(frame)),
            ("bold", json!(true)),
            ("units", json!("meters")),
            ("rows", json!(5)),
        ] {
            let err = s.run("layout.addElement", &json!({"kind": "grid", "step": 20, key: val})).unwrap_err();
            assert!(err.starts_with(&format!("layout.addElement: a grid takes no \"{key}\" (it reads ")), "{key}: {err}");
            assert!(err.contains("layout, kind, frame, type, crs, step"), "{key}: {err}");
            assert_eq!(s.project.layouts[0], before_layout, "{key} mutated layout");
            assert_eq!(s.undo_depth(), before_undo, "{key} pushed an undo step");
        }

        // Exact issue #2890 reproduction payload (BTreeMap checks keys in alphabetical order: "angle" first).
        let err = s
            .run(
                "layout.addElement",
                &json!({"kind": "grid", "step": 20, "x": 10, "y": 10, "w": 50, "h": 50, "text": "hi", "angle": 30, "divisions": 4}),
            )
            .unwrap_err();
        assert!(err.starts_with("layout.addElement: a grid takes no \"angle\" (it reads "), "{err}");
        assert_eq!(s.project.layouts[0], before_layout);
        assert_eq!(s.undo_depth(), before_undo);
    }

    #[test]
    fn add_element_extent_indicator_refuses_unread_parameters_without_mutating() {
        let (mut s, frame) = layout_session();
        let inset = s.run("layout.addFrame", &json!({"x": 150, "y": 150, "w": 40, "h": 40})).unwrap()["element"].as_u64().unwrap() as u32;
        let before_layout = s.project.layouts[0].clone();
        let before_undo = s.undo_depth();

        for (key, val) in [
            ("x", json!(10)),
            ("y", json!(10)),
            ("w", json!(50)),
            ("h", json!(50)),
            ("text", json!("hi")),
            ("step", json!(5)),
            ("bold", json!(true)),
            ("type", json!("measured")),
            ("off", json!(true)),
            ("angle", json!(30)),
            ("divisions", json!(4)),
        ] {
            let err = s.run("layout.addElement", &json!({"kind": "extentIndicator", "frame": inset, "of": frame, key: val})).unwrap_err();
            assert_eq!(
                err,
                format!("layout.addElement: an extent indicator takes no \"{key}\" (it reads layout, kind, frame, of, color, width, fill)"),
                "{key}: {err}"
            );
            assert_eq!(s.project.layouts[0], before_layout, "{key} mutated layout");
            assert_eq!(s.undo_depth(), before_undo, "{key} pushed an undo step");
        }

        // Exact issue #2890 reproduction payload (BTreeMap checks keys in alphabetical order: "bold" first).
        let err = s
            .run(
                "layout.addElement",
                &json!({"kind": "extentIndicator", "frame": inset, "of": frame, "x": 10, "w": 50, "text": "hi", "step": 5, "bold": true}),
            )
            .unwrap_err();
        assert_eq!(err, "layout.addElement: an extent indicator takes no \"bold\" (it reads layout, kind, frame, of, color, width, fill)");
        assert_eq!(s.project.layouts[0], before_layout);
        assert_eq!(s.undo_depth(), before_undo);
    }

    #[test]
    fn add_element_grid_and_extent_indicator_allow_null_unread_keys_and_all_valid_keys_silently() {
        let (mut s, frame) = layout_session();
        let inset = s.run("layout.addFrame", &json!({"x": 150, "y": 150, "w": 40, "h": 40})).unwrap()["element"].as_u64().unwrap() as u32;

        // Explicit null values for unread keys count as not given and emit no notice.
        let mark = s.notice_mark();
        s.run(
            "layout.addElement",
            &json!({"kind": "grid", "step": 20, "x": null, "y": null, "w": null, "h": null, "text": null, "angle": null, "divisions": null, "of": null}),
        )
        .unwrap();
        s.run(
            "layout.addElement",
            &json!({"kind": "extentIndicator", "frame": inset, "of": frame, "x": null, "w": null, "text": null, "step": null, "bold": null}),
        )
        .unwrap();
        assert!(s.notices_since(mark).is_empty(), "{:?}", s.notices_since(mark));

        // Clean calls covering every allowed key for grid (graticule + measured/MGRS + off) and extentIndicator.
        let mark = s.notice_mark();
        s.run(
            "layout.addElement",
            &json!({
                "layout": 0,
                "kind": "grid",
                "frame": frame,
                "type": "graticule",
                "step": 10,
                "color": "#334455",
                "width": 1.0,
                "labels": true,
                "labelSize": 10,
                "style": "linesAndTicks",
                "tickLength": 2.5,
                "format": "dms",
                "hemisphere": true,
                "edges": ["top", "bottom", "left", "right"],
                "labelOrientation": "vertical",
                "off": false
            }),
        )
        .unwrap();
        assert!(s.notices_since(mark).is_empty(), "{:?}", s.notices_since(mark));
        let Some(ElementKind::MapFrame { grid: Some(g), .. }) = s.project.layouts[0].element(frame).map(|e| &e.kind) else {
            panic!("expected grid on frame");
        };
        assert_eq!(g.kind, GridKind::Graticule);
        assert_eq!(g.step, 10.0);
        assert_eq!(g.color, Rgba::rgb(0x33, 0x44, 0x55));
        assert_eq!(g.width, 1.0);
        assert!(g.labels);
        assert_eq!(g.label_size, 10.0);
        assert_eq!(g.style, GridStyle::LinesAndTicks);
        assert_eq!(g.tick_length, 2.5);
        assert_eq!(g.format, CoordFormat::Dms);
        assert!(g.hemisphere);
        assert_eq!(g.edges, GridEdges { top: true, bottom: true, left: true, right: true });
        assert_eq!(g.label_orientation, Orientation::Vertical);

        let mark = s.notice_mark();
        s.run(
            "layout.addElement",
            &json!({
                "layout": "L",
                "kind": "grid",
                "frame": frame,
                "type": "measured",
                "crs": "EPSG:32632",
                "step": 1000,
                "short": true,
                "mgrs": true
            }),
        )
        .unwrap();
        assert!(s.notices_since(mark).is_empty(), "{:?}", s.notices_since(mark));
        let Some(ElementKind::MapFrame { grid: Some(g), .. }) = s.project.layouts[0].element(frame).map(|e| &e.kind) else {
            panic!("expected measured grid on frame");
        };
        assert_eq!(g.kind, GridKind::Measured);
        assert_eq!(g.crs.as_deref(), Some("EPSG:32632"));
        assert_eq!(g.step, 1000.0);
        assert!(g.short);
        assert!(g.mgrs);

        let mark = s.notice_mark();
        s.run("layout.addElement", &json!({"layout": 0, "kind": "grid", "frame": frame, "off": true})).unwrap();
        assert!(s.notices_since(mark).is_empty(), "{:?}", s.notices_since(mark));
        assert!(matches!(s.project.layouts[0].element(frame).map(|e| &e.kind), Some(ElementKind::MapFrame { grid: None, .. })));

        let mark = s.notice_mark();
        s.run(
            "layout.addElement",
            &json!({"layout": 0, "kind": "extentIndicator", "frame": inset, "of": frame, "color": "#1F4E9A", "width": 1.5}),
        )
        .unwrap();
        assert!(s.notices_since(mark).is_empty(), "{:?}", s.notices_since(mark));
        assert!(matches!(
            s.project.layouts[0].element(inset).map(|e| &e.kind),
            Some(ElementKind::MapFrame { extent_of: Some(of), extent_color, extent_width, .. })
                if *of == frame && *extent_color == Rgba::rgb(0x1F, 0x4E, 0x9A) && *extent_width == 1.5
        ));

        // Earlier kind-specific checks keep their existing messages, including intentional null refusals.
        assert_eq!(s.run("layout.addElement", &json!({"kind": "grid", "fill": "#FFFFFF"})).unwrap_err(), super::ONLY_FILL);
        assert_eq!(
            s.run("layout.addElement", &json!({"kind": "extentIndicator", "frame": inset, "of": frame, "outline": "#FFFFFF"})).unwrap_err(),
            super::ONLY_OUTLINE
        );
        assert_eq!(
            s.run("layout.addElement", &json!({"kind": "grid", "background": {"fill": "#FFFFFF"}})).unwrap_err(),
            super::NO_OVERLAY_BACKGROUND
        );
        assert_eq!(
            s.run("layout.addElement", &json!({"kind": "extentIndicator", "frame": inset, "of": frame, "background": {"fill": "#FFFFFF"}}))
                .unwrap_err(),
            super::NO_OVERLAY_BACKGROUND
        );
        assert_eq!(s.run("layout.addElement", &json!({"kind": "grid", "dash": Value::Null})).unwrap_err(), super::ONLY_DASH);
        assert_eq!(
            s.run("layout.addElement", &json!({"kind": "grid", "unitLabel": Value::Null})).unwrap_err(),
            super::ONLY_SCALE_BAR_DETAILS
        );
    }

    /// A layout on the sample's map (it has the layers a table and a chart name), and its frame.
    fn sample_layout() -> (Session, u32) {
        let mut s = Session::new(crate::sample::world_project());
        // Classes of two variables, which a bivariate key needs.
        let two = "case when pop_est < 5000000 then '1' else '2' end || '-' || case when name < 'K' then '1' else '2' end";
        s.run("layer.symbology", &json!({"layer": "Countries", "type": "unique", "expression": two})).unwrap();
        s.run("layout.new", &json!({"name": "L", "template": "map"})).unwrap();
        let frame = s.project.layouts[0].first_frame().unwrap();
        (s, frame)
    }

    /// Each kind `layout.addElement` checks the keys of in `added_keys`, with what it must be given
    /// to be added and what its error calls it.
    fn added_kinds() -> Vec<(&'static str, Value, &'static str)> {
        vec![
            ("northArrow", json!({}), "a north arrow"),
            ("scaleBar", json!({}), "a scale bar"),
            ("legend", json!({}), "a legend"),
            ("colorbar", json!({}), "a colorbar"),
            ("bivariate", json!({}), "a bivariate key"),
            ("text", json!({"text": "a"}), "a text"),
            ("dynamicText", json!({}), "a dynamic text"),
            ("picture", json!({"image": PNG}), "a picture"),
            ("table", json!({"layer": "Countries"}), "a table"),
            ("chart", json!({"layer": "Countries", "field": "pop_est"}), "a chart"),
            ("rectangle", json!({}), "a rectangle"),
            ("ellipse", json!({}), "an ellipse"),
            ("circle", json!({}), "a circle"),
            ("line", json!({}), "a line"),
            ("arrow", json!({}), "an arrow"),
        ]
    }

    /// A 1 x 1 PNG.
    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

    #[test]
    fn add_element_other_kinds_refuse_unread_parameters_without_mutating() {
        let (mut s, _frame) = sample_layout();
        let before_layout = s.project.layouts[0].clone();
        let before_undo = s.undo_depth();

        // One key per call: the keys are checked in alphabetical order, so several would hide which one is told.
        let unread: [(&str, &[(&str, Value)]); 15] = [
            ("northArrow", &[("bold", json!(true)), ("step", json!(5)), ("text", json!("hi"))]),
            ("scaleBar", &[("bold", json!(true)), ("step", json!(5)), ("text", json!("hi"))]),
            ("legend", &[("step", json!(5)), ("type", json!("measured")), ("bold", json!(true))]),
            ("colorbar", &[("text", json!("hi")), ("bold", json!(true)), ("step", json!(5))]),
            ("bivariate", &[("text", json!("hi")), ("bold", json!(true)), ("step", json!(5))]),
            ("text", &[("step", json!(5)), ("divisions", json!(4)), ("ticks", json!(3)), ("angle", json!(20)), ("head", json!("end"))]),
            ("dynamicText", &[("step", json!(5)), ("layer", json!("Countries"))]),
            ("picture", &[("bold", json!(true)), ("step", json!(5))]),
            ("table", &[("ticks", json!(3)), ("text", json!("hi")), ("bold", json!(true))]),
            ("chart", &[("rows", json!(5)), ("text", json!("hi")), ("bold", json!(true))]),
            (
                "rectangle",
                &[("text", json!("hi")), ("angle", json!(30)), ("divisions", json!(4)), ("step", json!(5)), ("units", json!("miles"))],
            ),
            ("ellipse", &[("dir", json!("falling")), ("length", json!(5)), ("text", json!("hi"))]),
            ("circle", &[("angle", json!(30)), ("image", json!(PNG))]),
            ("line", &[("text", json!("hi")), ("step", json!(5)), ("bold", json!(true))]),
            ("arrow", &[("divisions", json!(4)), ("units", json!("miles"))]),
        ];
        let kinds = added_kinds();
        for (kind, keys) in unread {
            let (_, base, what) = kinds.iter().find(|(k, _, _)| *k == kind).unwrap();
            for (key, val) in keys {
                let mut p = base.clone();
                p["kind"] = json!(kind);
                p[*key] = val.clone();
                let err = s.run("layout.addElement", &p).unwrap_err();
                // Only a kind with a frame to read lists `frame`; none lists `name`, which is only ignored.
                let frame = if matches!(kind, "northArrow" | "scaleBar" | "legend" | "colorbar" | "bivariate" | "table" | "chart") {
                    "frame, "
                } else {
                    ""
                };
                let told = format!("layout.addElement: {what} takes no \"{key}\" (it reads layout, kind, {frame}x, y, w, h, background, ");
                assert!(err.starts_with(&told), "{kind} {key}: {err}");
                assert_eq!(s.project.layouts[0], before_layout, "{kind} {key} mutated layout");
                assert_eq!(s.undo_depth(), before_undo, "{kind} {key} pushed an undo step");
            }
        }

        // The words of the issue's first example, in full.
        let err = s.run("layout.addElement", &json!({"kind": "northArrow", "bold": true})).unwrap_err();
        assert_eq!(
            err,
            "layout.addElement: a north arrow takes no \"bold\" (it reads layout, kind, frame, x, y, w, h, background, rotation, style, fill, outline, font, fallback, halo, haloColor, haloWidth, svg, path)"
        );

        let err = s.run("layout.addElement", &json!({"kind": "rectangle", "angle": 30})).unwrap_err();
        assert_eq!(
            err,
            "layout.addElement: a rectangle takes no \"angle\" (it reads layout, kind, x, y, w, h, background, rotation, fill, outline, color, width, radius, dash, shadow)"
        );

        // A picture's file is not read for a call that is refused anyway.
        let err = s.run("layout.addElement", &json!({"kind": "picture", "path": "/nonexistent/3074.png", "bold": true})).unwrap_err();
        assert!(err.starts_with("layout.addElement: a picture takes no \"bold\""), "{err}");
        assert_eq!(s.project.layouts[0], before_layout);
        assert_eq!(s.undo_depth(), before_undo);
    }

    #[test]
    fn add_element_other_kinds_read_every_listed_key_and_ignore_null_unread_ones() {
        let (mut s, frame) = sample_layout();
        let said = |s: &Session, mark: u64| -> Vec<String> {
            s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("takes no") || t.contains("ignores")).collect()
        };

        // What the ribbon sends with every kind.
        for (kind, base, _) in added_kinds() {
            let mut p = base;
            p["kind"] = json!(kind);
            p["layout"] = json!(0);
            if super::add_element_reads_frame(kind) {
                p["frame"] = json!(frame);
            }
            s.run("layout.addElement", &p).unwrap_or_else(|e| panic!("{kind}: {e}"));
        }

        // A frame given a kind that has none to read it for (as steps recorded from the ribbon
        // give it) is taken and said to be ignored; one given a kind that reads it says nothing.
        for (kind, base, _) in added_kinds() {
            let mut p = base;
            p["kind"] = json!(kind);
            p["frame"] = json!(frame);
            let mark = s.notice_mark();
            s.run("layout.addElement", &p).unwrap_or_else(|e| panic!("{kind}: {e}"));
            let ignored = s.notices_since(mark).iter().any(|n| n.text.contains("ignores \"frame\""));
            assert_eq!(ignored, !super::add_element_reads_frame(kind), "{kind}");
        }
        for kind in
            ["northArrow", "scaleBar", "legend", "colorbar", "bivariate", "table", "chart", "grid", "extentIndicator", "section", "profile"]
        {
            assert!(super::add_element_reads_frame(kind), "{kind}");
        }
        for kind in ["text", "dynamicText", "picture", "rectangle", "ellipse", "circle", "line", "arrow"] {
            assert!(!super::add_element_reads_frame(kind), "{kind}");
        }

        // Null counts as not given.
        for (kind, base, _) in added_kinds() {
            let mut p = base;
            p["kind"] = json!(kind);
            for key in ["bold", "step", "of", "ticks", "angle", "divisions"] {
                if p.get(key).is_none() && !super::added_keys(kind).is_some_and(|(_, keys)| keys.contains(&key)) {
                    p[key] = Value::Null;
                }
            }
            let mark = s.notice_mark();
            s.run("layout.addElement", &p).unwrap_or_else(|e| panic!("{kind}: {e}"));
            assert!(said(&s, mark).is_empty(), "{kind}: {:?}", said(&s, mark));
        }

        // Every key a kind reads, each given a value it takes.
        let calls = [
            json!({"kind": "northArrow", "layout": 0, "frame": frame, "x": 10, "y": 10, "w": 15, "h": 20, "style": "compass", "fill": "#112233", "outline": "#445566", "font": "sans", "fallback": null, "background": {"fill": "#FFFFFF"}}),
            json!({"kind": "scaleBar", "frame": frame, "x": 10, "y": 10, "w": 60, "h": 12, "style": "stepped", "units": "miles", "divisions": 3, "subdivisions": 2, "divisionsBeforeZero": 1, "labelPosition": "below", "unitLabel": "mi", "unitLabelPosition": "afterBar", "fit": "adjustWidth", "decimals": 1, "textSize": 9, "color": "#112233", "fill": "#FFFFFF", "font": "sans", "fallback": null}),
            json!({"kind": "legend", "frame": frame, "title": "T", "allClasses": true, "hideOther": true, "showNoData": true, "exclude": [], "layerOrder": [], "columns": 2, "labels": {}, "textSize": 8, "fit": "adjustSize", "showLayerNames": false, "showCounts": true, "sizes": "nested", "patchWidth": 20, "patchHeight": 12, "patchShape": "circle", "linePatch": "straight", "pointSymbols": "text", "pointScale": 2, "rowGap": 1.5, "wrapWidth": 30, "titleBold": false, "titleColor": "#112233", "layerNameBold": true, "layerNameColor": "#112233", "labelBold": true, "labelColor": "#112233", "titleSizeFactor": 2, "layerNameSizeFactor": 1.5, "labelSizeFactor": 0.5, "color": "#112233"}),
            json!({"kind": "bivariate", "frame": frame, "x": 10, "y": 10, "w": 40, "h": 40, "layer": "Countries", "xTitle": "X", "yTitle": "Y", "xClasses": [2, 1], "yClasses": ["1", "2"], "shares": true, "color": "#112233", "textSize": 9, "rotation": 15, "background": {"fill": "#FFFFFF"}}),
            json!({"kind": "colorbar", "frame": frame, "title": "T", "orientation": "vertical", "ticks": 3, "tickSide": "left", "reverse": true, "color": "#112233"}),
            json!({"kind": "text", "text": "A", "size": 14, "color": "#112233", "bold": true, "italic": true, "align": "center", "letterSpacing": 1, "font": "Some Family", "fallback": "serif", "rotation": 90, "wrap": true, "valign": "middle", "markup": true, "literal": true, "lineSpacing": 1.5, "case": "upper", "name": "ignored"}),
            json!({"kind": "dynamicText", "text": "{map}", "size": 10}),
            json!({"kind": "picture", "image": PNG, "x": 10, "y": 10, "w": 20, "h": 20}),
            json!({"kind": "table", "frame": frame, "layer": "Countries", "rows": 5, "color": "#112233"}),
            json!({"kind": "chart", "frame": frame, "layer": "Countries", "field": "pop_est", "color": "#112233", "form": "bars", "label": "name", "group": "continent", "statistic": "sum", "order": "ascending", "bars": 5, "other": true, "orientation": "vertical", "values": true, "decimals": 1, "title": "T", "barColor": "#445566", "labelAlign": "right", "classes": false, "mirror": true, "max": 1e9, "hideLabels": true, "barOutline": {"width": 1}}),
            json!({"kind": "rectangle", "x": 10, "y": 10, "w": 30, "h": 20, "fill": "#112233", "outline": "#445566", "width": 2, "radius": 3, "dash": [4, 2]}),
            json!({"kind": "ellipse", "x": 10, "y": 10, "w": 30, "h": 20, "fill": "#112233", "color": "#445566", "width": 2, "dash": [4, 2]}),
            json!({"kind": "circle", "x": 10, "y": 10, "fill": "#112233", "outline": "#445566", "width": 2}),
            json!({"kind": "line", "x": 10, "y": 10, "w": 30, "h": 20, "color": "#112233", "width": 2, "dash": [4, 2], "dir": "falling", "head": "both"}),
            json!({"kind": "arrow", "angle": 30, "length": 40, "color": "#112233", "width": 2, "head": "start"}),
        ];
        for p in calls {
            let kind = p["kind"].as_str().unwrap_or_default().to_string();
            let mark = s.notice_mark();
            s.run("layout.addElement", &p).unwrap_or_else(|e| panic!("{kind}: {e}"));
            let says: Vec<String> = said(&s, mark).into_iter().filter(|t| !t.contains("\"name\"")).collect();
            assert!(says.is_empty(), "{kind}: {says:?}");
        }

        // What was refused already keeps its words, and a name is still said to be ignored.
        assert_eq!(
            s.run("layout.addElement", &json!({"kind": "northArrow", "showLayerNames": false})).unwrap_err(),
            super::ONLY_LEGEND_NAMES
        );
        assert_eq!(s.run("layout.addElement", &json!({"kind": "text", "fit": "manual"})).unwrap_err(), super::ONLY_FIT);
        assert_eq!(s.run("layout.addElement", &json!({"kind": "ellipse", "radius": 4})).unwrap_err(), super::ONLY_RECTANGLE_RADIUS);
        let mark = s.notice_mark();
        s.run("layout.addElement", &json!({"kind": "rectangle", "name": "x"})).unwrap();
        assert!(s.notices_since(mark).iter().any(|n| n.text.contains("ignores \"name\"")));
    }

    #[test]
    fn add_element_unread_key_is_shown_cut_and_without_control_characters() {
        let (mut s, _frame) = layout_session();
        let before_layout = s.project.layouts[0].clone();
        // The caller's key is echoed: 40 characters, a control character as `?`, the rest left out.
        let key = format!("\u{1b}[31m{}", "x".repeat(5000));
        let shown = format!("?[31m{}…", "x".repeat(35));
        for kind in ["northArrow", "grid", "extentIndicator"] {
            let mut p = json!({"kind": kind});
            p[&key] = json!(1);
            let err = s.run("layout.addElement", &p).unwrap_err();
            assert!(err.starts_with("layout.addElement: ") && err.contains(&format!(" takes no \"{shown}\" (it reads ")), "{kind}: {err}");
            assert!(!err.chars().any(char::is_control) && err.chars().count() < 600, "{kind}: {err}");
        }
        assert_eq!(s.project.layouts[0], before_layout);
    }

    #[test]
    fn nested_object_unknown_keys_are_said_and_clean_ones_say_nothing() {
        let (mut s, frame) = sample_layout();
        let inset = s.run("layout.addFrame", &json!({"x": 10, "y": 10, "w": 60, "h": 40})).unwrap()["element"].as_u64().unwrap() as u32;
        s.run("layout.addElement", &json!({"kind": "extentIndicator", "frame": inset, "of": frame})).unwrap();

        let ignores = |s: &Session, mark: u64| -> Vec<String> {
            s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains(" ignores ")).collect()
        };

        // extentIndicator: unknown keys warn; valid keys emit nothing; failing calls emit nothing.
        let mark = s.notice_mark();
        s.run("layout.update", &json!({"element": inset, "extentIndicator": {"widht": 5}})).unwrap();
        assert_eq!(ignores(&s, mark), ["layout.update extentIndicator ignores 'widht' (it reads of, color, width, fill, remove)"]);

        let mark = s.notice_mark();
        s.run("layout.update", &json!({"element": inset, "extentIndicator": {"of": frame, "remvoe": true}})).unwrap();
        assert_eq!(ignores(&s, mark), ["layout.update extentIndicator ignores 'remvoe' (it reads of, color, width, fill, remove)"]);
        assert_eq!(s.project.layouts[0].element(inset).unwrap().kind.extent_indicators().len(), 1);

        let mark = s.notice_mark();
        s.run(
            "layout.update",
            &json!({"element": inset, "extentIndicator": {"of": frame, "color": "#112233", "width": 2.0, "remove": false}}),
        )
        .unwrap();
        assert!(ignores(&s, mark).is_empty());

        let mark = s.notice_mark();
        assert!(s.run("layout.update", &json!({"element": inset, "extentIndicator": {"of": 999, "remvoe": true}})).is_err());
        assert!(ignores(&s, mark).is_empty());

        // border: unknown keys warn; clean keys emit nothing.
        let mark = s.notice_mark();
        s.run("layout.update", &json!({"element": frame, "border": {"widht": 2}})).unwrap();
        assert_eq!(ignores(&s, mark), ["layout.update border ignores 'widht' (it reads color, width)"]);

        let mark = s.notice_mark();
        s.run("layout.update", &json!({"element": frame, "border": {"color": "#112233", "width": 1.0}})).unwrap();
        assert!(ignores(&s, mark).is_empty());

        // grid: unknown keys warn; clean keys emit nothing.
        let mark = s.notice_mark();
        s.run("layout.update", &json!({"element": frame, "grid": {"stpe": 5}})).unwrap();
        assert_eq!(
            ignores(&s, mark),
            [
                "layout.update grid ignores 'stpe' (it reads type, crs, step, stepY, short, mgrs, color, width, labels, labelSize, style, tickLength, format, hemisphere, edges, labelOrientation, labelPosition, halo, haloColor, haloWidth, index)"
            ]
        );

        let mark = s.notice_mark();
        s.run(
            "layout.update",
            &json!({
                "element": frame,
                "grid": {
                    "type": "graticule",
                    "step": 10,
                    "color": "#222222",
                    "width": 0.5,
                    "labels": true,
                    "labelSize": 8,
                    "style": "lines",
                    "tickLength": 2,
                    "format": "decimal",
                    "hemisphere": true,
                    "edges": ["bottom", "left"],
                    "labelOrientation": "horizontal"
                }
            }),
        )
        .unwrap();
        assert!(ignores(&s, mark).is_empty());

        // barOutline in layout.addElement and layout.update.
        let mark = s.notice_mark();
        let chart = s
            .run(
                "layout.addElement",
                &json!({"kind": "chart", "frame": frame, "layer": "Countries", "field": "pop_est", "barOutline": {"widht": 1}}),
            )
            .unwrap()["element"]
            .as_u64()
            .unwrap() as u32;
        assert_eq!(ignores(&s, mark), ["layout.addElement barOutline ignores 'widht' (it reads color, width)"]);

        let mark = s.notice_mark();
        s.run("layout.update", &json!({"element": chart, "barOutline": {"colr": "#000000"}})).unwrap();
        assert_eq!(ignores(&s, mark), ["layout.update barOutline ignores 'colr' (it reads color, width)"]);

        let mark = s.notice_mark();
        s.run("layout.update", &json!({"element": chart, "barOutline": {"color": "#000000", "width": 1}})).unwrap();
        assert!(ignores(&s, mark).is_empty());

        // panels[i] in layout.publication.
        let mark = s.notice_mark();
        s.run("layout.publication", &json!({"style": "mosaic", "panels": [{"extent": [0, 0, 10, 10], "lable": "A"}]})).unwrap();
        assert_eq!(ignores(&s, mark), ["layout.publication panels[0] ignores 'lable' (it reads extent, bookmark, label, scale)"]);

        let mark = s.notice_mark();
        s.run("layout.publication", &json!({"style": "mosaic", "panels": [{"extent": [0, 0, 10, 10], "label": "A", "scale": 10_000_000}]}))
            .unwrap();
        assert!(ignores(&s, mark).is_empty());

        // Many or control-character keys stay bounded and sanitized.
        let mut junk = serde_json::Map::new();
        for i in 0..200 {
            junk.insert(format!("{i:03}\u{1b}[31m{}", "k".repeat(200)), Value::Null);
        }
        let mark = s.notice_mark();
        s.run("layout.update", &json!({"element": frame, "border": Value::Object(junk)})).unwrap();
        let got = ignores(&s, mark);
        assert_eq!(got.len(), 1);
        assert!(got[0].len() < 500 && got[0].contains("195 more") && !got[0].chars().any(char::is_control), "{got:?}");
    }
}
