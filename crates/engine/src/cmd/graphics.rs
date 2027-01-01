//! Home › Add (Add Graphics Layer) and Edit › Graphics: shapes, text and pictures drawn on the
//! map in graphics layers.

use base64::Engine;
use rustgis_data::{Geometry, Value as Attr};
use rustgis_geom::{Coord, lonlat_to_merc, merc_to_lonlat};
use rustgis_map::layout::TextAlign;
use rustgis_map::{Rgba, graphics};
use serde_json::{Value, json};

use super::{b, f, ps, uint};
use crate::{CmdResult, CommandSpec as C, Session};

/// Largest picture accepted (16 MiB).
const MAX_PICTURE: usize = 16 << 20;
/// Most vertices in one graphic.
const MAX_POINTS: usize = 100_000;

/// Keeps in-memory graphics available without file access; explicit picture paths add that reach.
pub fn commands() -> Vec<C> {
    vec![
        C::new("graphics.newLayer", "Add Graphics Layer", "Home › Add", |s, p| {
            let name = ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).unwrap_or("Graphics");
            let name = super::within("name", "a layer's name", name, 200)?;
            let id = new_layer(s, &name);
            Ok(json!({"layer": id}))
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .params(r#"{"name"?: string}"#),
        C::new("graphics.add", "Add Graphic", "Edit › Graphics", add).roles(&[]).effects(crate::policy::Effects::NONE).params(
            r##"{"shape": "point"|"text"|"line"|"curve"|"freehand"|"polygon"|"lasso"|"rectangle"|"circle"|"ellipse"|"picture", "points": [[lon, lat], …] (rectangle, ellipse, picture: two corners; circle: centre and a point on the edge), "layer"?: graphics layer, "text"?: string (dynamic tokens: {map} {scale} {timeStart} {timeEnd} {timeExtent} {date} {time} {crs} {layers} {center}), "fill"?: "#RRGGBBAA", "outline"?: "#RRGGBBAA", "width"?: points (1/96 inch), "size"?: points (1/96 inch), "fontSize"?: number, "bold"?: bool, "italic"?: bool, "align"?: "left"|"center"|"right" (a text's lines in their block, which stays centred on its point), "letterSpacing"?: points, -5 to 50, "image"?: base64 PNG/JPEG, "path"?: picture file, "frame"?: "mercator" (default: a rectangle a box of longitudes and latitudes, a circle, ellipse or curve round in Web Mercator)|"view" (built in the map's own coordinates as the view faces, as a drag on the map previews it; a picture stays a box of longitudes and latitudes)}"##,
        ),
        C::new("graphics.style", "Graphic Style", "Edit › Graphics", style).roles(&[]).effects(crate::policy::Effects::NONE)
            .when(super::need_selection)
            .params(r##"{"fill"?: "#RRGGBBAA", "outline"?: "#RRGGBBAA", "width"?: points (1/96 inch), "size"?: points (1/96 inch), "fontSize"?: number, "bold"?: bool, "italic"?: bool, "align"?: "left"|"center"|"right", "letterSpacing"?: points, -5 to 50, "text"?: string}"##),
        C::new("graphics.edit", "Edit Graphic", "Edit › Graphics", edit).roles(&[]).effects(crate::policy::Effects::NONE).params(
            r##"{"layer": graphics layer, "row": number, "points"?: [[lon, lat]] (a point or a text: where it sits), "move"?: {"from": [lon, lat], "to": [lon, lat]} (any graphic: every point goes by what the map shows between the two places, as when it is dragged; on the globe and a regional or polar view, longitudes more than half a turn apart are read the short way round; not with points), "text"?: string, "fontSize"?: number, "bold"?: bool, "italic"?: bool, "align"?: "left"|"center"|"right", "letterSpacing"?: points, -5 to 50, "fill"?: "#RRGGBBAA", "outline"?: "#RRGGBBAA", "width"?: points (1/96 inch), "size"?: points (1/96 inch)}"##,
        ),
        C::new("graphics.keepTool", "Keep the last tool active", "Edit › Graphics", |s, p| {
            s.keep_tool = b(p, "on").unwrap_or(!s.keep_tool);
            Ok(json!({"keepTool": s.keep_tool}))
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .view()
        .params(r#"{"on"?: bool}"#),
    ]
}

/// Adds a graphics layer with a unique name and makes it active. The suffix that tells it apart
/// fits within the name's 200 characters: the name given gives way to it, and that is said.
fn new_layer(s: &mut Session, name: &str) -> u32 {
    let base: String = name.chars().take(200).collect();
    let mut name = base.clone();
    let mut i = 1;
    while s.map().layer_by_name(&name).is_some() {
        i += 1;
        let suffix = format!(" ({i})");
        name = base.chars().take(200 - suffix.chars().count()).chain(suffix.chars()).collect();
    }
    let kept = name.chars().count() - if i > 1 { format!(" ({i})").chars().count() } else { 0 };
    if kept < base.chars().count() {
        s.notify(
            format!("Add Graphics Layer: a layer has that name already, so the name given is cut to {kept} characters to fit \" ({i})\""),
            false,
        );
    }
    let id = s.map_mut().add_graphics(&name);
    s.active_layer = Some(id);
    id
}

/// The graphics layer to draw in: the one named, the active one, the first one, or a new one.
fn target(s: &mut Session, p: &Value) -> Result<u32, String> {
    if p.get("layer").is_some() {
        let id = s.layer_id(p)?;
        return if s.map().layer(id).is_some_and(|l| l.graphics) { Ok(id) } else { Err("that isn't a graphics layer".into()) };
    }
    let map = s.map();
    let found = s
        .active_layer
        .filter(|id| map.layer(*id).is_some_and(|l| l.graphics))
        .or_else(|| map.layers.iter().find(|l| l.graphics).map(|l| l.id));
    Ok(match found {
        Some(id) => id,
        None => new_layer(s, "Graphics"),
    })
}

impl Plane {
    /// The latitude a graphic's points are kept within: 85° in Web Mercator (the default plane,
    /// or a view of a Web Mercator map), where a pole is infinitely far; 90° in a view of a map
    /// in another projection, which may show a pole.
    fn lat_max(&self) -> f64 {
        if matches!(self, Plane::View { flat: rustgis_map::projection::Flat::Custom(_), .. }) { 90.0 } else { 85.0 }
    }

    /// `pts` kept within [`Plane::lat_max`], and how many were moved to it.
    fn clamped(&self, pts: impl IntoIterator<Item = Coord>) -> (Vec<Coord>, usize) {
        let m = self.lat_max();
        let mut moved = 0;
        let pts = pts
            .into_iter()
            .map(|c| {
                let y = c.y.clamp(-m, m);
                moved += usize::from(y != c.y);
                Coord::new(c.x, y)
            })
            .collect();
        (pts, moved)
    }
}

/// The points given, in longitude/latitude, kept within `plane`'s latitude
/// ([`Plane::clamped`]), and how many were moved to it.
fn points(p: &Value, plane: &Plane) -> Result<(Vec<Coord>, usize), String> {
    let arr = p.get("points").and_then(Value::as_array).ok_or("points is required")?;
    if arr.len() > MAX_POINTS {
        return Err(format!("a graphic takes at most {MAX_POINTS} points"));
    }
    let given = arr
        .iter()
        .map(|v| {
            let x = v.get(0).and_then(Value::as_f64).filter(|x| x.is_finite() && x.abs() <= 540.0);
            let y = v.get(1).and_then(Value::as_f64).filter(|y| y.is_finite() && y.abs() <= 90.0);
            match (x, y) {
                (Some(x), Some(y)) => Ok(Coord::new(x, y)),
                _ => Err("each point is [lon, lat]".to_string()),
            }
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(plane.clamped(given))
}

/// Says that `n` points of a graphic (those given, or of the ring or curve built through them)
/// were placed at ±85°: built in Web Mercator (the default plane), which can't show a pole, or on a
/// view of a map that stops there ([`Plane::lat_max`]).
fn say_clamped(s: &mut Session, n: usize, plane: &Plane) {
    if n == 0 {
        return;
    }
    let why = match plane {
        Plane::Mercator => {
            "built in Web Mercator, which can't show a pole (\"frame\": \"view\" keeps them where given on a map that shows one)"
        }
        Plane::View { .. } => "built on the map's view, which stops there",
    };
    let m = plane.lat_max();
    s.notify(format!("{n} point(s) of the graphic beyond ±{m}° latitude were placed at ±{m}°: {why}"), false);
}

fn need(pts: &[Coord], n: usize, shape: &str) -> Result<(), String> {
    if pts.len() < n { Err(format!("a {shape} needs at least {n} points")) } else { Ok(()) }
}

/// The first and last points (two corners, or a centre and an edge point).
fn ends(pts: &[Coord], shape: &str) -> Result<(Coord, Coord), String> {
    need(pts, 2, shape)?;
    match (pts.first(), pts.last()) {
        (Some(a), Some(b)) => Ok((*a, *b)),
        _ => Err(format!("a {shape} needs at least 2 points")),
    }
}

fn ring(mut pts: Vec<Coord>) -> Vec<Coord> {
    if let Some(first) = pts.first().copied() {
        pts.push(first);
    }
    pts
}

/// The plane a graphic's rectangle, circle, ellipse or curve is built in. Web Mercator facing
/// north is what a command builds in unless told otherwise, as every release did; the view's
/// (`"frame": "view"`) is the map's own coordinates turned to the camera's bearing, the plane a
/// shape dragged on the map is previewed in, so what is drawn is what was dragged on any map: on
/// one in UTM a rectangle has the view's square corners, not a box of longitudes and latitudes,
/// and a circle is round there, not round in Web Mercator.
pub enum Plane {
    Mercator,
    View { flat: rustgis_map::projection::Flat, cos: f64, sin: f64 },
}

impl Plane {
    /// The plane `"frame"` names: absent or `"mercator"`, Web Mercator; `"view"`, the map's view.
    fn of(s: &Session, p: &Value) -> Result<Self, String> {
        match p.get("frame") {
            None | Some(Value::Null) => Ok(Plane::Mercator),
            Some(Value::String(f)) if f == "mercator" => Ok(Plane::Mercator),
            Some(Value::String(f)) if f == "view" => Ok(Plane::view(s)),
            Some(other) => Err(format!("frame {other} is neither \"view\" nor \"mercator\"")),
        }
    }

    /// The map's view: its own coordinates, x to the right and y up as the camera faces.
    pub fn view(s: &Session) -> Self {
        let map = s.map();
        let b = map.camera.bearing;
        // Exactly 1 and 0 facing north, as the camera turns it.
        let (sin, cos) = if b == 0.0 || !b.is_finite() { (0.0, 1.0) } else { b.to_radians().sin_cos() };
        Plane::View { flat: map.flat(), cos, sin }
    }

    /// A place in longitude/latitude in the plane; `None` where the map doesn't show it.
    fn to(&self, c: Coord) -> Option<Coord> {
        match self {
            Plane::Mercator => Some(lonlat_to_merc(c)),
            Plane::View { flat, cos, sin } => {
                let m = flat.forward_checked(c)?;
                Some(Coord::new(m.x * cos - m.y * sin, m.x * sin + m.y * cos))
            }
        }
    }

    /// A place in the plane in longitude/latitude; `None` past the map's projection: where the
    /// place read back isn't one the map shows at that same place (outside a limited projection's
    /// area, or folded over), as [`Plane::to`] refuses it.
    fn back(&self, v: Coord) -> Option<Coord> {
        match self {
            Plane::Mercator => Some(merc_to_lonlat(v)),
            Plane::View { flat, cos, sin } => {
                let m = Coord::new(v.x * cos + v.y * sin, v.y * cos - v.x * sin);
                let c = flat.inverse(m)?;
                // Web Mercator reads every place back where it is (past 85° it is clamped as it
                // is drawn).
                if matches!(flat, rustgis_map::projection::Flat::Mercator) {
                    return Some(c);
                }
                let again = flat.forward_checked(c)?;
                // A millionth of its size, and at least a millimetre: what a round trip moves a
                // place, with room to spare.
                let reach = (1e-6 * m.x.abs().max(m.y.abs())).max(1e-3);
                ((again.x - m.x).abs() <= reach && (again.y - m.y).abs() <= reach).then_some(c)
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn back_for_tests(&self, v: Coord) -> Option<Coord> {
        self.back(v)
    }

    fn all_to(&self, pts: &[Coord], shape: &str) -> Result<Vec<Coord>, String> {
        pts.iter().map(|c| self.to(*c).ok_or_else(|| format!("a point of the {shape} isn't on the map"))).collect()
    }

    /// `pts` in the plane read back in longitude/latitude, kept within [`Plane::lat_max`] as the
    /// points given are (a ring round a point near 85° can reach past it), and how many were moved
    /// further than a round trip's rounding (a corner given at 85° may read back a hair past it).
    fn all_back(&self, pts: impl IntoIterator<Item = Coord>, shape: &str) -> Result<(Vec<Coord>, usize), String> {
        let m = self.lat_max();
        let mut moved = 0;
        let back = pts
            .into_iter()
            .map(|v| {
                let c = self.back(v).ok_or_else(|| format!("the {shape} reaches past the map's projection"))?;
                let y = c.y.clamp(-m, m);
                moved += usize::from((y - c.y).abs() > 1e-9);
                Ok(Coord::new(c.x, y))
            })
            .collect::<Result<Vec<_>, String>>()?;
        Ok((back, moved))
    }
}

/// A smooth curve through the points (Catmull-Rom), in the plane, and how many of its points
/// were moved within its latitude ([`Plane::all_back`]).
fn curve(pts: &[Coord], plane: &Plane) -> Result<(Vec<Coord>, usize), String> {
    let m = plane.all_to(pts, "curve")?;
    let n = m.len();
    let at = |i: isize| m.get(i.clamp(0, n as isize - 1) as usize).copied().unwrap_or_default();
    let mut out = Vec::new();
    for i in 0..n.saturating_sub(1) {
        let (p0, p1, p2, p3) = (at(i as isize - 1), at(i as isize), at(i as isize + 1), at(i as isize + 2));
        for k in 0..8 {
            let t = k as f64 / 8.0;
            let (t2, t3) = (t * t, t * t * t);
            let c = |a: f64, b: f64, c: f64, d: f64| {
                0.5 * (2.0 * b + (c - a) * t + (2.0 * a - 5.0 * b + 4.0 * c - d) * t2 + (3.0 * b - a - 3.0 * c + d) * t3)
            };
            out.push(Coord::new(c(p0.x, p1.x, p2.x, p3.x), c(p0.y, p1.y, p2.y, p3.y)));
        }
    }
    if let Some(l) = m.last() {
        out.push(*l);
    }
    plane.all_back(out, "curve")
}

/// An ellipse inscribed in the box between two corners in the plane, drawn round there, and how
/// many of its points were moved within its latitude ([`Plane::all_back`]).
fn ellipse(a: Coord, b: Coord, plane: &Plane, shape: &str) -> Result<(Vec<Coord>, usize), String> {
    let (cx, cy) = ((a.x + b.x) / 2.0, (a.y + b.y) / 2.0);
    let (rx, ry) = ((a.x - b.x).abs() / 2.0, (a.y - b.y).abs() / 2.0);
    let around = (0..72).map(|i| {
        let t = i as f64 / 72.0 * std::f64::consts::TAU;
        Coord::new(cx + rx * t.cos(), cy + ry * t.sin())
    });
    let (pts, moved) = plane.all_back(around, shape)?;
    Ok((ring(pts), moved))
}

/// Two corners in the plane, refused when they share a side.
fn corners(pts: &[Coord], plane: &Plane, shape: &str) -> Result<(Coord, Coord), String> {
    let (a, b) = ends(pts, shape)?;
    let (a, b) = (plane.to(a), plane.to(b));
    let (a, b) = a.zip(b).ok_or_else(|| format!("a corner of the {shape} isn't on the map"))?;
    if a.x == b.x || a.y == b.y {
        return Err(format!("a{} {shape} needs two different corners", if shape == "ellipse" { "n" } else { "" }));
    }
    Ok((a, b))
}

/// The shape a graphic of `shape` through `pts` (longitude/latitude) takes, built in `plane`.
/// A picture is a box of longitudes and latitudes in every plane: it is drawn upright on the
/// map over its box there.
pub fn geometry(shape: &str, pts: Vec<Coord>, plane: &Plane) -> Result<Geometry, String> {
    built(shape, pts, plane).map(|(g, _)| g)
}

/// [`geometry`], and how many points of the ring or curve built were moved within the plane's
/// latitude ([`Plane::all_back`]), to say with those given.
fn built(shape: &str, pts: Vec<Coord>, plane: &Plane) -> Result<(Geometry, usize), String> {
    let mut moved = 0;
    let mut count = |(pts, n): (Vec<Coord>, usize)| {
        moved += n;
        pts
    };
    let g = match shape {
        "point" | "text" => Geometry::Point(*pts.first().ok_or("a point needs a location")?),
        "line" | "freehand" => {
            need(&pts, 2, shape)?;
            Geometry::Line(vec![pts])
        }
        "curve" => {
            need(&pts, 2, shape)?;
            Geometry::Line(vec![count(curve(&pts, plane)?)])
        }
        "polygon" | "lasso" => {
            need(&pts, 3, shape)?;
            Geometry::Polygon(vec![vec![ring(pts)]])
        }
        "rectangle" if matches!(plane, Plane::View { .. }) => {
            let (a, b) = corners(&pts, plane, shape)?;
            let (x0, x1, y0, y1) = (a.x.min(b.x), a.x.max(b.x), a.y.min(b.y), a.y.max(b.y));
            let around = [Coord::new(x0, y0), Coord::new(x1, y0), Coord::new(x1, y1), Coord::new(x0, y1)];
            Geometry::Polygon(vec![vec![ring(count(plane.all_back(around, shape)?))]])
        }
        "rectangle" | "picture" => {
            let (a, b) = ends(&pts, shape)?;
            if a.x == b.x || a.y == b.y {
                return Err(format!("a {shape} needs two different corners"));
            }
            let (x0, x1, y0, y1) = (a.x.min(b.x), a.x.max(b.x), a.y.min(b.y), a.y.max(b.y));
            Geometry::Polygon(vec![vec![vec![
                Coord::new(x0, y0),
                Coord::new(x1, y0),
                Coord::new(x1, y1),
                Coord::new(x0, y1),
                Coord::new(x0, y0),
            ]]])
        }
        "circle" => {
            let (c, e) = ends(&pts, shape)?;
            let (c, e) = plane.to(c).zip(plane.to(e)).ok_or("the circle's centre or edge isn't on the map")?;
            let r = ((e.x - c.x).powi(2) + (e.y - c.y).powi(2)).sqrt();
            if r <= 0.0 {
                return Err("a circle needs a radius".into());
            }
            Geometry::Polygon(vec![vec![count(ellipse(Coord::new(c.x - r, c.y - r), Coord::new(c.x + r, c.y + r), plane, shape)?)]])
        }
        "ellipse" => {
            let (a, b) = corners(&pts, plane, shape)?;
            Geometry::Polygon(vec![vec![count(ellipse(a, b, plane, shape)?)]])
        }
        other => return Err(format!("unknown shape '{other}'")),
    };
    Ok((g, moved))
}

/// The outline a shape dragged between `pts` takes on the map (`"frame": "view"`), in
/// longitude/latitude: what the drag previews, so the preview is the graphic it adds.
pub fn dragged_outline(s: &Session, shape: &str, pts: &[Coord]) -> Option<Vec<Coord>> {
    // Kept within the latitude the graphic will be added within, so the outline is the one added.
    let plane = Plane::view(s);
    let (pts, _) = plane.clamped(pts.iter().copied());
    match geometry(shape, pts, &plane).ok()? {
        Geometry::Polygon(p) => p.into_iter().next()?.into_iter().next(),
        _ => None,
    }
}

/// The italic, alignment and letter spacing a command gives a text (#535): `None` where not given.
#[derive(Default)]
struct TextStyle {
    italic: Option<bool>,
    align: Option<TextAlign>,
    spacing: Option<f64>,
}

impl TextStyle {
    /// From `italic`, `align` and `letterSpacing`, read and checked as `layout.update` reads a
    /// layout text's, so the same text takes the same values on the map and on the page.
    fn of(p: &Value) -> Result<Self, String> {
        let (italic, (align, _), spacing) = super::layout::text_style(p, false, (TextAlign::Left, None), 0.0)?;
        let given = |k: &str| p.get(k).is_some_and(|v| !v.is_null());
        Ok(TextStyle {
            italic: given("italic").then_some(italic),
            align: given("align").then_some(align),
            spacing: given("letterSpacing").then_some(spacing),
        })
    }

    fn is_empty(&self) -> bool {
        self.italic.is_none() && self.align.is_none() && self.spacing.is_none()
    }

    /// The fields to set and their values; a layer made before a field gains it here.
    fn sets(&self, ds: &mut rustgis_data::Dataset) -> Vec<(&'static str, Attr)> {
        use rustgis_data::FieldType;
        let mut out = Vec::new();
        if let Some(v) = self.italic {
            ds.ensure_field("italic", FieldType::Boolean);
            out.push(("italic", Attr::Bool(v)));
        }
        if let Some(a) = self.align {
            ds.ensure_field("align", FieldType::Text);
            out.push(("align", Attr::Text(a.code().into())));
        }
        if let Some(v) = self.spacing {
            ds.ensure_field("letter_spacing", FieldType::Double);
            out.push(("letter_spacing", Attr::Float(v)));
        }
        out
    }
}

fn color(p: &Value, k: &str) -> Result<Option<String>, String> {
    match ps(p, k) {
        Some(c) => Rgba::from_hex(c).map(|c| Some(c.hex())).ok_or_else(|| format!("{k} must be #RRGGBB or #RRGGBBAA")),
        None => Ok(None),
    }
}

/// The picture's bytes as base64, from `image` or a file `path`. A path that is an address is
/// refused before anything is read, and a file that can't be read is named by its name only, as
/// the layout commands name it: the path given could hold folders or a login, which would reach
/// the refusal, the notice and the Assistant's tool result.
pub(crate) fn picture(p: &Value) -> Result<String, String> {
    match (ps(p, "image"), ps(p, "path")) {
        (Some(b), _) => checked_picture(b.trim().to_string()),
        (None, Some(path)) if rustgis_map::layout::picture_path_is_address(path) => Err(super::layout::PICTURE_ADDRESS.into()),
        (None, Some(path)) => picture_file(path, super::layout::picture_named(path)),
        (None, None) => Err("a picture needs an image or a path".into()),
    }
}

/// The bytes of the picture file at `path` as base64: read by [`read_picture_file`], at most
/// 16 MiB, and a PNG or JPEG. A file that doesn't open or read is called `named` in the refusal.
pub(crate) fn picture_file(path: &str, named: &str) -> Result<String, String> {
    let bytes = read_picture_file(path, MAX_PICTURE).map_err(|e| e.message(named))?;
    checked_picture(base64::engine::general_purpose::STANDARD.encode(bytes))
}

/// `b64` when it is at most 16 MiB of a PNG or JPEG image.
pub(crate) fn checked_picture(b64: String) -> Result<String, String> {
    if b64.len() > MAX_PICTURE / 3 * 4 + 4 {
        return Err("the picture is too large".into());
    }
    if rustgis_render::picture_size(&b64).is_none() {
        return Err("the picture isn't a PNG or JPEG image".into());
    }
    Ok(b64)
}

/// Why [`read_picture_file`] gave no picture, with how many of its bytes were read. The reasons
/// never hold the path: [`PictureFileError::message`] names the file as its caller chooses.
pub(crate) enum PictureFileError {
    /// It isn't a regular file, or doesn't open: none read.
    Unopened(String),
    /// Past the limit: one byte more than it was read.
    TooLarge(usize),
    /// Its read failed after these bytes.
    Unread(String, usize),
}

impl PictureFileError {
    /// The bytes read before it failed.
    pub(crate) fn read(&self) -> usize {
        match self {
            Self::Unopened(_) => 0,
            Self::TooLarge(n) | Self::Unread(_, n) => *n,
        }
    }

    /// What a command says of it, the file called `named` where it is the file's fault.
    pub(crate) fn message(self, named: &str) -> String {
        match self {
            Self::Unopened(why) | Self::Unread(why, _) => format!("{named}: {why}"),
            Self::TooLarge(_) => "the picture is too large".into(),
        }
    }
}

/// A picture file's bytes, at most `max` (refused past it: read at most one byte more, so a huge
/// or endless file is too), its provenance kept. Only a regular file is opened: opening a named
/// pipe or a device (`/dev/stdin`) waits for a writer, and this runs on the command's thread.
pub(crate) fn read_picture_file(path: &str, max: usize) -> Result<Vec<u8>, PictureFileError> {
    // The system's own words for an error (`std::io::Error`'s display) don't hold the path.
    let unopened = |e: std::io::Error| PictureFileError::Unopened(e.to_string());
    if !std::fs::metadata(path).map_err(unopened)?.is_file() {
        return Err(PictureFileError::Unopened("not a regular file".into()));
    }
    let file = rustgis_data::provenance::open(path).map_err(unopened)?;
    let bytes = read_within(&file, max).map_err(|(e, n)| match e {
        Some(e) => PictureFileError::Unread(e.to_string(), n),
        None => PictureFileError::TooLarge(n),
    })?;
    rustgis_data::provenance::buffer(std::path::Path::new(path), &file, &bytes);
    Ok(bytes)
}

/// At most `max` bytes of `from`; past them (`None`) or on a read error, with how many were read.
fn read_within(from: impl std::io::Read, max: usize) -> Result<Vec<u8>, (Option<std::io::Error>, usize)> {
    use std::io::Read;
    let mut bytes = Vec::new();
    // Bytes read before an error are kept in `bytes`.
    if let Err(e) = from.take(max as u64 + 1).read_to_end(&mut bytes) {
        return Err((Some(e), bytes.len()));
    }
    if bytes.len() > max {
        return Err((None, bytes.len()));
    }
    Ok(bytes)
}

fn add(s: &mut Session, p: &Value) -> CmdResult {
    let shape = ps(p, "shape").ok_or("shape is required")?.trim().to_ascii_lowercase();
    if !graphics::SHAPES.contains(&shape.as_str()) {
        return Err(format!("unknown shape '{shape}'"));
    }
    let plane = Plane::of(s, p)?;
    let (pts, given) = points(p, &plane)?;
    let (g, of_ring) = built(&shape, pts, &plane)?;
    let clamped = given + of_ring;
    let text = ps(p, "text").map(|t| super::within("text", "a graphic's text", t, 2000)).transpose()?;
    if shape == "text" && text.as_deref().is_none_or(|t| t.trim().is_empty()) {
        return Err("text is required".into());
    }
    let image = if shape == "picture" { Some(picture(p)?) } else { None };
    let (fill, outline) = (color(p, "fill")?, color(p, "outline")?);
    let style = TextStyle::of(p)?;
    let id = target(s, p)?;
    // A place snapped to a stored one stays as stored.
    let held = super::design::held_places(s, id, &[], &[&g]);
    let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
    let num = |k: &str, min: f64, max: f64| f(p, k).map(|v| Attr::Float(v.clamp(min, max))).unwrap_or(Attr::Null);
    let opt = |v: Option<String>| v.map(Attr::Text).unwrap_or(Attr::Null);
    let attrs = vec![
        Attr::Text(shape.clone()),
        opt(text),
        opt(fill),
        opt(outline),
        num("width", 0.0, 50.0),
        num("size", 0.0, 200.0),
        num("fontSize", *graphics::FONT_SIZE.start(), *graphics::FONT_SIZE.end()),
        opt(image),
    ];
    // Drawn in longitude/latitude, written in the layer's own coordinates.
    let g = l.dataset.edit_from_lonlat(g, &held)?;
    l.dataset.push(Some(g), attrs);
    let row = l.dataset.features.len() - 1;
    // By name, as a layer made before the field lacks it.
    if let Some(bold) = b(p, "bold") {
        let fi = l.dataset.ensure_field("bold", rustgis_data::FieldType::Boolean);
        l.dataset.features.set_value(row, fi, Attr::Bool(bold));
    }
    for (k, v) in style.sets(&mut l.dataset) {
        let fi = l.dataset.field_index(k);
        if let Some(fi) = fi {
            l.dataset.features.set_value(row, fi, v);
        }
    }
    l.touch_geometry();
    say_clamped(s, clamped, &plane);
    Ok(json!({"layer": id, "row": row, "shape": shape}))
}

fn style(s: &mut Session, p: &Value) -> CmdResult {
    restyle(s, p, None)
}

/// Changes one graphic, named by layer and row, as `graphics.style` changes the selected ones.
/// On the UI thread: a drag of a graphic needs its answer on release, and the work is that one
/// graphic's (a pass over its points to place or move them and one to write them back), not its
/// layer's: a graphics layer is held in longitude/latitude, where no stored place is looked up.
fn edit(s: &mut Session, p: &Value) -> CmdResult {
    // Never the active layer: a row means nothing without the layer it was read from.
    if !p.get("layer").is_some_and(|v| v.is_number() || v.is_string()) {
        return Err("layer is required".into());
    }
    let id = s.layer_id(p)?;
    let l = s.map().layer(id).filter(|l| l.graphics).ok_or("that isn't a graphics layer")?;
    let row =
        uint(p, "row").and_then(|r| usize::try_from(r).ok()).filter(|r| *r < l.dataset.features.len()).ok_or("no graphic at that row")?;
    if let Some(t) = ps(p, "text") {
        if graphics::kind(&l.dataset, row) != "text" {
            return Err("only a text graphic has text".into());
        }
        if t.chars().take(2000).all(char::is_whitespace) {
            return Err("text is required".into());
        }
    }
    // Moved (a shape dragged on the map): every point of any graphic goes by what the map shows
    // between two places, with editing off as its style changes. Placing it at a point is the
    // other way, so not both.
    if let Some(m) = p.get("move").filter(|v| !v.is_null()) {
        if p.get("points").is_some_and(|v| !v.is_null()) {
            return Err("give points or move, not both".into());
        }
        let shifted = moved(s, id, row, m)?;
        let wrote = shifted.is_some();
        // Everything that can refuse runs before anything is written, and `restyle` checks its
        // values before it writes any: the shape is written last, so a refused style leaves it where
        // it was even in a transaction no outer guard restores (a plugin that handles the error).
        let in_layer = match shifted {
            Some(shape) => {
                let held = super::design::held_places(s, id, &[], &[&shape]);
                Some(s.map().layer(id).ok_or("no such layer")?.dataset.edit_from_lonlat(shape, &held)?)
            }
            None => None,
        };
        let answer = if styled(p) {
            let mut a = restyle(s, p, Some((id, row)))?;
            a["moved"] = json!(usize::from(wrote));
            a
        } else {
            // A move of no distance changes nothing: no step to undo, the project as saved.
            s.request_only = !wrote;
            json!({"moved": usize::from(wrote)})
        };
        if let Some(written) = in_layer {
            let layer = s.map_mut().layer_mut(id).ok_or("no such layer")?;
            // The graphic's own vertices, moved.
            let mut drops = rustgis_data::ZmDrops::default();
            layer.dataset.features.move_geometry(row, written, &mut drops);
            layer.touch_geometry();
            super::edit::say_zm_drops(s, &drops, "Graphics");
        }
        return Ok(answer);
    }
    // Placed again (a text dragged on the map, #516): only what sits at one point; other shapes
    // move with `move` or `edit.move`.
    let placed = match p.get("points") {
        Some(_) => {
            let kind = graphics::kind(&l.dataset, row).to_string();
            if !matches!(kind.as_str(), "point" | "text") {
                return Err("only a point or a text graphic is placed again by its points".into());
            }
            // As the map shows it: a point at 88° on a polar map stays there.
            let plane = Plane::view(s);
            let (pts, clamped) = points(p, &plane)?;
            Some((geometry(&kind, pts, &plane)?, clamped, plane))
        }
        None => None,
    };
    if let Some((g, clamped, plane)) = placed {
        let held = super::design::held_places(s, id, &[], &[&g]);
        let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
        // Placed in longitude/latitude, written in the layer's own coordinates.
        let g = l.dataset.edit_from_lonlat(g, &held)?;
        // A point or a text at its one place, placed again.
        let mut drops = rustgis_data::ZmDrops::default();
        l.dataset.features.move_geometry(row, g, &mut drops);
        l.touch_geometry();
        super::edit::say_zm_drops(s, &drops, "Graphics");
        say_clamped(s, clamped, &plane);
        if !styled(p) {
            return Ok(json!({"placed": 1}));
        }
    }
    restyle(s, p, Some((id, row)))
}

/// The shape of the graphic at `row`, in longitude/latitude, moved by what the map shows between
/// the two places of `"move"`: a point's place in the map's view, as a dragged shape is previewed
/// ([`Plane::view`]), so it follows the cursor on any map and turned. `None` for a move of no
/// distance. Refused, with nothing changed, where a part of it would fall where the map doesn't
/// show. `every_move_keeps_the_rules_on_every_map_for_every_shape` runs all of it together.
fn moved(s: &Session, id: u32, row: usize, m: &Value) -> Result<Option<rustgis_data::Geometry>, String> {
    let (from, to) = drag_ends(m)?;
    let map = MoveMap::of(s);
    let Some(by) = map.drag(from, to)? else {
        return Ok(None);
    };
    let l = s.map().layer(id).ok_or("no such layer")?;
    let own = l.dataset.features.geometry(row).ok_or("that graphic has no shape")?;
    let conversion = l.dataset.shown_conversion()?;
    let lonlat =
        rustgis_data::Dataset::converted_to_lonlat(&conversion, &own).ok_or("that graphic's place can't be given in longitude/latitude")?;
    map.within_540(map.shifted(&lonlat, by)?).map(Some)
}

/// The places of `"move"`, `{"from": [lon, lat], "to": [lon, lat]}`.
/// Test: `a_move_that_is_not_two_places_is_refused_and_nothing_changes`.
fn drag_ends(m: &Value) -> Result<(Coord, Coord), String> {
    let place = |key: &str| -> Result<Coord, String> {
        let pair = m.get(key).and_then(Value::as_array).filter(|a| a.len() == 2);
        match pair.map(|a| (a.first().and_then(Value::as_f64), a.get(1).and_then(Value::as_f64))) {
            Some((Some(x), Some(y))) if x.abs() <= 540.0 && y.abs() <= 90.0 => Ok(Coord::new(x, y)),
            _ => Err(format!(
                "move is {{\"from\": [lon, lat], \"to\": [lon, lat]}}; {key} is two numbers, longitude within 540° and latitude within 90°"
            )),
        }
    };
    Ok((place("from")?, place("to")?))
}

const SEAM: &str = "this map draws the world once: a move across its edge, or from a place already past it, is refused";

/// Why a shape can't be moved. Declared in order of precedence: [`MoveMap::shifted`] keeps the
/// `max`, so a shape with both gets the seam's message.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Off {
    /// A vertex is, or would go, where the map doesn't show.
    Hidden,
    /// The shape, once moved, would touch the edge of a world drawn once (one already across it is
    /// refused by [`MoveMap::one_copy`] with the same message).
    Seam,
}

/// What the map of the view makes of longitudes, which every rule of a move turns on.
struct MoveMap {
    plane: Plane,
    custom: bool,
    /// The 360° of longitude a projection that draws the world once shows, from its edge back a
    /// whole turn. Web Mercator and a regional or polar view have no edge: none there.
    world: Option<f64>,
    /// Where a longitude and the same a whole turn on are one place: the globe (its plane is Web
    /// Mercator's), and a regional or polar view, whose projection reads them alike. Flat Web
    /// Mercator draws each longitude at its own place, a world apart (the map pans past 180°, where
    /// a cursor reports 181°), and a graphic once, at the longitude it is stored at.
    turns_alike: bool,
}

impl MoveMap {
    fn of(s: &Session) -> Self {
        let plane = Plane::view(s);
        let custom = matches!(plane, Plane::View { flat: rustgis_map::projection::Flat::Custom(_), .. });
        let world = match &plane {
            Plane::View { flat: rustgis_map::projection::Flat::Custom(p), .. } => p.edge().map(|e| e.lon - 360.0),
            _ => None,
        };
        let turns_alike = world.is_none() && (custom || s.map().projection == rustgis_map::globe::Projection::Globe);
        Self { plane, custom, world, turns_alike }
    }

    /// Past the latitude the map draws a place is squashed against it, not kept (85.05° on Web
    /// Mercator, the pole elsewhere).
    fn limit(&self) -> f64 {
        (if self.custom { 90.0 } else { rustgis_geom::MAX_LAT }) + 1e-6
    }

    /// The drag from one place to the other in the map's plane; `None` for no distance. Tests:
    /// `a_move_across_the_antimeridian_goes_the_short_way_on_the_globe`,
    /// `a_drag_of_more_than_half_a_turn_on_a_world_drawn_once_is_not_folded`,
    /// `a_long_drag_on_flat_web_mercator_lands_where_it_is_dropped`,
    /// `a_whole_turn_is_no_distance_for_any_longitude_on_the_globe`,
    /// `a_whole_turn_typed_in_decimals_is_no_distance_on_a_world_drawn_once`,
    /// `a_hair_of_a_real_drag_on_a_world_drawn_once_is_not_swallowed`,
    /// `a_grab_past_the_latitude_mercator_draws_is_refused`,
    /// `a_move_past_the_edge_mercator_draws_is_refused`,
    /// `a_move_of_no_distance_leaves_no_step`.
    fn drag(&self, mut from: Coord, mut to: Coord) -> Result<Option<(f64, f64)>, String> {
        let here = "the map doesn't show where the graphic is moved from or to";
        match self.world {
            // Each longitude has one place on a world drawn once: the two are put in it, and the
            // drag is what is given, even one of more than half a turn (a point at 80° goes most of
            // the way across such a map for a drag at the equator).
            Some(lo) => {
                let (kf, kt) = (into_world(lo, from.x), into_world(lo, to.x));
                from.x += kf;
                to.x += kt;
                // The same place a whole turn apart (typed decimals such as 153.8 and 513.8 are a
                // rounding apart once each is put in the world): no distance. Only when a whole turn
                // was taken off one of them: a real drag of a hair is a move.
                if kf != kt && (to.x - from.x).abs() < 1e-9 {
                    to.x = from.x;
                }
            }
            // Where a whole turn is the same place, two longitudes more than half a turn apart are
            // read the short way round: a cursor over the antimeridian of the globe reports 179° and
            // then -179°, two degrees east and not a world away.
            None if self.turns_alike => {
                let turns = ((to.x - from.x) / 360.0).round();
                // What is left past the whole turns, a rounding's worth of it taken for none (typed
                // decimals a turn apart, such as 153.8 and 513.8, subtract to 360 less an ulp): the
                // same place.
                let rest = (to.x - from.x) - 360.0 * turns;
                to.x = from.x + if turns != 0.0 && rest.abs() < 1e-9 { 0.0 } else { rest };
            }
            // Flat Web Mercator: the drag is what is given, so the place grabbed lands where it is
            // dropped, however far.
            None => {}
        }
        // Refused whether the grab is past the limit or the move takes it there.
        if from.y.abs() > self.limit() || to.y.abs() > self.limit() {
            return Err(here.into());
        }
        let (a, b) = self.plane.to(from).zip(self.plane.to(to)).ok_or(here)?;
        let (dx, dy) = (b.x - a.x, b.y - a.y);
        Ok((dx != 0.0 || dy != 0.0).then_some((dx, dy)))
    }

    /// Every vertex gone by the drag, or why the shape can't be.
    /// Tests: `an_ordinary_move_works_on_another_world_projection`,
    /// `a_result_on_the_edge_of_a_world_drawn_once_is_refused`.
    fn shifted(&self, shape: &rustgis_data::Geometry, by: (f64, f64)) -> Result<rustgis_data::Geometry, String> {
        self.one_copy(shape)?;
        let worst = std::cell::Cell::new(None::<Off>);
        let done = shape.map_coords(&|c: Coord| {
            if !c.is_finite() {
                return c;
            }
            self.shifted_vertex(c, by).unwrap_or_else(|off| {
                worst.set(worst.get().max(Some(off)));
                c
            })
        });
        match worst.get() {
            None => Ok(done),
            Some(Off::Hidden) => Err("part of the graphic would fall where the map doesn't show it".into()),
            Some(Off::Seam) => Err(SEAM.into()),
        }
    }

    /// A shape that is not all in one copy of a world drawn once straddles the edge, and is torn
    /// there. Tests: `a_shape_across_the_antimeridian_is_refused_whole_on_another_projection`,
    /// `a_shape_stored_past_180_is_not_torn_by_a_short_move_on_another_projection`,
    /// `a_vertex_a_hair_past_the_edge_is_in_the_other_copy_and_the_move_is_refused`.
    fn one_copy(&self, shape: &rustgis_data::Geometry) -> Result<(), String> {
        let Some(lo) = self.world else { return Ok(()) };
        let (mut first, mut torn) = (None, false);
        shape.for_each_coord(|c| {
            if c.is_finite() {
                let k = into_world(lo, c.x);
                torn |= *first.get_or_insert(k) != k;
            }
        });
        if torn { Err(SEAM.into()) } else { Ok(()) }
    }

    /// Where one vertex goes, in longitude/latitude. Tests:
    /// `an_ordinary_move_works_on_another_world_projection`,
    /// `a_move_across_the_centre_of_a_regional_view_is_made`,
    /// `a_place_stored_in_another_copy_of_the_world_is_written_back_in_it`,
    /// `a_result_on_the_edge_of_a_world_drawn_once_is_refused`.
    fn shifted_vertex(&self, c: Coord, (dx, dy): (f64, f64)) -> Result<Coord, Off> {
        let k = self.world.map_or(0.0, |lo| into_world(lo, c.x));
        let c_in = Coord::new(c.x + k, c.y);
        let n = (c.y.abs() <= self.limit())
            .then(|| self.plane.to(c_in))
            .flatten()
            .and_then(|v| self.plane.back(Coord::new(v.x + dx, v.y + dy)))
            .filter(|n| n.y.abs() <= self.limit())
            .ok_or(Off::Hidden)?;
        // A projection reads a place back in -180°..180°. On a world drawn once the place is kept in
        // the copy that lies in the world shown, the only one it is drawn at (a point at 80° on a
        // pseudo-cylindrical map goes much further in longitude than the grab at the equator, so the
        // nearest copy of where it started may lie off the map); a move that would cross the edge
        // has no place there (`back` gives none). Where there is no edge (a regional or polar view),
        // the copy nearest where it started, so a shape that spans a longitude the reading wraps is
        // not torn by it. Web Mercator keeps what it is given.
        let x = match self.world {
            Some(lo) => n.x + into_world(lo, n.x),
            None if self.custom => n.x + 360.0 * ((c_in.x - n.x) / 360.0).round(),
            None => n.x,
        };
        // A place within a hair of the edge has no side to be put on: it could be written at the far
        // end of the shape.
        if self.world.is_some_and(|lo| (x - lo).abs() < 1e-6 || (x - lo - 360.0).abs() < 1e-6) {
            return Err(Off::Seam);
        }
        Ok(Coord::new(x - k, n.y))
    }

    /// The longitudes a move leaves would grow with every move where a whole turn is the same place,
    /// and a world drawn once centred elsewhere keeps the copy a shape was stored in: past what
    /// `graphics.add` keeps (540°) the shape is brought back by whole turns, one for every vertex so
    /// it keeps its width, the same place on those maps. On flat Web Mercator a turn is a world away
    /// on the screen, so no turn is taken there. A shape that still lies past the bound is refused;
    /// where turns are taken, one no wider than 720° always fits and a wider one only if where it
    /// lies allows. Tests:
    /// `moves_on_the_globe_do_not_carry_the_longitudes_past_what_add_keeps`,
    /// `a_world_centred_elsewhere_keeps_the_stored_longitudes_within_540`,
    /// `a_shape_whose_far_end_passes_540_is_brought_back_whole`,
    /// `a_move_past_540_on_flat_web_mercator_is_refused`,
    /// `a_move_that_leaves_a_very_wide_shape_past_540_is_refused`.
    fn within_540(&self, done: rustgis_data::Geometry) -> Result<rustgis_data::Geometry, String> {
        let (mut lo, mut hi) = (f64::MAX, f64::MIN);
        done.for_each_coord(|c| {
            if c.is_finite() {
                (lo, hi) = (lo.min(c.x), hi.max(c.x));
            }
        });
        if lo >= -540.0 && hi <= 540.0 {
            return Ok(done);
        }
        let turns = if self.world.is_none() && !self.turns_alike { 0.0 } else { 360.0 * (((lo + hi) / 2.0) / 360.0).round() };
        if lo - turns < -540.0 || hi - turns > 540.0 {
            return Err("the move would carry the graphic past 540° of longitude, further than a graphic is kept".into());
        }
        Ok(done.map_coords(&|c: Coord| if c.is_finite() { Coord::new(c.x - turns, c.y) } else { c }))
    }
}

/// The whole turns, in degrees, that bring longitude `x` into the 360° that start at `lo`; a place
/// on the far edge counts as in.
fn into_world(lo: f64, x: f64) -> f64 {
    let u = (x - lo) / 360.0;
    // The projection keeps a longitude within 5.7e-11° past its edge as it is, and reads any further as the
    // opposite edge: the room here is 1e-13 of a turn (3.6e-11°), under that.
    if (-1e-13..=1.0 + 1e-13).contains(&u) { 0.0 } else { -360.0 * u.floor() }
}

/// Whether a style is given with an edit: a null is no style, as `restyle` reads it, so a graphic
/// placed or moved with only nulls is just placed or moved.
fn styled(p: &Value) -> bool {
    ["text", "fill", "outline", "width", "size", "fontSize", "bold", "italic", "align", "letterSpacing"]
        .iter()
        .any(|k| p.get(*k).is_some_and(|v| !v.is_null()))
}

/// Sets the style (and a text graphic's text) of one graphic, or else of the selected ones.
fn restyle(s: &mut Session, p: &Value, one: Option<(u32, usize)>) -> CmdResult {
    let (fill, outline) = (color(p, "fill")?, color(p, "outline")?);
    let text = ps(p, "text").map(|t| super::within("text", "a graphic's text", t, 2000)).transpose()?;
    // Font sizes are kept within the range they are drawn at (graphics::font_size).
    let fonts = &graphics::FONT_SIZE;
    let nums = [("width", "width", 0.0, 50.0), ("size", "size", 0.0, 200.0), ("font_size", "fontSize", *fonts.start(), *fonts.end())];
    let bold = b(p, "bold");
    let style = TextStyle::of(p)?;
    if fill.is_none()
        && outline.is_none()
        && text.is_none()
        && bold.is_none()
        && style.is_empty()
        && nums.iter().all(|(_, k, _, _)| f(p, k).is_none())
    {
        return Err("give a fill, outline, width, size, fontSize, bold, italic, align, letterSpacing or text".into());
    }
    let mut n = 0;
    let targeted = |l: &rustgis_map::Layer| one.map_or(!l.selection.is_empty(), |(id, _)| l.id == id);
    for l in s.map_mut().layers.iter_mut().filter(|l| l.graphics && targeted(l)) {
        let mut sets: Vec<(&str, Attr)> = Vec::new();
        if let Some(c) = &fill {
            sets.push(("fill", Attr::Text(c.clone())));
        }
        if let Some(c) = &outline {
            sets.push(("outline", Attr::Text(c.clone())));
        }
        for (field, k, min, max) in nums {
            if let Some(v) = f(p, k) {
                sets.push((field, Attr::Float(v.clamp(min, max))));
            }
        }
        // A layer made before the field gains it here.
        if let Some(v) = bold {
            l.dataset.ensure_field("bold", rustgis_data::FieldType::Boolean);
            sets.push(("bold", Attr::Bool(v)));
        }
        sets.extend(style.sets(&mut l.dataset));
        let sets: Vec<(Option<usize>, Attr)> = sets.into_iter().map(|(k, v)| (l.dataset.field_index(k), v)).collect();
        let text_field = l.dataset.field_index("text");
        let rows = one.map_or_else(|| l.selection.clone(), |(_, row)| vec![row]);
        for r in rows {
            let is_text = graphics::kind(&l.dataset, r) == "text";
            if l.dataset.features.row(r).is_none() {
                continue;
            }
            for (fi, v) in &sets {
                if let Some(fi) = fi {
                    l.dataset.features.set_value(r, *fi, v.clone());
                }
            }
            // Only text graphics show text.
            if let (Some(t), Some(fi), true) = (&text, text_field, is_text) {
                l.dataset.features.set_value(r, fi, Attr::Text(t.clone()));
            }
            n += 1;
        }
    }
    if n == 0 {
        return Err("select graphics first".into());
    }
    Ok(json!({"styled": n}))
}

#[cfg(test)]
mod tests {
    /// Gives `good` bytes, then fails.
    struct Failing(usize);

    impl std::io::Read for Failing {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.0 == 0 {
                return Err(std::io::Error::other("the disk failed"));
            }
            let n = self.0.min(buf.len());
            buf[..n].fill(7);
            self.0 -= n;
            Ok(n)
        }
    }

    #[test]
    fn a_picture_read_that_fails_says_how_much_it_read() {
        let (e, n) = super::read_within(Failing(10), 100).unwrap_err();
        assert_eq!((e.map(|e| e.to_string()), n), (Some("the disk failed".to_string()), 10));
        // Past the most it takes: one byte more read, no error.
        let (e, n) = super::read_within(&[7u8; 20][..], 10).unwrap_err();
        assert_eq!((e.is_none(), n), (true, 11));
        assert_eq!(super::read_within(&[7u8; 10][..], 10).unwrap().len(), 10);
    }
}
