//! MapInfo Interchange Format: a `.mif` file (header, columns and objects) with its `.mid` file
//! (one row of attributes per object). Points, lines, polylines, regions (holes found by
//! nesting), rectangles, ellipses and arcs are read; text is kept as rows without geometry.
//!
//! The `CoordSys` clause gives the coordinate system: longitude/latitude, or Transverse Mercator,
//! Lambert Conformal Conic, Albers or Mercator by their parameters, converted to
//! longitude/latitude; anything else is kept as it is and said.
//!
//! The file is hostile: counts are checked against what follows and bounded, and an object that
//! can't be read ends the reading with a message, keeping what came before.

use rustgis_geom::Coord;

use crate::raster::Crs;
use crate::raster::crs::CustomCrs;
use crate::{DataError, Dataset, Field, FieldType, Geometry, GeometryType, ReadReport, Result, Value};

mod charset;
pub use charset::read_bytes;

/// The most coordinates one object may hold.
const MAX_COORDS: usize = 10_000_000;

/// The most rings of a region whose holes are found by nesting (the test is quadratic).
const MAX_NESTED_RINGS: usize = 5_000;

/// The words of the file, with quoted strings as single words (quotes dropped).
fn words(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    for c in text.chars() {
        match c {
            '"' => {
                if quoted {
                    out.push(std::mem::take(&mut cur));
                }
                quoted = !quoted;
            }
            c if c.is_whitespace() && !quoted => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// The coordinate system of a `CoordSys` clause's words, as PROJ, or why not.
fn coordsys(w: &[String]) -> std::result::Result<Option<Crs>, String> {
    let up: Vec<String> = w.iter().map(|s| s.to_ascii_uppercase()).collect();
    if up.first().map(String::as_str) == Some("NONEARTH") {
        return Err("a non-earth coordinate system (a drawing): coordinates are kept as they are".into());
    }
    let Some(p) = up.iter().position(|x| x == "PROJECTION") else { return Ok(None) };
    // Numbers after `Projection`, commas being separators.
    let rest = w.get(p + 1..).unwrap_or_default().join(" ");
    let parts: Vec<String> = rest.split(',').map(|s| s.trim().trim_matches('"').to_string()).collect();
    let num = |i: usize| parts.get(i).and_then(|s| s.split_whitespace().next()).and_then(|s| s.parse::<f64>().ok());
    let ty = num(0).ok_or("a CoordSys without a projection type")? as i64;
    let datum = num(1).unwrap_or(104.0) as i64;
    // `x' = Ax + By + C`, `y' = Dx + Ey + F` between the system and the file's coordinates.
    if up.iter().any(|x| x == "AFFINE") {
        return Err("a CoordSys with an Affine transformation isn't read: coordinates are kept as they are".into());
    }
    if ty == 1 {
        // Longitude/latitude on the datum the clause names. NAD27's is up to some 100 m from WGS
        // 84's; the others are taken as WGS 84, as the WKT reader takes them.
        return match datum {
            104 | 0 | 74 | 116 | 33 => Ok(Some(Crs::LonLat)),
            62 => Crs::from_epsg(4267).map(Some).ok_or_else(|| "NAD27 isn't known: longitude/latitude is taken as WGS 84's".into()),
            other => Err(format!("MapInfo datum {other} isn't read: longitude/latitude is taken as WGS 84's")),
        };
    }
    // Web Mercator: WGS 84 coordinates on MapInfo's datum for a sphere.
    if (ty, datum) == (10, 157) {
        let metres = parts.get(2).is_some_and(|u| u.eq_ignore_ascii_case("m"));
        return if metres && num(3) == Some(0.0) {
            Ok(Some(Crs::WebMercator))
        } else {
            Err("a Web Mercator CoordSys that isn't in metres from Greenwich isn't read: coordinates are kept as they are".into())
        };
    }
    // Other datums (custom ones also carry their shift parameters ahead of the projection's)
    // would place the data wrongly: it is kept as it is, and said.
    let datum_proj = match datum {
        104 | 0 => "+datum=WGS84",
        74 => "+datum=NAD83",
        62 => "+datum=NAD27",
        // GDA94, which EPSG gives no shift from WGS 84.
        116 => "+ellps=GRS80 +towgs84=0,0,0",
        33 => "+ellps=GRS80",
        other => return Err(format!("MapInfo datum {other} isn't read: coordinates are kept as they are")),
    };
    // PROJ takes false eastings and northings in metres, whatever the units.
    let (unit, metres) = match parts.get(2).map(|u| u.to_ascii_lowercase()).as_deref() {
        Some("m") | None => ("+units=m", 1.0),
        Some("ft") => ("+units=ft", 0.3048),
        Some("survey ft") => ("+units=us-ft", 1200.0 / 3937.0),
        Some("km") => ("+units=km", 1000.0),
        Some(u) => return Err(format!("a CoordSys in '{u}' units isn't read: coordinates are kept as they are")),
    };
    let n = |i: usize| num(i).ok_or_else(|| format!("projection {ty} lacks its parameters"));
    let m = |i: usize| n(i).map(|v| v * metres);
    let proj = match ty {
        8 => format!("+proj=tmerc +lon_0={} +lat_0={} +k={} +x_0={} +y_0={}", n(3)?, n(4)?, n(5)?, m(6)?, m(7)?),
        3 => format!("+proj=lcc +lon_0={} +lat_0={} +lat_1={} +lat_2={} +x_0={} +y_0={}", n(3)?, n(4)?, n(5)?, n(6)?, m(7)?, m(8)?),
        9 => format!("+proj=aea +lon_0={} +lat_0={} +lat_1={} +lat_2={} +x_0={} +y_0={}", n(3)?, n(4)?, n(5)?, n(6)?, m(7)?, m(8)?),
        10 => format!("+proj=merc +lon_0={}", n(3)?),
        other => return Err(format!("MapInfo projection {other} isn't read: coordinates are kept as they are")),
    };
    let proj4 = format!("{proj} {datum_proj} {unit} +no_defs");
    let label = format!("MapInfo projection {ty}");
    Crs::custom(CustomCrs { proj4, label, geokeys: Vec::new(), doubles: Vec::new(), ascii: String::new(), wkt: None }).map(Some)
}

/// The multipliers and displacements of a `Transform` clause's words: x, y, x, y. A zero leaves its
/// part alone, as the format says. `None` when they aren't four finite numbers.
fn transform(w: &[String]) -> Option<[f64; 4]> {
    let given = w.join(" ");
    let numbers: Option<Vec<f64>> =
        given.split([',', ' ']).filter(|n| !n.is_empty()).map(|n| n.parse().ok().filter(|n: &f64| n.is_finite())).collect();
    let [mx, my, dx, dy] = <[f64; 4]>::try_from(numbers?).ok()?;
    let times = |m: f64| if m == 0.0 { 1.0 } else { m };
    Some([times(mx), times(my), dx, dy])
}

/// Even-odd point in ring.
fn inside(p: Coord, ring: &[Coord]) -> bool {
    let mut c = false;
    for w in ring.windows(2) {
        let (a, b) = (w[0], w[1]);
        if (a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x {
            c = !c;
        }
    }
    c
}

fn area(r: &[Coord]) -> f64 {
    r.windows(2).map(|w| w[0].x * w[1].y - w[1].x * w[0].y).sum::<f64>().abs() / 2.0
}

/// A date-time column's value, `YYYYMMDDHHMMSSmmm` (the milliseconds, or the whole clock, may be
/// left off) or ISO 8601, and whether it was rounded to the microsecond. `Ok(None)` for zeros, an
/// empty date as in a date column, and `Err(())` when it isn't one.
fn date_time(text: &str) -> std::result::Result<Option<(crate::date::DateTime, bool)>, ()> {
    let text = text.trim();
    if !text.bytes().all(|b| b.is_ascii_digit()) {
        return crate::date::DateTime::parse_rounding(text).map(Some).ok_or(());
    }
    let (day, clock) = text.split_at_checked(8).ok_or(())?;
    if !matches!(clock.len(), 0 | 6 | 9) {
        return Err(());
    }
    let Some(day) = crate::dbf::date(day.as_bytes())? else {
        return if clock.bytes().all(|b| b == b'0') { Ok(None) } else { Err(()) };
    };
    let (Some(h), Some(m), Some(s)) = (clock.get(..2), clock.get(2..4), clock.get(4..6)) else {
        return Ok(Some((crate::date::DateTime::from_date(day), false)));
    };
    let ms = clock.get(6..).filter(|ms| !ms.is_empty()).unwrap_or("0");
    crate::date::DateTime::parse_rounding(&format!("{day}T{h}:{m}:{s}.{ms}")).map(Some).ok_or(())
}

/// How many values each field had that weren't what its column holds, and how many date-times were
/// rounded.
#[derive(Default)]
struct Counts {
    unread: Vec<usize>,
    rounded: Vec<usize>,
}

/// A value of a `.mid` row, in the field at `field`, of type `ty`: a date as MapInfo writes one
/// (`YYYYMMDD`) or in ISO 8601, and a logical `T` or `F`. One that isn't what its column holds is
/// empty and counted.
fn value(text: &str, ty: FieldType, field: usize, counts: &mut Counts) -> Value {
    if matches!(ty, FieldType::Date | FieldType::DateTime) && (text.trim().is_empty() || Value::is_null_marker(text)) {
        return Value::Null;
    }
    let read = match ty {
        FieldType::Boolean => return crate::source::yes_no_text(text, &mut counts.unread, field),
        // (as it stands: a year can be padded with spaces)
        FieldType::Date => match crate::dbf::date(text.as_bytes()) {
            Ok(day) => Ok(day.map(Value::Date)),
            Err(()) => crate::date::Date::parse(text).map(|day| Some(Value::Date(day))).ok_or(()),
        },
        FieldType::DateTime => date_time(text).map(|read| {
            read.map(|(at, rounded)| {
                if rounded {
                    crate::source::unread_date(&mut counts.rounded, field);
                }
                Value::DateTime(at)
            })
        }),
        _ => return Value::parse_file(text, ty),
    };
    match read {
        Ok(v) => v.unwrap_or_default(),
        Err(()) => {
            crate::source::unread_date(&mut counts.unread, field);
            Value::Null
        }
    }
}

/// A region's rings as polygons: a ring inside another (an odd number of others) is a hole.
pub(crate) fn region(rings: Vec<Vec<Coord>>) -> Option<Geometry> {
    region_counted(rings, &mut 0)
}

/// Counts rings at the closure/filter seam, including empty rings, without changing nesting.
fn region_counted(rings: Vec<Vec<Coord>>, short: &mut usize) -> Option<Geometry> {
    let mut rings: Vec<Vec<Coord>> = rings
        .into_iter()
        .filter_map(|mut r| {
            if let Some(&first) = r.first()
                && r.last() != Some(&first)
            {
                r.push(first);
            }
            if r.len() < 4 {
                *short += 1;
                None
            } else {
                Some(r)
            }
        })
        .collect();
    // Past this many rings, finding holes would take too long: each ring is a polygon.
    if rings.len() > MAX_NESTED_RINGS {
        return (!rings.is_empty()).then(|| Geometry::Polygon(rings.into_iter().map(|r| vec![r]).collect()));
    }
    rings.sort_by(|a, b| area(b).total_cmp(&area(a)));
    // Each ring with its bounding box, so most tests are a box comparison.
    let mut polys: Vec<Vec<(Vec<Coord>, [f64; 4])>> = Vec::new();
    let holds = |(ring, b): &(Vec<Coord>, [f64; 4]), p: Coord| p.x >= b[0] && p.y >= b[1] && p.x <= b[2] && p.y <= b[3] && inside(p, ring);
    for r in rings {
        let p = r.first().copied().unwrap_or_default();
        let b = r.iter().fold([f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY], |b, c| {
            [b[0].min(c.x), b[1].min(c.y), b[2].max(c.x), b[3].max(c.y)]
        });
        // Every ring so far that holds it, outer rings and holes alike: inside an odd number it
        // is a hole (of the innermost polygon holding it), inside an even number (an island in a
        // lake) a polygon of its own.
        let depth: usize = polys.iter().map(|poly| poly.iter().filter(|ring| holds(ring, p)).count()).sum();
        if depth % 2 == 1
            && let Some(host) = polys.iter_mut().rev().find(|poly| poly.first().is_some_and(|o| holds(o, p)))
        {
            host.push((r, b));
        } else {
            polys.push(vec![(r, b)]);
        }
    }
    let polys: Vec<Vec<Vec<Coord>>> = polys.into_iter().map(|poly| poly.into_iter().map(|(r, _)| r).collect()).collect();
    (!polys.is_empty()).then_some(Geometry::Polygon(polys))
}

/// The parts of a collection that are of its first read part's kind, as one geometry, and whether it
/// had others.
fn first_kind(parts: Vec<Geometry>) -> (Option<Geometry>, bool) {
    let mut others = false;
    let mut parts = parts.into_iter();
    let mut kept = parts.next();
    for part in parts {
        match (&mut kept, part) {
            (Some(Geometry::Line(kept)), Geometry::Line(more)) => kept.extend(more),
            (Some(Geometry::Polygon(kept)), Geometry::Polygon(more)) => kept.extend(more),
            (Some(Geometry::MultiPoint(kept)), Geometry::MultiPoint(more)) => kept.extend(more),
            _ => others = true,
        }
    }
    (kept, others)
}

/// The point of the ellipse in a box at an angle (radians, counterclockwise from the right). The
/// numbers are halved before they are added, and the point is kept in its box, so that it is finite
/// for any finite box.
fn on_ellipse([x1, y1, x2, y2]: [f64; 4], a: f64) -> Coord {
    let along = |from: f64, to: f64, t: f64| {
        let (middle, radius) = (from / 2.0 + to / 2.0, (to / 2.0 - from / 2.0).abs());
        (middle + radius * t).clamp(from.min(to), from.max(to))
    };
    Coord::new(along(x1, x2, a.cos()), along(y1, y2, a.sin()))
}

fn ellipse(b: [f64; 4]) -> Geometry {
    let mut ring: Vec<Coord> = (0..72).map(|i| on_ellipse(b, f64::from(i) / 72.0 * std::f64::consts::TAU)).collect();
    // The first point itself: the sine of a whole turn isn't quite 0, which would leave the ring open.
    ring.extend(ring.first().copied());
    Geometry::Polygon(vec![vec![ring]])
}

/// The part of the ellipse in a box from the angle `from` to `to` (degrees, counterclockwise from
/// the right), as a line with a point every 5° at most, like [`ellipse`]. None when the two are
/// equal, which leaves nothing to draw (a whole turn apart, they are a whole turn).
fn arc(b: [f64; 4], from: f64, to: f64) -> Option<Geometry> {
    if from == to {
        return None;
    }
    // An end before the start is past the right side; whole turns (0 to 360) are all of it.
    let (start, end) = (from.rem_euclid(360.0), to.rem_euclid(360.0));
    let turn = (end - start).rem_euclid(360.0);
    // Keep decimal full turns (such as 0.1 to 360.1 or 100.1 to 460.1) full despite rem_euclid rounding,
    // without promoting a tiny forward arc (such as -1e-14 to 0 or 0 to 1e-14) to a whole turn.
    let turn = if (turn < 1e-9 || turn > 360.0 - 1e-9) && !(to > from && to - from < 180.0) { 360.0 } else { turn };
    let steps = (1..72).find(|n| f64::from(*n) * 5.0 >= turn).unwrap_or(72);
    let mut line: Vec<Coord> = (0..=steps).map(|i| on_ellipse(b, (start + turn * f64::from(i) / f64::from(steps)).to_radians())).collect();
    if turn == 360.0
        && let Some(&first) = line.first()
        && let Some(last) = line.last_mut()
    {
        *last = first;
    }
    Some(Geometry::Line(vec![line]))
}

/// How many blank lines `text` holds at its start, from `at`: line endings with nothing before
/// them. The second half of the `\r\n` that ended the line before isn't one.
fn blank_lines(text: &str, at: usize) -> usize {
    let bytes = text.as_bytes();
    let mut rest = bytes.get(at..).unwrap_or_default();
    if at > 0 && bytes.get(at - 1) == Some(&b'\r') {
        rest = rest.strip_prefix(b"\n").unwrap_or(rest);
    }
    let mut lines = 0;
    while let Some(after) = rest.strip_prefix(b"\r\n").or_else(|| rest.strip_prefix(b"\n")).or_else(|| rest.strip_prefix(b"\r")) {
        lines += 1;
        rest = after;
    }
    lines
}

const OBJECTS: &[&str] =
    &["POINT", "LINE", "PLINE", "REGION", "RECT", "ROUNDRECT", "ELLIPSE", "ARC", "TEXT", "NONE", "MULTIPOINT", "COLLECTION"];

/// Reads a MIF file and its MID rows (none when the `.mid` is missing).
pub fn read(mif: &str, mid: Option<&str>, name: &str) -> Result<(Dataset, ReadReport)> {
    let w = words(mif.trim_start_matches('\u{feff}'));
    let up = |i: usize| w.get(i).map(|s| s.to_ascii_uppercase()).unwrap_or_default();
    let mut report = ReadReport::default();
    // The header, up to DATA.
    let mut i = 0usize;
    let mut delimiter = b'\t';
    let mut columns: Vec<(String, FieldType)> = Vec::new();
    let mut crs: Option<Crs> = None;
    let mut moved: Option<[f64; 4]> = None;
    let data = loop {
        let Some(word) = w.get(i) else { return Err(DataError::Format("not a MIF file (no DATA section)".into())) };
        match word.to_ascii_uppercase().as_str() {
            "DELIMITER" => {
                delimiter = w.get(i + 1).and_then(|d| d.bytes().next()).unwrap_or(b'\t');
                i += 2;
            }
            clause @ ("COORDSYS" | "TRANSFORM") => {
                // Up to the next header keyword.
                let end = (i + 1..w.len())
                    .find(|&j| {
                        matches!(
                            up(j).as_str(),
                            "COLUMNS" | "DATA" | "COORDSYS" | "TRANSFORM" | "INDEX" | "UNIQUE" | "DELIMITER" | "CHARSET" | "VERSION"
                        )
                    })
                    .unwrap_or(w.len());
                if clause == "TRANSFORM" {
                    moved = transform(w.get(i + 1..end).unwrap_or_default());
                    if moved.is_none() {
                        report.messages.push(crate::loss::Note::loss(
                            crate::loss::LossCode::AssumedCrs,
                            "the Transform clause isn't four numbers: coordinates are kept as they are",
                        ));
                    }
                    i = end;
                    continue;
                }
                match coordsys(w.get(i + 1..end).unwrap_or_default()) {
                    Ok(c) => crs = c,
                    // Its coordinates are kept as they are: a system assumed.
                    Err(e) => report.messages.push(crate::loss::Note::loss(crate::loss::LossCode::AssumedCrs, e)),
                }
                i = end;
            }
            "COLUMNS" => {
                let n: usize = w
                    .get(i + 1)
                    .and_then(|n| n.parse().ok())
                    .filter(|n| *n <= 1000)
                    .ok_or_else(|| DataError::Format("a bad COLUMNS count".into()))?;
                i += 2;
                for _ in 0..n {
                    let col = w.get(i).cloned().ok_or_else(|| DataError::Format("columns cut short".into()))?;
                    let ty = up(i + 1);
                    let ty = if ty.starts_with("INTEGER") || ty.starts_with("SMALLINT") || ty.starts_with("LARGEINT") {
                        FieldType::Integer
                    } else if ty.starts_with("FLOAT") || ty.starts_with("DECIMAL") {
                        FieldType::Double
                    } else if ty == "DATE" {
                        FieldType::Date
                    } else if ty == "DATETIME" {
                        FieldType::DateTime
                    } else if ty == "LOGICAL" {
                        FieldType::Boolean
                    } else {
                        FieldType::Text
                    };
                    columns.push((col, ty));
                    // A type with its width on the same line (`Char (20)`, `Decimal (10,2)`) is one or two words.
                    i += 2;
                    // Its width, `(20)`, `(10,2)` or `(10, 2)`: words up to the closing parenthesis.
                    if w.get(i).is_some_and(|x| x.starts_with('(')) {
                        let mut n = 0;
                        while let Some(x) = w.get(i)
                            && n < 4
                        {
                            i += 1;
                            n += 1;
                            if x.ends_with(')') {
                                break;
                            }
                        }
                    }
                }
            }
            "DATA" => break i + 1,
            _ => i += 1,
        }
    };
    // The objects.
    let mut geoms: Vec<Option<Geometry>> = Vec::new();
    let mut i = data;
    let num = |j: usize| w.get(j).and_then(|s| s.parse::<f64>().ok()).filter(|v| v.is_finite());
    let count = |j: usize| w.get(j).and_then(|s| s.parse::<usize>().ok());
    let pts = |j: usize, n: usize| -> Option<Vec<Coord>> {
        if n > MAX_COORDS {
            return None;
        }
        (0..n).map(|k| Some(Coord::new(num(j + 2 * k)?, num(j + 2 * k + 1)?))).collect()
    };
    let mut error = None;
    let (mut arcs, mut texts, mut short_parts, mut short_rings, mut empty_objects) = (0usize, 0usize, 0usize, 0usize, 0usize);
    let mut missing_parts = 0usize;
    let mut missing_parts_capped = false;
    let mut add_missing = |left: usize| match missing_parts.checked_add(left) {
        Some(total) => missing_parts = total,
        None => {
            missing_parts = usize::MAX;
            missing_parts_capped = true;
        }
    };
    // A `Collection`'s parts still to come, those read, and whether a part was dropped as too short.
    let mut collection: Option<(usize, Vec<Geometry>, bool)> = None;
    let mut mixed_collections = 0usize;
    let mut finish_collection = |parts: Vec<Geometry>, had_short: bool, empty_objects: &mut usize| {
        let (geometry, others) = first_kind(parts);
        mixed_collections += usize::from(others);
        *empty_objects += usize::from(geometry.is_none() && had_short);
        geometry
    };
    while i < w.len() {
        let kw = up(i);
        if !OBJECTS.contains(&kw.as_str()) {
            // Styles (Pen, Brush, Symbol, Smooth, Center…) up to the next object.
            i += 1;
            continue;
        }
        // A collection ends with its last part, or at an object that can't be one.
        if let Some((left, parts, had_short)) =
            collection.take_if(|(left, _, _)| *left == 0 || !matches!(kw.as_str(), "REGION" | "PLINE" | "MULTIPOINT"))
        {
            add_missing(left);
            geoms.push(finish_collection(parts, had_short, &mut empty_objects));
        }
        if kw == "COLLECTION"
            && let Some(n) = count(i + 1)
        {
            collection = Some((n, Vec::new(), false));
            i += 2;
            continue;
        }
        let short_before = (short_parts, short_rings);
        let r: Option<(Option<Geometry>, usize)> = match kw.as_str() {
            "NONE" => Some((None, i + 1)),
            "POINT" => (|| Some((Some(Geometry::Point(Coord::new(num(i + 1)?, num(i + 2)?))), i + 3)))(),
            "LINE" => (|| Some((Some(Geometry::Line(vec![pts(i + 1, 2)?])), i + 5)))(),
            "MULTIPOINT" => (|| {
                let n = count(i + 1)?;
                Some((Some(Geometry::MultiPoint(pts(i + 2, n)?)), i + 2 + 2 * n))
            })(),
            "PLINE" => (|| {
                let (sections, mut j) = if up(i + 1) == "MULTIPLE" { (count(i + 2)?, i + 3) } else { (1, i + 1) };
                // Past the cap the object isn't read (clamping would leave the reader mid-object).
                if sections > 100_000 {
                    return None;
                }
                let mut parts = Vec::new();
                for _ in 0..sections {
                    let n = count(j)?;
                    parts.push(pts(j + 1, n)?);
                    j += 1 + 2 * n;
                }
                parts.retain(|p| {
                    let keep = p.len() >= 2;
                    short_parts += usize::from(!keep);
                    keep
                });
                Some(((!parts.is_empty()).then_some(Geometry::Line(parts)), j))
            })(),
            "REGION" => (|| {
                let k = count(i + 1)?;
                let mut j = i + 2;
                if k > 1_000_000 {
                    return None;
                }
                let mut rings = Vec::new();
                for _ in 0..k {
                    let n = count(j)?;
                    rings.push(pts(j + 1, n)?);
                    j += 1 + 2 * n;
                }
                let geometry = region_counted(rings, &mut short_rings);
                Some((geometry, j))
            })(),
            "RECT" | "ROUNDRECT" => (|| {
                let (x1, y1, x2, y2) = (num(i + 1)?, num(i + 2)?, num(i + 3)?, num(i + 4)?);
                let r = vec![Coord::new(x1, y1), Coord::new(x2, y1), Coord::new(x2, y2), Coord::new(x1, y2), Coord::new(x1, y1)];
                Some((region(vec![r]), i + 5 + usize::from(kw == "ROUNDRECT")))
            })(),
            "ELLIPSE" => (|| Some((Some(ellipse([num(i + 1)?, num(i + 2)?, num(i + 3)?, num(i + 4)?])), i + 5)))(),
            "ARC" => {
                // One without two different angles stays a row without geometry.
                let g = (|| arc([num(i + 1)?, num(i + 2)?, num(i + 3)?, num(i + 4)?], num(i + 5)?, num(i + 6)?))();
                arcs += usize::from(g.is_none());
                Some((g, i + 7))
            }
            // Kept as rows without geometry.
            "TEXT" => {
                texts += 1;
                Some((None, i + 6))
            }
            _ => None,
        };
        match r {
            Some((g, next)) => {
                let dropped_short = g.is_none() && (short_parts > short_before.0 || short_rings > short_before.1);
                match &mut collection {
                    Some((left, parts, had_short)) => {
                        *left = left.saturating_sub(1);
                        *had_short |= dropped_short;
                        parts.extend(g);
                    }
                    None => {
                        empty_objects += usize::from(dropped_short);
                        geoms.push(g);
                    }
                }
                i = next;
            }
            None => {
                let part = if collection.is_some() { " in a Collection" } else { "" };
                error = Some(format!("object {} ({kw}{part}) couldn't be read; the objects after it are left out", geoms.len() + 1));
                break;
            }
        }
    }
    // One cut short by the end of the file, not by an object in it that can't be read.
    if let (Some((left, parts, had_short)), None) = (collection, &error) {
        add_missing(left);
        geoms.push(finish_collection(parts, had_short, &mut empty_objects));
    }
    use crate::loss::LossCode::{DroppedGeometry, DroppedRing};
    for (count, one, many, code) in [
        (
            arcs,
            "MapInfo arc object was kept as a row without geometry",
            "MapInfo arc objects were kept as rows without geometry",
            DroppedGeometry,
        ),
        (
            texts,
            "MapInfo text object was kept as a row without its position or text",
            "MapInfo text objects were kept as rows without their position or text",
            DroppedGeometry,
        ),
        (
            short_parts,
            "MapInfo line part with fewer than two coordinates was omitted",
            "MapInfo line parts with fewer than two coordinates were omitted",
            DroppedGeometry,
        ),
        (
            short_rings,
            "MapInfo polygon ring with fewer than four coordinates after closure was omitted",
            "MapInfo polygon rings with fewer than four coordinates after closure were omitted",
            DroppedRing,
        ),
        (
            mixed_collections,
            "MapInfo collection kept only its first kind of geometry (points, lines or polygons)",
            "MapInfo collections kept only their first kind of geometry (points, lines or polygons)",
            DroppedGeometry,
        ),
    ] {
        if count > 0 {
            let subject = if count == 1 { one } else { many };
            report.messages.push(crate::loss::Note::loss(code, format!("{count} {subject}")));
        }
    }
    if missing_parts > 0 {
        let text = if missing_parts_capped {
            format!("at least {missing_parts} parts MapInfo collections say they have aren't in the file")
        } else if missing_parts == 1 {
            "1 part a MapInfo collection says it has isn't in the file".to_string()
        } else {
            format!("{missing_parts} parts MapInfo collections say they have aren't in the file")
        };
        report.messages.push(crate::loss::Note::loss(DroppedGeometry, text));
    }
    if empty_objects > 0 {
        let subject = if empty_objects == 1 { "object was kept as a row" } else { "objects were kept as rows" };
        let possessive = if empty_objects == 1 { "its" } else { "their" };
        report.messages.push(crate::loss::Note::loss(
            DroppedGeometry,
            format!("{empty_objects} MapInfo {subject} without geometry because all {possessive} parts or rings were too short"),
        ));
    }
    // The objects after one that can't be read are left out.
    if let Some(e) = error {
        report.messages.push(crate::loss::Note::loss(crate::loss::LossCode::DroppedFeature, e));
    }
    if !columns.is_empty() && mid.is_none() {
        report.messages.push("no .mid file next to the .mif: the attributes are empty");
    }
    // The rows, one per object.
    let mut rows: Vec<Vec<String>> = Vec::new();
    if let Some(mid) = mid {
        let mid = mid.trim_start_matches('\u{feff}');
        let mut rdr = csv::ReaderBuilder::new().has_headers(false).flexible(true).delimiter(delimiter).from_reader(mid.as_bytes());
        // With one column, a blank line is a row with no value, which the reader passes over: those
        // before each record are counted from where the record before it ended. Rows past the last
        // object are counted and not kept.
        let mut given = 0usize;
        let blank = |at: u64| if columns.len() == 1 { usize::try_from(at).map_or(0, |start| blank_lines(mid, start)) } else { 0 };
        let mut record = csv::StringRecord::new();
        loop {
            crate::progress::check()?;
            let passed = blank(rdr.position().byte());
            // A record the reader rejects stays a row (empty), so the rows after it keep their objects.
            match rdr.read_record(&mut record) {
                Ok(true) => {}
                // Blank lines at the end are the last objects' rows; past those they only end the file.
                Ok(false) => {
                    given = given.saturating_add(passed.min(geoms.len().saturating_sub(given)));
                    break;
                }
                Err(_) => record.clear(),
            }
            given = given.saturating_add(passed).saturating_add(1);
            rows.resize_with(given.saturating_sub(1).min(geoms.len()), Vec::new);
            if rows.len() < geoms.len() {
                rows.push(record.iter().map(str::to_string).collect());
            }
        }
        if given != geoms.len() {
            report.messages.push(format!("the .mid has {given} rows for {} objects", geoms.len()));
        }
    }
    // The file's coordinates become the ones its `CoordSys` is about.
    if let Some([mx, my, dx, dy]) = moved {
        let mut too_far = 0usize;
        for g in &mut geoms {
            crate::progress::check()?;
            let Some(shape) = g else { continue };
            shape.for_each_coord_mut(|c| *c = Coord::new(c.x * mx + dx, c.y * my + dy));
            // The file's numbers are finite; what the clause makes of them may not be.
            if !shape.is_finite() {
                *g = None;
                too_far += 1;
            }
        }
        if too_far > 0 {
            let s = if too_far == 1 { "object was kept as a row" } else { "objects were kept as rows" };
            report.messages.push(crate::loss::Note::loss(
                DroppedGeometry,
                format!("{too_far} MapInfo {s} without geometry: the Transform clause gives coordinates too large to hold"),
            ));
        }
    }
    let fields: Vec<Field> = columns.iter().map(|(n, t)| Field::new(n.clone(), *t)).collect();
    let mut ds = Dataset::new(name, GeometryType::None, fields);
    let t = match crs {
        Some(Crs::LonLat) | None => None,
        Some(c) => match c.transformer() {
            Ok(t) => Some(t),
            Err(e) => {
                report.messages.push(crate::loss::Note::loss(
                    crate::loss::LossCode::AssumedCrs,
                    format!("the coordinate system: {e}; coordinates are kept as they are"),
                ));
                None
            }
        },
    };
    // Held as the file holds its coordinates, in its own system, when RustGIS converts it.
    if let (Some(_), Some(c)) = (&t, crs) {
        ds.held_in = c;
    }
    let (mut null_text, mut counts) = (Vec::new(), Counts::default());
    let generation = crate::raster::crs::grid_generation();
    for (k, g) in geoms.into_iter().enumerate() {
        crate::progress::check()?;
        let row = rows.get(k);
        let attrs = ds
            .fields
            .iter()
            .enumerate()
            .map(|(c, f)| {
                let text = row.and_then(|r| r.get(c)).map(String::as_str).unwrap_or("");
                if Value::is_null_marker(text) {
                    crate::source::null_text_at(&mut null_text, c);
                }
                value(text, f.ty, c, &mut counts)
            })
            .collect();
        ds.push_next(g, attrs);
    }
    // Kept as the file holds them; counted when they have no place in longitude/latitude, with
    // the layer's box there, on threads once there are many.
    if let (Some(t), Some(c)) = (&t, crs) {
        let counted = crate::ReadPlaces::by(&ds.features, |g| crate::io::places_lonlat(g, t))?;
        ds.features.keep_lonlat_extent(c, generation, counted.all);
        report.messages.extend(crate::io::kept_unplaced_note("objects", counted.unplaced, counted.placed == 0, c));
        report.messages.extend(crate::io::beyond_lonlat_note("objects", counted.beyond, c));
    }
    report.messages.extend(crate::source::null_text_note(&ds.fields, &null_text));
    report.unread_dates = crate::source::unread_dates_note(&ds.fields, &counts.unread);
    report.messages.extend(report.unread_dates.clone());
    report.rounded_dates = crate::source::rounded_dates_note(&ds.fields, &counts.rounded);
    report.messages.extend(report.rounded_dates.clone());
    ds.geometry_type = crate::io::dominant_type(&ds);
    Ok((ds, report))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An arc is the part of its box's ellipse between its angles, counterclockwise from the right.
    #[test]
    fn arcs_are_read_as_lines() {
        // Each with where it starts, passes at its middle and ends, and its number of points.
        let half = std::f64::consts::FRAC_1_SQRT_2;
        let tenth = 0.1_f64.to_radians();
        let hundred_tenth = 100.1_f64.to_radians();
        let start_280 = 280.0_f64.to_radians();
        let mid_5 = 5.0_f64.to_radians();
        let cases = [
            ("Arc 0 0 4 2 0 90", [(4.0, 1.0), (2.0 + 2.0 * half, 1.0 + half), (2.0, 2.0)], 19),
            // The box's corners in the other order are the same box.
            ("Arc 4 2 0 0 0 90", [(4.0, 1.0), (2.0 + 2.0 * half, 1.0 + half), (2.0, 2.0)], 19),
            // Past the right side.
            ("Arc 0 0 4 2 270 90", [(2.0, 0.0), (4.0, 1.0), (2.0, 2.0)], 37),
            ("Arc 0 0 4 2 0 360", [(4.0, 1.0), (0.0, 1.0), (4.0, 1.0)], 73),
            // A whole turn apart, not equal (whole and decimal angles alike, including ULP-shifted pairs).
            ("Arc 0 0 4 2 90 450", [(2.0, 2.0), (2.0, 0.0), (2.0, 2.0)], 73),
            (
                "Arc 0 0 4 2 0.1 360.1",
                [
                    (2.0 + 2.0 * tenth.cos(), 1.0 + tenth.sin()),
                    (2.0 - 2.0 * tenth.cos(), 1.0 - tenth.sin()),
                    (2.0 + 2.0 * tenth.cos(), 1.0 + tenth.sin()),
                ],
                73,
            ),
            (
                "Arc 0 0 4 2 100.1 460.1",
                [
                    (2.0 + 2.0 * hundred_tenth.cos(), 1.0 + hundred_tenth.sin()),
                    (2.0 - 2.0 * hundred_tenth.cos(), 1.0 - hundred_tenth.sin()),
                    (2.0 + 2.0 * hundred_tenth.cos(), 1.0 + hundred_tenth.sin()),
                ],
                73,
            ),
            // Angles a file shouldn't have are bounded too, keeping the endpoint angle accurate.
            ("Arc 0 0 4 2 -90 3600000090", [(2.0, 0.0), (4.0, 1.0), (2.0, 2.0)], 37),
            (
                "Arc 0 0 4 2 1000000000000000000 90",
                [(2.0 + 2.0 * start_280.cos(), 1.0 + start_280.sin()), (2.0 + 2.0 * mid_5.cos(), 1.0 + mid_5.sin()), (2.0, 2.0)],
                35,
            ),
            // Tiny forward arcs near 0° stay two points instead of becoming a full ellipse.
            ("Arc 0 0 4 2 -1e-14 0", [(4.0, 1.0), (4.0, 1.0), (4.0, 1.0)], 2),
            ("Arc 0 0 4 2 0 1e-14", [(4.0, 1.0), (4.0, 1.0), (4.0, 1.0)], 2),
        ];
        for (object, places, points) in cases {
            let mif = format!("Columns 1\nid Integer\nData\n{object}\n    Pen (1,2,0)\nPoint 9 9\n");
            let (ds, report) = read(&mif, Some("7\n8\n"), "arc").unwrap();
            let Some(Geometry::Line(parts)) = &ds.features[0].geometry else {
                panic!("{object}: {:?}", ds.features[0].geometry);
            };
            assert_eq!((parts.len(), parts[0].len()), (1, points), "{object}");
            if points == 73 {
                assert_eq!(parts[0].first(), parts[0].last(), "{object}: full turn closes exactly");
            }
            for (at, (x, y)) in [0, points / 2, points - 1].into_iter().zip(places) {
                let c = parts[0][at];
                assert!((c.x - x).abs() < 1e-9 && (c.y - y).abs() < 1e-9, "{object}: {c:?} at {at}, not {x} {y}");
            }
            assert_eq!(ds.features[1].geometry, Some(Geometry::Point(Coord::new(9.0, 9.0))));
            assert!(report.messages.is_empty(), "{object}: {:?}", report.messages);
        }
    }

    /// An ellipse's ring ends on the very point it starts at, wherever its middle is.
    #[test]
    fn an_ellipse_is_a_closed_ring() {
        for object in ["Ellipse -4 -2 4 2", "Ellipse 0 0 4 2", "Ellipse -500000 -300000 500000 300001"] {
            let mif = format!("Columns 1\nid Integer\nData\n{object}\n    Pen (1,2,0)\n    Brush (1,0)\n");
            let (ds, report) = read(&mif, Some("7\n"), "ellipse").unwrap();
            let Some(Geometry::Polygon(polys)) = &ds.features[0].geometry else {
                panic!("{object}: {:?}", ds.features[0].geometry);
            };
            let ring = &polys[0][0];
            assert_eq!(ring.len(), 73, "{object}");
            assert_eq!(ring.first(), ring.last(), "{object}");
            assert!(report.messages.is_empty(), "{object}: {:?}", report.messages);
        }
    }

    /// Boxes near the largest number, whose corners' sum or difference is past it, are drawn in them.
    #[test]
    fn ellipses_and_arcs_of_large_boxes_are_finite() {
        let mif = "Columns 1\nid Integer\nData\nEllipse 1.5e308 0 1.7e308 2\nEllipse -1.7e308 0 1.7e308 2\n\
                   Arc 1.5e308 0 1.7e308 2 0 90\nArc 0 0 4 2 -1e308 1e308\n";
        let (ds, report) = read(mif, Some("1\n2\n3\n4\n"), "far").unwrap();
        let points = |i: usize| match &ds.features[i].geometry {
            Some(Geometry::Polygon(polys)) => polys[0][0].clone(),
            Some(Geometry::Line(parts)) => parts[0].clone(),
            other => panic!("{i}: {other:?}"),
        };
        for (i, (left, right)) in [(1.5e308, 1.7e308), (-1.7e308, 1.7e308), (1.5e308, 1.7e308), (0.0, 4.0)].into_iter().enumerate() {
            let points = points(i);
            assert!(points.iter().all(|c| c.is_finite() && c.x >= left && c.x <= right), "{i}: {points:?}");
        }
        assert_eq!((points(0)[0], points(1)[36].x), (Coord::new(1.7e308, 1.0), -1.7e308));
        assert!(report.messages.is_empty(), "{:?}", report.messages);
    }

    /// The retained object and MID row stay aligned when geometry or one component is omitted.
    #[test]
    fn omitted_geometry_is_said() {
        let cases = [
            (
                "Arc 0 0 2 2 90 90",
                "1 MapInfo arc object was kept as a row without geometry",
                "2 MapInfo arc objects were kept as rows without geometry",
                None,
            ),
            (
                "Text \"Label\" 0 0 1 1",
                "1 MapInfo text object was kept as a row without its position or text",
                "2 MapInfo text objects were kept as rows without their position or text",
                None,
            ),
            (
                "Pline Multiple 2 2 0 0 1 1 1 5 5",
                "1 MapInfo line part with fewer than two coordinates was omitted",
                "2 MapInfo line parts with fewer than two coordinates were omitted",
                Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 1.0)]])),
            ),
            (
                "Region 2 4 0 0 4 0 4 4 0 0 2 1 1 2 2",
                "1 MapInfo polygon ring with fewer than four coordinates after closure was omitted",
                "2 MapInfo polygon rings with fewer than four coordinates after closure were omitted",
                Some(Geometry::Polygon(vec![vec![vec![
                    Coord::new(0.0, 0.0),
                    Coord::new(4.0, 0.0),
                    Coord::new(4.0, 4.0),
                    Coord::new(0.0, 0.0),
                ]]])),
            ),
        ];
        for (object, message, repeated_message, geometry) in cases {
            let mif = format!("Version 300\nCoordSys Earth Projection 1, 104\nColumns 1\nid Integer\nData\n{object}\nPoint 9 9\n");
            let (ds, report) = read(&mif, Some("7\n8\n"), "parts").unwrap();
            assert_eq!(ds.features.len(), 2);
            assert_eq!(ds.features[0].geometry, geometry);
            assert_eq!(ds.features[0].attrs, vec![Value::Int(7)]);
            assert_eq!(ds.features[1].geometry, Some(Geometry::Point(Coord::new(9.0, 9.0))));
            assert_eq!(ds.features[1].attrs, vec![Value::Int(8)]);
            assert_eq!(report.skipped, 0);
            assert_eq!(report.messages.texts().collect::<Vec<_>>(), [message]);
            let code =
                if message.contains("polygon ring") { crate::loss::LossCode::DroppedRing } else { crate::loss::LossCode::DroppedGeometry };
            assert_eq!(report.messages[0].loss, Some(code), "{message}");
            let mif = format!("Columns 1\nid Integer\nData\n{object}\n{object}\n");
            let (twice, report) = read(&mif, Some("7\n8\n"), "twice").unwrap();
            assert_eq!(twice.features.len(), 2);
            assert_eq!(twice.features[0].geometry, geometry);
            assert_eq!(twice.features[1].geometry, geometry);
            assert_eq!(report.messages.texts().collect::<Vec<_>>(), [repeated_message]);
        }
        let (_, clean) =
            read("Columns 1\nid Integer\nData\nPline 2 0 0 1 1\nRegion 1 3 0 0 4 0 4 4\nNone", Some("1\n2\n3"), "clean").unwrap();
        assert!(clean.messages.is_empty(), "{clean:?}");
    }

    /// A `Collection` is one object, with one row: it keeps its first part's kind and says so when it
    /// had others, and the objects after it are read.
    #[test]
    fn a_collection_is_one_object() {
        let region = "Region 1\n4\n0 0\n4 0\n4 4\n0 0\nPen (1,2,0)\nBrush (2,255,255)\nCenter 2 1\n";
        let line = "Pline 2\n0 0\n1 1\nPen (1,2,0)\n";
        let points = "Multipoint 2\n5 5\n6 6\nSymbol (35,0,12)\n";
        let polygon =
            Geometry::Polygon(vec![vec![vec![Coord::new(0.0, 0.0), Coord::new(4.0, 0.0), Coord::new(4.0, 4.0), Coord::new(0.0, 0.0)]]]);
        let one = "1 MapInfo collection kept only its first kind of geometry (points, lines or polygons)";
        for (object, kept, said) in [
            (format!("Collection 3\n{region}{line}{points}"), Some(polygon.clone()), vec![one]),
            (format!("Collection 1\n{region}"), Some(polygon.clone()), vec![]),
            (format!("Collection 1\n{line}"), Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 1.0)]])), vec![]),
            ("Collection 0\n".into(), None, vec![]),
            // More than one part of a kind: all are kept.
            (
                format!("Collection 3\n{points}{line}{points}"),
                Some(Geometry::MultiPoint(vec![Coord::new(5.0, 5.0), Coord::new(6.0, 6.0), Coord::new(5.0, 5.0), Coord::new(6.0, 6.0)])),
                vec![one],
            ),
            (
                format!("Collection 2\n{line}{line}"),
                Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 1.0)]; 2])),
                vec![],
            ),
            (format!("Collection 2\n{region}"), Some(polygon.clone()), vec!["1 part a MapInfo collection says it has isn't in the file"]),
            // A short part beside a usable one doesn't make the collection an empty object.
            (
                format!("Collection 2\nPline 1\n0 0\n{region}"),
                Some(polygon.clone()),
                vec!["1 MapInfo line part with fewer than two coordinates was omitted"],
            ),
        ] {
            for (last, objects) in [(false, format!("{object}Point 9 9\n")), (true, format!("Point 9 9\n{object}"))] {
                let mif = format!("Columns 1\nid Integer\nData\n{objects}");
                let (ds, report) = read(&mif, Some("7\n8\n"), "c").unwrap();
                assert_eq!(ds.features.len(), 2, "{objects}");
                assert_eq!(ds.features[usize::from(last)].geometry, kept, "{objects}");
                assert_eq!(ds.features[usize::from(last)].attrs, vec![Value::Int(if last { 8 } else { 7 })], "{objects}");
                assert_eq!(ds.features[usize::from(!last)].geometry, Some(Geometry::Point(Coord::new(9.0, 9.0))), "{objects}");
                assert_eq!(ds.features[usize::from(!last)].attrs, vec![Value::Int(if last { 7 } else { 8 })], "{objects}");
                assert_eq!(report.messages.texts().collect::<Vec<_>>(), said, "{objects}");
                assert!(report.messages.iter().all(|m| m.loss == Some(crate::loss::LossCode::DroppedGeometry)));
            }
        }
        // A collection whose parts are all too short counts as one empty object, not one per part.
        let mif = "Columns 1\nid Integer\nData\nCollection 2\nPline 1\n0 0\nRegion 1\n2\n0 0\n1 1\nPoint 9 9\n";
        let (ds, report) = read(mif, Some("7\n8\n"), "c").unwrap();
        assert_eq!(ds.features.len(), 2);
        assert!(ds.features[0].geometry.is_none());
        assert_eq!(ds.features[0].attrs, vec![Value::Int(7)]);
        assert_eq!(ds.features[1].geometry, Some(Geometry::Point(Coord::new(9.0, 9.0))));
        assert_eq!(ds.features[1].attrs, vec![Value::Int(8)]);
        assert_eq!(
            report.messages.texts().collect::<Vec<_>>(),
            [
                "1 MapInfo line part with fewer than two coordinates was omitted",
                "1 MapInfo polygon ring with fewer than four coordinates after closure was omitted",
                "1 MapInfo object was kept as a row without geometry because all its parts or rings were too short",
            ]
        );
        // Counts no file could hold are said as a lower bound, not added past what a number holds.
        let huge = usize::MAX;
        let (ds, report) = read(&format!("Data\nCollection {huge}\nCollection {huge}\nPoint 1 1\n"), None, "c").unwrap();
        assert_eq!(ds.features.len(), 3);
        assert_eq!(
            report.messages.texts().collect::<Vec<_>>(),
            [format!("at least {huge} parts MapInfo collections say they have aren't in the file")]
        );
        // A part that can't be read is said as the collection.
        let (ds, report) = read(&format!("Data\nPoint 1 1\nCollection 2\n{region}Pline 2 0 x\nPoint 2 2\n"), None, "c").unwrap();
        assert_eq!(ds.features.len(), 1);
        assert!(report.messages.iter().any(|m| m.contains("object 2 (PLINE in a Collection) couldn't be read")), "{:?}", report.messages);
    }

    /// An object that can't be read ends the read: the objects after it are left out, said as
    /// dropped features.
    #[test]
    fn the_objects_after_one_that_cant_be_read_are_said_left_out() {
        let (_, report) = read("Columns 1\nid Integer\nData\nPoint 0 0\nRegion x\nPoint 1 1\n", Some("1\n2\n3\n"), "cut").unwrap();
        let note = report.messages.iter().find(|m| m.contains("the objects after it are left out")).unwrap();
        assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedFeature), "{:?}", report.messages);
    }

    /// A row stays aligned even when all of its short line parts or polygon rings disappear.
    #[test]
    fn all_short_parts_keep_rows_and_report_missing_geometry() {
        for (object, part_note) in [
            ("Pline Multiple 1 1 1 1", "1 MapInfo line part with fewer than two coordinates was omitted"),
            ("Region 1 2 0 0 1 1", "1 MapInfo polygon ring with fewer than four coordinates after closure was omitted"),
        ] {
            let mif = format!("Version 300\nCoordSys Earth Projection 1, 104\nColumns 1\nid Integer\nData\n{object}\nPoint 9 9\n");
            let (ds, report) = read(&mif, Some("7\n8\n"), "parts").unwrap();
            assert_eq!(ds.features.len(), 2);
            assert!(ds.features[0].geometry.is_none());
            assert_eq!(ds.features[0].attrs, [Value::Int(7)]);
            assert_eq!(ds.features[1].geometry, Some(Geometry::Point(Coord::new(9., 9.))));
            assert_eq!(ds.features[1].attrs, [Value::Int(8)]);
            assert_eq!(report.skipped, 0);
            assert_eq!(
                report.messages.texts().collect::<Vec<_>>(),
                [part_note, "1 MapInfo object was kept as a row without geometry because all its parts or rings were too short",]
            );
            assert_eq!(report.messages[1].loss, Some(crate::loss::LossCode::DroppedGeometry));
        }
    }

    const MIF: &str = "Version 300\nCharset \"WindowsLatin1\"\nDelimiter \",\"\nCoordSys Earth Projection 1, 104\nColumns 3\n  name Char(20)\n  pop Integer\n  area Decimal(10,2)\nData\n\nPoint 10 20\n    Symbol (35,0,12)\nPline 3\n10 20\n11 21\n12 20\n    Pen (1,2,0)\nRegion 2\n  5\n0 0\n10 0\n10 10\n0 10\n0 0\n  4\n2 2\n4 2\n3 4\n2 2\n    Pen (1,2,0)\n    Brush (2,16777215,16777215)\n    Center 5 5\nPline Multiple 2\n  2\n0 0\n1 1\n  2\n2 2\n3 3\nText \"Hello world\"\n 1 1 2 2\nNone\nRect 0 0 1 1\n";
    const MID: &str = "\"A\",1,1.5\n\"B, c\",2,2.5\n\"C\",3,3.5\n\"D\",4,4.5\n\"E\",5,5.5\n\"F\",6,6.5\n\"G\",7,7.5\n";

    #[test]
    fn integer_source_numbers_are_not_truncated_or_clamped() {
        let mif = "Version 300\nCoordSys Earth Projection 1, 104\nColumns 1\n n Integer\nData\nPoint 0 0\nPoint 1 1\nPoint 2 2\n";
        let (ds, report) = read(mif, Some("2.7\n1e30\n3\n"), "numbers").unwrap();
        assert_eq!(ds.fields[0].ty, FieldType::Integer);
        assert_eq!(ds.value(0, 0), &Value::Float(2.7));
        assert_eq!(ds.value(1, 0), &Value::Float(1e30));
        assert_eq!(ds.value(2, 0), &Value::Int(3));
        assert!(report.messages.is_empty(), "{:?}", report.messages);
    }

    /// `.mid` text read as the file has it (#2059): spaces kept, `<Null>` null and counted.
    #[test]
    fn mid_text_keeps_its_spaces_and_counts_null_markers() {
        let mif = "Version 300\nDelimiter \",\"\nCoordSys Earth Projection 1, 104\nColumns 2\n code Char(8)\n n Integer\nData\nPoint 0 0\nPoint 1 1\n";
        let (ds, report) = read(mif, Some("\" 2535 \", 7 \n\"<Null>\",8\n"), "t").unwrap();
        assert_eq!(ds.value(0, 0), &Value::Text(" 2535 ".into()));
        assert_eq!(ds.value(0, 1), &Value::Int(7));
        assert_eq!(ds.value(1, 0), &Value::Null);
        assert_eq!(report.messages.texts().collect::<Vec<_>>(), ["1 value written as Null was read as empty, in 'code'"]);
        assert_eq!(report.messages[0].loss, Some(crate::loss::LossCode::AssumedNullMarker));
        let (_, clean) = read(mif, Some("\" 2535 \", 7 \n\"b\",8\n"), "t").unwrap();
        assert!(clean.messages.is_empty(), "no marker, no notice: {:?}", clean.messages);
    }

    /// Date, DateTime and Logical columns are read as what they are; a value that isn't one is empty
    /// and counted.
    #[test]
    fn dates_and_logicals_keep_their_types() {
        let mif = "Version 900\nDelimiter \",\"\nColumns 4\n day Date\n at DateTime\n open Logical\n clock Time\nData\nPoint 0 0\nPoint 1 1\nPoint 2 2\n";
        let (ds, report) = read(mif, Some("20260305,20260305143000250,T,143000250\n2026-03-05,20260305,F,\n,,,\n"), "t").unwrap();
        assert_eq!(
            ds.fields.iter().map(|f| f.ty).collect::<Vec<_>>(),
            [FieldType::Date, FieldType::DateTime, FieldType::Boolean, FieldType::Text]
        );
        let day = crate::date::Date::from_ymd(2026, 3, 5).unwrap();
        let at = |text: &str| Value::DateTime(crate::date::DateTime::parse(text).unwrap());
        assert_eq!(ds.features[0].attrs[..3], [Value::Date(day), at("2026-03-05T14:30:00.250"), Value::Bool(true)]);
        assert_eq!(ds.features[1].attrs[..3], [Value::Date(day), at("2026-03-05"), Value::Bool(false)]);
        assert_eq!(ds.features[2].attrs, vec![Value::Null; 4]);
        assert!(report.messages.is_empty(), "{:?}", report.messages);

        let (ds, report) = read(mif, Some("20260230,20260305250000,maybe,\n0,2026030514,T,\n20260305,20260305,F,\n"), "t").unwrap();
        assert_eq!(ds.features[0].attrs[..3], [Value::Null, Value::Null, Value::Null]);
        assert_eq!(ds.features[1].attrs[..3], [Value::Null, Value::Null, Value::Bool(true)]);
        assert_eq!(report.messages.len(), 1, "{:?}", report.messages);
        assert_eq!(report.messages[0].loss, Some(crate::loss::LossCode::DroppedValue));
        assert!(report.messages[0].contains("5 values"), "{:?}", report.messages);

        // no milliseconds, zeros for an empty date, and a year padded with spaces
        let (ds, report) = read(mif, Some("00000000,20260305143000,T,\n   10101,00000000000000,T,\n,,,\n"), "t").unwrap();
        assert_eq!(ds.features[0].attrs[..2], [Value::Null, at("2026-03-05T14:30:00")]);
        assert_eq!(ds.features[1].attrs[..2], [Value::Date(crate::date::Date::from_ymd(1, 1, 1).unwrap()), Value::Null]);
        assert!(report.messages.is_empty(), "{:?}", report.messages);

        // digits past the microsecond are rounded, and said
        let (ds, report) = read(mif, Some(",2026-03-05T14:30:00.1234567,T,\n,,,\n,,,\n"), "t").unwrap();
        assert_eq!(ds.features[0].attrs[1], at("2026-03-05T14:30:00.123457"));
        assert_eq!(report.messages.len(), 1, "{:?}", report.messages);
        assert!(report.messages[0].loss.is_some() && report.messages[0].contains("1 date-time"), "{:?}", report.messages);
    }

    #[test]
    fn widths_with_spaces_and_bad_mid_rows() {
        // `Decimal (10, 2)` is one column; a .mid record the reader rejects keeps its place.
        let mif = "Version 300\nDelimiter \",\"\nCoordSys Earth Projection 1, 104\nColumns 2\n  area Decimal (10, 2)\n  name Char (8)\nData\nPoint 1 1\nPoint 2 2\nPoint 3 3\n";
        let mid = "1.5,\"a\"\n2.5,\"b\" x\"\n3.5,\"c\"\n";
        let (ds, _) = read(mif, Some(mid), "t").unwrap();
        assert_eq!(ds.fields.len(), 2);
        assert_eq!(ds.fields[0].ty, FieldType::Double);
        assert_eq!(ds.features.len(), 3);
        assert_eq!(ds.features[2].attrs[1], crate::Value::Text("c".into()));
    }

    /// A blank line of a one-column `.mid` is a row with no value: passed over, it gave every object
    /// after it the next one's.
    #[test]
    fn a_blank_mid_line_is_a_row() {
        let mif = |columns: &str| format!("Delimiter \",\"\nColumns {columns}\nData\nPoint 0 0\nPoint 1 1\nPoint 2 2\n");
        let one = |mid: &str| {
            let (ds, report) = read(&mif("1\n n Integer"), Some(mid), "t").unwrap();
            (
                (0..3).map(|k| ds.features[k].attrs[0].clone()).collect::<Vec<_>>(),
                report.messages.texts().map(str::to_string).collect::<Vec<_>>(),
            )
        };
        for mid in ["1\n\n3\n", "1\r\n\r\n3\r\n", "1\r\r3\r", "1\n\n3", "1\n\n3\n\n\n", "1\n\"\"\n3\n"] {
            assert_eq!(one(mid), (vec![Value::Int(1), Value::Null, Value::Int(3)], vec![]), "{mid:?}");
        }
        assert_eq!(one("\n\n3\n").0, [Value::Null, Value::Null, Value::Int(3)]);
        assert_eq!(one("\u{feff}1\n\n3\n").0, [Value::Int(1), Value::Null, Value::Int(3)]);
        assert_eq!(one("1\n\n\n"), (vec![Value::Int(1), Value::Null, Value::Null], vec![]));
        assert_eq!(one("1\n2\n3\n\"\"\n").1, ["the .mid has 4 rows for 3 objects"]);
        assert_eq!(one("1\n2\n3\n\n\n5\n").1, ["the .mid has 6 rows for 3 objects"]);
        assert_eq!(one("1\n2\n"), (vec![Value::Int(1), Value::Int(2), Value::Null], vec!["the .mid has 2 rows for 3 objects".into()]));
        // A blank line in quoted text is the text's.
        let (ds, _) = read(&mif("1\n t Char(9)"), Some("\"a\n\nb\"\n\nc\n"), "t").unwrap();
        assert_eq!(
            (0..3).map(|k| ds.features[k].attrs[0].clone()).collect::<Vec<_>>(),
            [Value::Text("a\n\nb".into()), Value::Null, Value::Text("c".into())]
        );
        // So is a quote inside text that isn't quoted.
        let (ds, _) = read(&mif("1\n t Char(9)"), Some("5\" pipe\n\n\"a\n\nb\"\n"), "t").unwrap();
        assert_eq!(
            (0..3).map(|k| ds.features[k].attrs[0].clone()).collect::<Vec<_>>(),
            [Value::Text("5\" pipe".into()), Value::Null, Value::Text("a\n\nb".into())]
        );
        // With more columns a row holds its delimiters, so a blank line isn't one.
        let (ds, report) = read(&mif("2\n a Integer\n b Integer"), Some("1,2\n\n,\n5,6\n"), "t").unwrap();
        assert_eq!((&ds.features[1].attrs[0], &ds.features[2].attrs[1]), (&Value::Null, &Value::Int(6)));
        assert!(report.messages.is_empty(), "{:?}", report.messages);
        let (_, report) = read(&mif("2\n a Integer\n b Integer"), Some("1,2\n3,4\n5,6\n,\n"), "t").unwrap();
        assert_eq!(report.messages.texts().collect::<Vec<_>>(), ["the .mid has 4 rows for 3 objects"]);
    }

    #[test]
    fn reads_objects_and_rows() {
        let (ds, rep) = read(MIF, Some(MID), "t").unwrap();
        assert_eq!(ds.features.len(), 7, "{:?}", rep.messages);
        assert_eq!(
            ds.fields.iter().map(|f| (f.name.as_str(), f.ty)).collect::<Vec<_>>(),
            [("name", FieldType::Text), ("pop", FieldType::Integer), ("area", FieldType::Double)]
        );
        assert_eq!(ds.features[0].geometry, Some(Geometry::Point(Coord::new(10.0, 20.0))));
        assert_eq!(ds.features[1].attrs[0], Value::Text("B, c".into()));
        assert!(
            matches!(&ds.features[2].geometry, Some(Geometry::Polygon(p)) if p.len() == 1 && p[0].len() == 2),
            "the inner ring is a hole"
        );
        assert!(matches!(&ds.features[3].geometry, Some(Geometry::Line(l)) if l.len() == 2));
        assert!(ds.features[4].geometry.is_none() && ds.features[5].geometry.is_none(), "text and none");
        assert!(matches!(&ds.features[6].geometry, Some(Geometry::Polygon(_))));
        assert_eq!(rep.messages.texts().collect::<Vec<_>>(), ["1 MapInfo text object was kept as a row without its position or text"]);
    }

    #[test]
    fn islands_and_latin1() {
        // Land, a lake in it, an island in the lake: two polygons, the land with one hole.
        let sq = |c: f64, r: f64| {
            format!("5\n{} {}\n{} {}\n{} {}\n{} {}\n{} {}\n", c - r, c - r, c + r, c - r, c + r, c + r, c - r, c + r, c - r, c - r)
        };
        let mif = format!(
            "Version 300\nCharset \"WindowsLatin1\"\nColumns 1\n  name Char(10)\nData\nRegion 3\n{}{}{}",
            sq(0.0, 10.0),
            sq(0.0, 5.0),
            sq(0.0, 2.0)
        );
        let mid = b"\"Caf\xe9 \x80\"\n";
        let (ds, _) = read_bytes(mif.as_bytes(), Some(mid), "t").unwrap();
        let Some(Geometry::Polygon(p)) = &ds.features[0].geometry else { panic!() };
        assert_eq!(p.len(), 2, "the island is a polygon of its own");
        assert_eq!(p[0].len(), 2, "the land has the lake as its hole");
        assert_eq!(ds.features[0].attrs[0], Value::Text("Café €".into()));
    }

    #[test]
    fn projected_and_broken() {
        let utm = "Version 300\nCoordSys Earth Projection 8, 104, \"m\", 15, 0, 0.9996, 500000, 0\nColumns 1\n  id Integer\nData\nPoint 500000 4649776\nPoint 500100 x\n";
        let (ds, rep) = read(utm, None, "u").unwrap();
        // Held in its own system; placed in longitude/latitude.
        let ds = ds.in_lonlat().unwrap().into_owned();
        let Some(Geometry::Point(c)) = &ds.features[0].geometry else { panic!() };
        assert!((c.x - 15.0).abs() < 1e-6 && (c.y - 42.0).abs() < 0.01, "{c:?}");
        assert_eq!(ds.features.len(), 1);
        assert!(rep.messages.iter().any(|m| m.contains("object 2")));
        assert!(rep.messages.iter().any(|m| m.contains(".mid")));
        assert!(read("Version 300\nColumns 1\n x Integer\n", None, "x").is_err(), "no DATA");
        assert!(read("Version 300\nColumns 99999\nData\n", None, "x").is_err());
        let (_, rep) = read("CoordSys NonEarth Units \"m\" Bounds (0, 0) (10, 10)\nData\nPoint 1 1\n", None, "n").unwrap();
        assert!(
            rep.messages.iter().any(|m| m.contains("non-earth") && m.loss == Some(crate::loss::LossCode::AssumedCrs)),
            "{:?}",
            rep.messages
        );
        for cut in (0..MIF.len()).step_by(7) {
            let _ = read(MIF.get(..cut).unwrap_or(""), Some(MID), "t");
        }
        assert!(read("Data\nRegion 999999999999\n", None, "x").is_ok(), "a huge count is an error message, not an allocation");
    }

    /// A `Transform` clause multiplies, then moves, every coordinate; a zero leaves its part alone.
    #[test]
    fn a_transform_clause_moves_the_coordinates() {
        let read_clause = |clause: &str| {
            let mif =
                format!("CoordSys Earth Projection 1, 104\n{clause}\nColumns 1\n id Integer\nData\nPoint 71 42\nPline 2 70 40 72 44\n");
            let (ds, report) = read(&mif, Some("1\n2\n"), "t").unwrap();
            let Some(Geometry::Point(at)) = ds.features[0].geometry else { panic!() };
            let Some(Geometry::Line(line)) = ds.features[1].geometry.clone() else { panic!() };
            ((at.x, at.y), (line[0][1].x, line[0][1].y), report)
        };
        for (clause, point, end) in [
            // The format's own example: west longitudes written as positive numbers.
            ("Transform -1,0,0,0", (-71.0, 42.0), (-72.0, 44.0)),
            ("Transform -1, 0.5, 10, -1", (-61.0, 20.0), (-62.0, 21.0)),
            ("Transform 0 0 1 2", (72.0, 44.0), (73.0, 46.0)),
            ("", (71.0, 42.0), (72.0, 44.0)),
        ] {
            let (at, last, report) = read_clause(clause);
            assert_eq!((at, last), (point, end), "{clause}");
            assert!(report.messages.is_empty(), "{clause}: {:?}", report.messages);
        }
        for clause in ["Transform -1,x,0,0", "Transform", "Transform -1", "Transform 1,2", "Transform 1,2,3", "Transform 1,1,0,0,5"] {
            let (at, _, report) = read_clause(clause);
            assert_eq!(at, (71.0, 42.0), "{clause}");
            assert_eq!(report.messages.iter().map(|m| m.loss).collect::<Vec<_>>(), [Some(crate::loss::LossCode::AssumedCrs)], "{clause}");
        }
    }

    /// A multiplier that takes a coordinate past what an `f64` holds loses that geometry, said once.
    #[test]
    fn a_transform_past_the_largest_number_is_said() {
        let mif = "Transform 1e308,1,0,0\nColumns 1\n id Integer\nData\nPoint 71 42\nPoint 0 1\n";
        let (ds, report) = read(mif, Some("1\n2\n"), "t").unwrap();
        assert_eq!(ds.features[0].geometry, None);
        assert_eq!(ds.features[0].attrs, [Value::Int(1)]);
        assert_eq!(ds.features[1].geometry, Some(Geometry::Point(Coord::new(0.0, 1.0))));
        assert_eq!(
            report.messages.texts().collect::<Vec<_>>(),
            ["1 MapInfo object was kept as a row without geometry: the Transform clause gives coordinates too large to hold"]
        );
        assert_eq!(report.messages[0].loss, Some(crate::loss::LossCode::DroppedGeometry));
    }

    #[test]
    fn units_and_datums() {
        // The same point in feet: the false easting is in feet too, and PROJ wants metres.
        let ft = "CoordSys Earth Projection 8, 104, \"ft\", 15, 0, 0.9996, 1640416.6667, 0\nData\nPoint 1640416.6667 15255170.6\n";
        let (ds, rep) = read(ft, None, "f").unwrap();
        let ds = ds.in_lonlat().unwrap().into_owned();
        let Some(Geometry::Point(c)) = &ds.features[0].geometry else { panic!("{rep:?}") };
        assert!((c.x - 15.0).abs() < 1e-6 && (c.y - 42.0).abs() < 0.01, "{c:?}");
        // A datum not read keeps the coordinates as they are, and says so.
        let custom = "CoordSys Earth Projection 8, 999, 4, 1, 2, 3, \"m\", 15, 0, 0.9996, 500000, 0\nData\nPoint 500000 4649776\n";
        let (ds, rep) = read(custom, None, "c").unwrap();
        assert_eq!(ds.features[0].geometry, Some(Geometry::Point(Coord::new(500000.0, 4649776.0))));
        assert!(rep.messages.iter().any(|m| m.contains("datum 999")), "{rep:?}");
    }

    /// Longitude/latitude keeps the datum its `CoordSys` names, and one that isn't read is said.
    #[test]
    fn longitude_latitude_keeps_its_datum() {
        let read = |coordsys: &str| read(&format!("CoordSys {coordsys}\nData\nPoint -100 40\n"), None, "d").unwrap();
        let placed = |ds: Dataset| match ds.in_lonlat().unwrap().features[0].geometry {
            Some(Geometry::Point(c)) => c,
            ref other => panic!("{other:?}"),
        };
        for (datum, crs) in [(104, Crs::LonLat), (33, Crs::LonLat), (62, Crs::Epsg(4267)), (74, Crs::LonLat), (116, Crs::LonLat)] {
            let (ds, report) = read(&format!("Earth Projection 1, {datum}"));
            assert_eq!(ds.held_in, crs, "datum {datum}");
            assert!(report.messages.is_empty(), "datum {datum}: {:?}", report.messages);
            // As the file holds it, whatever its datum.
            assert_eq!(ds.features[0].geometry, Some(Geometry::Point(Coord::new(-100.0, 40.0))), "datum {datum}");
        }
        // NAD27 is tens of metres from WGS 84 there (0.0004 degrees of longitude is 34 m).
        let nad27 = placed(read("Earth Projection 1, 62").0);
        assert!((nad27.x + 100.0).abs() > 3e-4 && (nad27.x + 100.0).abs() < 6e-4, "{nad27:?}");
        for datum in [28, 157] {
            let (ds, report) = read(&format!("Earth Projection 1, {datum}"));
            assert_eq!(ds.held_in, Crs::LonLat, "datum {datum}");
            let note = report.messages.iter().find(|m| m.contains(&format!("datum {datum} isn't read"))).unwrap();
            assert_eq!(note.loss, Some(crate::loss::LossCode::AssumedCrs), "datum {datum}");
        }
    }

    /// Web Mercator (datum 157) and GDA94 (116) are read, and an `Affine` clause, which moves every
    /// coordinate, isn't passed over.
    #[test]
    fn web_mercator_gda94_and_affine_systems() {
        let read = |coordsys: &str, at: &str| read(&format!("CoordSys {coordsys}\nData\nPoint {at}\n"), None, "w").unwrap();
        let placed = |ds: Dataset| match ds.in_lonlat().unwrap().features[0].geometry {
            Some(Geometry::Point(c)) => c,
            ref other => panic!("{other:?}"),
        };
        let (ds, report) = read("Earth Projection 10, 157, \"m\", 0", "1113194.9079327357 5621521.486192066");
        assert_eq!(ds.held_in, Crs::WebMercator);
        assert!(report.messages.is_empty(), "{:?}", report.messages);
        let at = placed(ds);
        assert!((at.x - 10.0).abs() < 1e-9 && (at.y - 45.0).abs() < 1e-9, "{at:?}");
        // MGA zone 55's central meridian, 10,000 km south of its false northing.
        let (ds, report) = read("Earth Projection 8, 116, \"m\", 147, 0, 0.9996, 500000, 10000000", "500000 5823955");
        assert!(report.messages.is_empty(), "{:?}", report.messages);
        let at = placed(ds);
        assert!((at.x - 147.0).abs() < 1e-9 && (at.y + 37.7).abs() < 0.1, "{at:?}");
        for coordsys in [
            "Earth Projection 8, 104, \"m\", 15, 0, 0.9996, 500000, 0 Affine Units \"m\", 1, 0, 1000, 0, 1, 2000",
            "Earth Projection 1, 104 Affine Units \"degree\", 1, 0, 1, 0, 1, 2",
            "Earth Projection 10, 157, \"km\", 0",
            "Earth Projection 10, 157, \"m\", 9",
            "Earth Projection 10, 157, \"m\", x",
            "Earth Projection 10, 157, \"m\"",
        ] {
            let (ds, report) = read(coordsys, "1 2");
            assert_eq!(ds.features[0].geometry, Some(Geometry::Point(Coord::new(1.0, 2.0))));
            assert_eq!(report.messages.iter().map(|m| m.loss).collect::<Vec<_>>(), [Some(crate::loss::LossCode::AssumedCrs)], "{coordsys}");
        }
    }

    #[test]
    fn many_rings_are_polygons_of_their_own() {
        let ring = |x: f64| vec![Coord::new(x, 0.0), Coord::new(x + 0.5, 0.0), Coord::new(x, 0.5), Coord::new(x, 0.0)];
        let rings: Vec<Vec<Coord>> = (0..MAX_NESTED_RINGS + 1).map(|i| ring(i as f64)).collect();
        let Some(Geometry::Polygon(p)) = region(rings) else { panic!() };
        assert_eq!(p.len(), MAX_NESTED_RINGS + 1);
        // Below the cap, a ring inside another is still its hole.
        let outer = vec![Coord::new(0.0, 0.0), Coord::new(10.0, 0.0), Coord::new(10.0, 10.0), Coord::new(0.0, 10.0), Coord::new(0.0, 0.0)];
        let Some(Geometry::Polygon(p)) = region(vec![ring(20.0), ring(2.0), outer]) else { panic!() };
        assert_eq!(p.iter().map(Vec::len).collect::<Vec<_>>(), vec![2, 1]);
    }
}
