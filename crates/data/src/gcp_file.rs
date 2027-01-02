//! Control point files (#5207): the text of QGIS's `.points`, an IIIF Georeference Annotation and a plain CSV/TXT,
//! read into points and written from them. Pure text in, text out: the program picks the file, so the browser and
//! the command line reach it as well.
//!
//! The `.points` layout is the one QGIS 4.4 wrote in three files (degrees, a projected system, a point switched
//! off): `#CRS: ` and the target system as WKT, a header `mapX,mapY,sourceX,sourceY,enable,dX,dY,residual`, then a
//! row each, `sourceY` being the row with its sign changed. The IIIF layout is the Georeferencing extension 1.0.

use serde_json::{Value, json};

use crate::loss::{LossCode, Note};
use crate::raster::Crs;

/// The most points a file gives or takes: what a fit takes.
pub const MAX_POINTS: usize = 1000;

/// The largest text read: a file of a thousand points is a few hundred kilobytes.
pub const MAX_BYTES: usize = 8 << 20;

/// The largest IIIF annotation read: it is parsed whole, so it is bounded closer than the line-read tables.
pub const MAX_IIIF_BYTES: usize = 2 << 20;

const IIIF_GEOREF_CONTEXT: &str = "http://iiif.io/api/extension/georef/1/context.json";
const IIIF_PRESENTATION_CONTEXT: &str = "http://iiif.io/api/presentation/3/context.json";
const POINTS_HEADER: &str = "mapX,mapY,sourceX,sourceY,enable,dX,dY,residual";

/// A file format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// QGIS's `.points`.
    Points,
    /// An IIIF Georeference Annotation (JSON).
    Iiif,
    /// Plain CSV or TXT, with a header or four numbers a line.
    Csv,
}

impl Format {
    pub fn id(self) -> &'static str {
        match self {
            Format::Points => "points",
            Format::Iiif => "iiif",
            Format::Csv => "csv",
        }
    }

    pub fn parse(text: &str) -> Option<Format> {
        match text.trim().to_ascii_lowercase().as_str() {
            "points" => Some(Format::Points),
            "iiif" => Some(Format::Iiif),
            "csv" => Some(Format::Csv),
            _ => None,
        }
    }
}

/// A control point: a place in the image (column, row down) and where it belongs (x, y in the file's system),
/// switched on or off.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub col: f64,
    pub row: f64,
    pub x: f64,
    pub y: f64,
    pub on: bool,
}

/// What a file gave.
#[derive(Clone, Debug)]
pub struct Loaded {
    pub format: Format,
    pub points: Vec<Point>,
    /// The system of `x` and `y`, when the file says one (an IIIF annotation always does: WGS 84).
    pub crs: Option<Crs>,
    /// The transformation the file names, as `raster.gcpFit` calls it.
    pub transformation: Option<String>,
    /// The size in pixels of the image an IIIF annotation was made for, when it says.
    pub target_size: Option<(u64, u64)>,
    /// What was left out or changed on the way, one note each (a row skipped is a loss).
    pub notes: Vec<Note>,
}

/// What a file is written from.
#[derive(Clone, Debug)]
pub struct Out<'a> {
    pub points: &'a [Point],
    /// Each point's offset in pixels from its fit, (columns, rows down), where a fit was made for these points.
    pub residuals: &'a [Option<(f64, f64)>],
    pub crs: Crs,
    /// The transformation chosen, as `raster.gcpFit` calls it.
    pub transformation: Option<&'a str>,
    /// The image an IIIF annotation targets: its address and size.
    pub target: Option<Target<'a>>,
}

#[derive(Clone, Copy, Debug)]
pub struct Target<'a> {
    pub id: &'a str,
    pub width: u32,
    pub height: u32,
}

/// The format a text is, by what it holds.
pub fn detect(text: &str) -> Format {
    let t = text.trim_start_matches('\u{feff}').trim_start();
    if t.starts_with('{') || t.starts_with('[') {
        return Format::Iiif;
    }
    // QGIS's header names the fit's offsets: a column called exactly `residual`; a CSV that only lists mapX first, or has
    // a column that holds the word, isn't taken for it. The names are the reader's own (a spreadsheet's quotes aren't part).
    let header = t.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#'));
    let names: Vec<String> =
        header.map(|l| split_cells(l, separator_of(l)).iter().map(|c| c.to_ascii_lowercase()).collect()).unwrap_or_default();
    if names.first().is_some_and(|c| c == "mapx") && names.iter().any(|c| c == "residual") {
        return Format::Points;
    }
    Format::Csv
}

/// Reads `text` as `format`, or as what it looks like. Refuses what is empty, too large, over the 1000 points a fit
/// takes, or holds no point; says what it skipped.
pub fn read(text: &str, format: Option<Format>) -> Result<Loaded, String> {
    read_as(text, format, false)
}

/// [`read`] for text a command was given: its system counts against those typed in commands ([`Crs::parse_typed`]).
pub fn read_typed(text: &str, format: Option<Format>) -> Result<Loaded, String> {
    read_as(text, format, true)
}

fn read_as(text: &str, format: Option<Format>, typed: bool) -> Result<Loaded, String> {
    if text.len() > MAX_BYTES {
        return Err(format!("the file is larger than {} MB", MAX_BYTES >> 20));
    }
    if text.contains('\0') {
        return Err("the file isn't text".into());
    }
    if text.trim().is_empty() {
        return Err("the file is empty".into());
    }
    let format = format.unwrap_or_else(|| detect(text));
    let loaded = match format {
        Format::Iiif => read_iiif(text)?,
        Format::Points | Format::Csv => read_table(text, format, typed)?,
    };
    if loaded.points.is_empty() {
        return Err("the file holds no control point".into());
    }
    Ok(loaded)
}

fn too_many() -> String {
    format!("the file holds more than {MAX_POINTS} points: a fit takes at most {MAX_POINTS}")
}

/// A cell as an error says it: cut, so a file of one huge cell doesn't put it whole in every message.
fn shown(cell: &str) -> String {
    // The cells keep a quoted cell's doubled quotes (they are slices of the line): shown, two are the one quote they stand for.
    let text = cell.replace("\"\"", "\"");
    let cut: String = text.chars().take(32).collect();
    if cut.chars().count() < text.chars().count() { format!("{cut}…") } else { cut }
}

fn number(cell: &str) -> Option<f64> {
    cell.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

fn flag(cell: &str) -> Option<bool> {
    match cell.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// The system a `#CRS:` line or a CSV comment gives: an EPSG code, `EPSG:n`, or WKT.
/// `typed` is text a command was given, whose systems are limited ([`read_typed`]).
/// With the note a definition given as text keeps (a shift it can't apply, a datum with no conversion).
fn crs_of(text: &str, typed: bool) -> Result<(Crs, Option<Note>), String> {
    let t = text.trim();
    if t.is_empty() {
        return Err("the system is empty".into());
    }
    let crs = if typed { Crs::parse_typed(t) } else { Crs::parse(t) }?;
    Ok((crs, crate::raster::wkt::typed_crs_note(t, crs).map(|note| note.prefixed("#CRS"))))
}

/// What a column is, by its name.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Column {
    Col,
    Row,
    X,
    Y,
    On,
    Other,
}

fn column_of(name: &str) -> Column {
    match name.trim().to_ascii_lowercase().replace([' ', '_', '-'], "").as_str() {
        "sourcex" | "pixelx" | "col" | "column" => Column::Col,
        "sourcey" | "pixely" | "row" => Column::Row,
        "mapx" | "x" | "east" | "easting" | "lon" | "lng" | "longitude" => Column::X,
        "mapy" | "y" | "north" | "northing" | "lat" | "latitude" => Column::Y,
        "enable" | "enabled" | "use" | "on" => Column::On,
        _ => Column::Other,
    }
}

/// A cell without the double quotes a spreadsheet puts around it.
fn unquote(cell: &str) -> &str {
    let cell = cell.trim();
    cell.strip_prefix('"').and_then(|c| c.strip_suffix('"')).unwrap_or(cell)
}

/// Walks `line` and calls `found` with each of `separators` outside double quotes and where it is: a quote opens a quoted
/// cell (which may hold a separator) only where a cell starts, after the spaces that may precede it, and the next quote closes
/// it, two together inside it being one quote of its text (as a spreadsheet writes it); a quote anywhere else is part of the
/// text. One pass over the line. The one place that says what a quoted cell is.
fn scan(line: &str, separators: &[char], mut found: impl FnMut(char, usize)) {
    // `blank`: nothing but spaces yet in this cell, where a quote may open it.
    let (mut blank, mut quoted) = (true, false);
    let mut chars = line.char_indices().peekable();
    while let Some((i, ch)) = chars.next() {
        if ch == '"' && quoted {
            if chars.peek().is_some_and(|&(_, next)| next == '"') {
                chars.next();
            } else {
                quoted = false;
            }
        } else if ch == '"' && blank {
            (quoted, blank) = (true, false);
        } else if !quoted && separators.contains(&ch) {
            found(ch, i);
            blank = true;
        } else if !ch.is_whitespace() {
            blank = false;
        }
    }
}

/// The most cells a line is cut into: the rest of a longer line is one cell (which counts as extra cells, so the row is still
/// said), so a hostile line costs a bounded vector, whatever the 8 MB of text holds.
const MAX_CELLS: usize = 1024;

/// The byte ranges of the cells of `line` cut at `separator` outside double quotes.
fn cell_ranges(line: &str, separator: char) -> Vec<(usize, usize)> {
    let (mut cells, mut start) = (Vec::new(), 0);
    scan(line, &[separator], |ch, at| {
        if cells.len() + 1 < MAX_CELLS {
            cells.push((start, at));
            start = at + ch.len_utf8();
        }
    });
    cells.push((start, line.len()));
    cells
}

/// The cells of a line, as slices of it: a quoted cell without its outer quotes, its doubled quotes kept (`shown` undoubles them).
fn split_cells(line: &str, separator: Option<char>) -> Vec<&str> {
    match separator {
        Some(c) => cell_ranges(line, c).into_iter().map(|(from, to)| unquote(&line[from..to])).collect(),
        None => line.split_whitespace().map(unquote).take(MAX_CELLS).collect(),
    }
}

/// The separator of a table's lines: tab, semicolon, comma, else whitespace.
fn separator_of(line: &str) -> Option<char> {
    const CANDIDATES: [char; 3] = ['\t', ';', ','];
    // A flag for each candidate: the separators found aren't kept, so a line of millions costs three bools.
    let mut seen = [false; 3];
    scan(line, &CANDIDATES, |ch, _| {
        if let Some(i) = CANDIDATES.iter().position(|c| *c == ch) {
            seen[i] = true;
        }
    });
    CANDIDATES.into_iter().zip(seen).find(|(_, s)| *s).map(|(c, _)| c)
}

fn read_table(text: &str, format: Format, typed: bool) -> Result<Loaded, String> {
    let mut notes = Vec::new();
    // Only the first few skipped rows are kept to be named: a file of nothing but bad rows costs a count, not a list.
    let (mut skipped, mut first): (usize, Vec<(usize, String)>) = (0, Vec::new());
    let mut extra_cells = 0usize;
    // The `#CRS:` lines: the last governs the points, so it alone is parsed (a definition parsed is registered for the life
    // of the process), once the file is known to hold a point; the ones before it are counted and said.
    let (mut crs_line, mut replaced_systems): (Option<(usize, &str)>, usize) = (None, 0);
    let mut columns: Option<Vec<Column>> = None;
    let mut separator = None;
    let mut points = Vec::new();
    for (i, raw) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let line = raw.trim();
        let n = i + 1;
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("#CRS:") {
            // An empty line says no system: the points are then read in the table's, as with no line at all.
            if !rest.trim().is_empty() {
                replaced_systems += usize::from(crs_line.is_some());
                crs_line = Some((n, rest));
            }
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        if columns.is_none() {
            separator = separator_of(line);
            let cells = split_cells(line, separator);
            let named: Vec<Column> = cells.iter().map(|c| column_of(c)).collect();
            // A header is a first line of names, some of which are columns; a line with a number in it, or one that names none, is
            // a data line (`x,2,3,4` is a row to skip and count, not a header with no columns). One that names all four columns
            // of a point is a header whatever its other names are (a year may head an unused column).
            let complete = [Column::Col, Column::Row, Column::X, Column::Y].iter().all(|k| named.contains(k));
            if complete || (cells.iter().all(|c| number(c).is_none()) && named.iter().any(|k| *k != Column::Other)) {
                // A header cut at the cells a line is cut into would lose the names past it (a switch column, say): refused.
                if cells.len() >= MAX_CELLS {
                    return Err(format!(
                        "line {n}: the header names {MAX_CELLS} columns or more: a file may name at most {}",
                        MAX_CELLS - 1
                    ));
                }
                // A header: columns by name. A `.points` header must name the four that matter, and starts with mapX: one that
                // doesn't is a CSV saved under another name, whose `sourceY` isn't a row with its sign changed.
                if format == Format::Points && named.first() != Some(&Column::X) {
                    return Err(format!("line {n}: a QGIS points file's header starts with mapX"));
                }
                // QGIS's order without its residual column is read as a CSV when nothing says otherwise: said, with the way out.
                if format == Format::Csv
                    && named.first() == Some(&Column::X)
                    && cells.iter().any(|c| c.eq_ignore_ascii_case("enable"))
                    && !cells.iter().any(|c| c.eq_ignore_ascii_case("residual"))
                {
                    notes.push(Note::loss(
                        LossCode::AssumedPointsFormat,
                        "the header starts with mapX, as a QGIS points file's does, but has no residual column: it is read as a CSV, with sourceY as the row (read it as format points for QGIS's reading)",
                    ));
                }
                // The names this reader has no use for, but a `.points` file's own offsets (derived from its fit and rewritten on
                // save, documented as ignored); a CSV's column of that name may hold data.
                let unread: Vec<String> = cells
                    .iter()
                    .zip(&named)
                    .filter(|(c, k)| {
                        let offsets = format == Format::Points && matches!(c.to_ascii_lowercase().as_str(), "dx" | "dy" | "residual");
                        **k == Column::Other && !c.trim().is_empty() && !offsets
                    })
                    .map(|(c, _)| shown(c))
                    .collect();
                if !unread.is_empty() {
                    let more = if unread.len() > 5 { format!(", and {} more", unread.len() - 5) } else { String::new() };
                    let named = unread.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
                    notes.push(Note::loss(LossCode::DroppedValue, format!("the column(s) {named}{more} aren't read")));
                }
                for needed in [Column::Col, Column::Row, Column::X, Column::Y] {
                    if !named.contains(&needed) {
                        return Err(format!("line {n}: the header doesn't name the column, row, x and y of a point"));
                    }
                    if named.iter().filter(|c| **c == needed).count() > 1 {
                        return Err(format!("line {n}: the header names a column, row, x or y twice"));
                    }
                }
                if named.iter().filter(|c| **c == Column::On).count() > 1 {
                    return Err(format!("line {n}: the header names two switch columns (enable, on, use)"));
                }
                columns = Some(named);
                continue;
            }
            if format == Format::Points {
                return Err(format!("line {n}: a QGIS points file has the header {POINTS_HEADER} before its rows"));
            }
            // Four numbers a line, in the order of the header this file would have: column, row, x, y.
            columns = Some(vec![Column::Col, Column::Row, Column::X, Column::Y, Column::On]);
        }
        let columns = columns.as_deref().unwrap_or(&[]);
        let cells = split_cells(line, separator);
        // A trailing separator's empty cell leaves nothing out.
        if cells.len() > columns.len() && cells.iter().skip(columns.len()).any(|c| !c.trim().is_empty()) {
            extra_cells += 1;
        }
        match row_of(columns, &cells, format == Format::Points) {
            Ok(point) => {
                if points.len() >= MAX_POINTS {
                    return Err(too_many());
                }
                points.push(point);
            }
            Err(why) => {
                skipped += 1;
                if first.len() < 5 {
                    first.push((n, why));
                }
            }
        }
    }
    if skipped > 0 {
        let named: Vec<String> = first.iter().map(|(n, why)| format!("line {n}: {why}")).collect();
        let more = if skipped > first.len() { format!(", and {} more", skipped - first.len()) } else { String::new() };
        notes.push(Note::loss(LossCode::DroppedFeature, format!("{skipped} row(s) skipped: {}{more}", named.join("; "))));
    }
    if replaced_systems > 0 {
        notes.push(Note::loss(
            LossCode::DroppedValue,
            format!("the file gives {} coordinate systems: the last is used for every point", replaced_systems + 1),
        ));
    }
    if extra_cells > 0 {
        notes.push(Note::loss(
            LossCode::DroppedValue,
            format!("{extra_cells} row(s) have more cells than the header names: the extra cells were left out"),
        ));
    }
    if let (true, Some((n, why))) = (points.is_empty(), first.first()) {
        return Err(format!("no row could be read ({skipped} skipped; line {n}: {why})"));
    }
    let crs = match crs_line {
        Some((n, rest)) if !points.is_empty() => {
            let (system, note) = crs_of(rest, typed).map_err(|e| format!("line {n}: the system of the file can't be read: {e}"))?;
            notes.extend(note);
            Some(system)
        }
        _ => None,
    };
    Ok(Loaded { format, points, crs, transformation: None, target_size: None, notes })
}

/// One point from a row (in a `.points` file `sourceY` is a row's sign changed).
fn row_of(columns: &[Column], cells: &[&str], qgis: bool) -> Result<Point, String> {
    let (mut col, mut row, mut x, mut y, mut on) = (None, None, None, None, true);
    for (kind, cell) in columns.iter().zip(cells) {
        match kind {
            Column::Col => col = Some(number(cell).ok_or_else(|| format!("sourceX '{}' isn't a number", shown(cell)))?),
            Column::Row => row = Some(number(cell).ok_or_else(|| format!("sourceY '{}' isn't a number", shown(cell)))?),
            Column::X => x = Some(number(cell).ok_or_else(|| format!("mapX '{}' isn't a number", shown(cell)))?),
            Column::Y => y = Some(number(cell).ok_or_else(|| format!("mapY '{}' isn't a number", shown(cell)))?),
            // A blank switch (a spreadsheet's trailing comma) is the default, on, as `raster.gcpFit` takes a missing one.
            Column::On if cell.trim().is_empty() => on = true,
            Column::On => on = flag(cell).ok_or_else(|| format!("enable '{}' isn't 1 or 0", shown(cell)))?,
            Column::Other => {}
        }
    }
    let (Some(col), Some(row), Some(x), Some(y)) = (col, row, x, y) else {
        return Err(format!("{} cells, fewer than the columns the point needs", cells.len()));
    };
    // Subtract from zero in both directions so either sign of zero stays positive.
    let row = if qgis { 0.0 - row } else { row };
    Ok(Point { col, row, x, y, on })
}

fn read_iiif(text: &str) -> Result<Loaded, String> {
    // A tree is built of the whole text: an annotation of 1000 points is a few hundred kilobytes, and more than this
    // would make millions of nodes before the point limit is looked at.
    if text.len() > MAX_IIIF_BYTES {
        return Err(format!(
            "an IIIF annotation of {MAX_POINTS} points is a few hundred kilobytes: this one is larger than {} MB",
            MAX_IIIF_BYTES >> 20
        ));
    }
    let v: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| format!("the file isn't JSON: {e}"))?;
    if v.is_array() {
        return Err("the file holds a list: give one Georeference Annotation per file".into());
    }
    let mentions = |value: &Value, wanted: &str| match value {
        Value::String(s) => s == wanted,
        Value::Array(items) => items.iter().any(|i| i.as_str() == Some(wanted)),
        _ => false,
    };
    if !mentions(&v["@context"], IIIF_GEOREF_CONTEXT) {
        return Err(format!("not a Georeference Annotation: its @context doesn't name {IIIF_GEOREF_CONTEXT}"));
    }
    if !mentions(&v["motivation"], "georeferencing") {
        return Err("not a Georeference Annotation: its motivation isn't georeferencing".into());
    }
    let body = &v["body"];
    if body["type"].as_str() != Some("FeatureCollection") {
        return Err("the annotation's body isn't a FeatureCollection".into());
    }
    let features = body["features"].as_array().ok_or("the annotation's body has no features")?;
    let mut notes = Vec::new();
    let mut points = Vec::with_capacity(features.len().min(MAX_POINTS + 1));
    if features.len() > MAX_POINTS {
        return Err(too_many());
    }
    let (mut skipped, mut first): (usize, Vec<String>) = (0, Vec::new());
    let mut with_altitude = 0usize;
    for (i, f) in features.iter().enumerate() {
        match feature_point(f) {
            Ok((p, altitude)) => {
                with_altitude += usize::from(altitude);
                points.push(p);
            }
            Err(why) => {
                skipped += 1;
                if first.len() < 5 {
                    first.push(format!("feature {}: {why}", i + 1));
                }
            }
        }
    }
    if skipped > 0 {
        let more = if skipped > first.len() { format!(", and {} more", skipped - first.len()) } else { String::new() };
        notes.push(Note::loss(LossCode::DroppedFeature, format!("{skipped} feature(s) skipped: {}{more}", first.join("; "))));
    }
    if let (true, Some(why)) = (points.is_empty(), first.first()) {
        return Err(format!("no point could be read ({why})"));
    }
    if with_altitude > 0 {
        notes.push(Note::loss(LossCode::DroppedValue, format!("{with_altitude} point(s) have an altitude, which isn't read")));
    }
    if points.len() < 3 {
        notes.push(Note::plain(format!("the annotation has {} point(s): the extension asks for at least three", points.len())));
    }
    let transformation = match body.get("transformation") {
        None | Some(Value::Null) => None,
        Some(t) => match (t["type"].as_str(), t["options"]["order"].as_u64()) {
            (Some("polynomial"), Some(1)) => Some("affine".to_string()),
            (Some("polynomial"), Some(2)) => Some("polynomial2".to_string()),
            (Some("polynomial"), Some(3)) => Some("polynomial3".to_string()),
            (Some("thinPlateSpline"), _) => Some("spline".to_string()),
            _ => {
                let named = match (t["type"].as_str(), t["options"]["order"].as_u64()) {
                    (Some(kind), Some(order)) => format!("{kind} of order {order}"),
                    (Some(kind), None) => kind.to_string(),
                    _ => "of no type".to_string(),
                };
                notes.push(Note::loss(
                    LossCode::DroppedValue,
                    format!("the transformation {named} isn't one this program reads: it was left out"),
                ));
                None
            }
        },
    };
    // A SpecificResource target always has a `source`: only a selector, at the target or in its source, is a mask.
    if v["target"]["selector"].is_object() || v["target"]["source"]["selector"].is_object() {
        notes.push(Note::loss(LossCode::DroppedValue, "the annotation's resource mask (its selector) isn't used"));
    }
    // The image the annotation was made for: a Canvas target has its size, a SpecificResource's source may.
    let size = |t: &Value| t["width"].as_u64().zip(t["height"].as_u64()).filter(|(w, h)| *w > 0 && *h > 0);
    let target_size = size(&v["target"]).or_else(|| size(&v["target"]["source"]));
    Ok(Loaded { format: Format::Iiif, points, crs: Some(Crs::LonLat), transformation, target_size, notes })
}

/// One point from a GeoJSON feature, and whether its coordinates carry more than longitude and latitude (an altitude).
fn feature_point(f: &Value) -> Result<(Point, bool), String> {
    if f["geometry"]["type"].as_str() != Some("Point") {
        return Err("not a Point".into());
    }
    let at = f["geometry"]["coordinates"].as_array().filter(|a| a.len() >= 2).ok_or("coordinates aren't [lon, lat]")?;
    let number = |v: Option<&Value>| v.and_then(Value::as_f64).filter(|v| v.is_finite());
    let (lon, lat) = (number(at.first()), number(at.get(1)));
    let (Some(lon), Some(lat)) = (lon, lat) else { return Err("coordinates aren't numbers".into()) };
    if !(-180.0..=180.0).contains(&lon) || !(-90.0..=90.0).contains(&lat) {
        return Err(format!("({lon}, {lat}) isn't a longitude and latitude"));
    }
    let px = f["properties"]["resourceCoords"].as_array().filter(|a| a.len() == 2).ok_or("resourceCoords isn't [x, y]")?;
    let (col, row) = (number(px.first()), number(px.get(1)));
    let (Some(col), Some(row)) = (col, row) else { return Err("resourceCoords aren't numbers".into()) };
    Ok((Point { col, row, x: lon, y: lat, on: true }, at.len() > 2))
}

/// Writes the points. `.points` and CSV need the system written; IIIF needs it to reach longitude and latitude.
pub fn write(format: Format, out: &Out) -> Result<(String, Vec<Note>), String> {
    if out.points.is_empty() {
        return Err("there are no control points to save".into());
    }
    if out.points.len() > MAX_POINTS {
        return Err(format!("{} points: a file takes at most {MAX_POINTS}", out.points.len()));
    }
    for (i, p) in out.points.iter().enumerate() {
        if ![p.col, p.row, p.x, p.y].iter().all(|v| v.is_finite()) {
            return Err(format!("point {}: a number isn't finite", i + 1));
        }
    }
    match format {
        Format::Points => {
            // A system read from a WKT is written as it was (a grid shift it names would be lost in WKT built from its PROJ
            // string); one with only a PROJ string, or an ordinary one, as the WKT made for it.
            let wkt = Some(out.crs)
                .filter(|crs| matches!(crs, Crs::Custom(_)))
                .map(Crs::definition_text)
                .filter(|text| text.contains('['))
                .or_else(|| crate::raster::wkt::to_wkt(out.crs))
                .ok_or_else(|| format!("{} can't be written as WKT, which a points file holds", out.crs.label()))?;
            let mut s = format!("#CRS: {}\n{POINTS_HEADER}\n", one_line(&wkt));
            for (i, p) in out.points.iter().enumerate() {
                let (dx, dy) = out.residuals.get(i).copied().flatten().unwrap_or((0.0, 0.0));
                s.push_str(&format!("{},{},{},{},{},{},{},{}\n", p.x, p.y, p.col, 0.0 - p.row, u8::from(p.on), dx, dy, dx.hypot(dy)));
            }
            Ok((s, transformation_note(".points file", out.transformation)))
        }
        Format::Csv => {
            // A system built from a definition is written as the definition it was read from (its units, axes and datum
            // are in it; a PROJ string for one that has no other); an ordinary one as its code.
            let system = one_line(&out.crs.definition_or_code());
            let mut s = format!("#CRS: {system}\nsourceX,sourceY,mapX,mapY,enable\n");
            for p in out.points {
                s.push_str(&format!("{},{},{},{},{}\n", p.col, p.row, p.x, p.y, u8::from(p.on)));
            }
            Ok((s, transformation_note("CSV file", out.transformation)))
        }
        Format::Iiif => write_iiif(out),
    }
}

/// A definition on one line, as `#CRS:` holds it: the lines of a pasted WKT joined by a space (whitespace between its
/// tokens has no meaning).
fn one_line(definition: &str) -> String {
    definition.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ")
}

/// What a format that holds no transformation says of the one chosen: the points are written, it is not.
fn transformation_note(format: &str, transformation: Option<&str>) -> Vec<Note> {
    match transformation {
        Some(t) if !t.is_empty() => {
            vec![Note::loss(LossCode::DroppedValue, format!("a {format} doesn't hold the transformation: {t} isn't written"))]
        }
        _ => Vec::new(),
    }
}

fn write_iiif(out: &Out) -> Result<(String, Vec<Note>), String> {
    let target = out.target.ok_or("an IIIF annotation targets an image: this layer has no file to name")?;
    if out.crs == Crs::Engineering {
        return Err("a local engineering system has no longitude and latitude, which an IIIF annotation holds".into());
    }
    let to_lonlat = out.crs.transformer().map_err(|e| format!("{} can't be taken to longitude and latitude: {e}", out.crs.label()))?;
    // IIIF has no switch for a point, and what is switched off must never read as in use: those points are left out.
    if !out.points.iter().any(|p| p.on) {
        return Err("no point is switched on: an IIIF annotation can't hold the points that are switched off".into());
    }
    let mut features = Vec::with_capacity(out.points.len());
    for (i, p) in out.points.iter().enumerate().filter(|(_, p)| p.on) {
        let at = if out.crs == Crs::LonLat {
            Some(rustgis_geom::Coord::new(p.x, p.y))
        } else {
            to_lonlat.to_lonlat(rustgis_geom::Coord::new(p.x, p.y))
        };
        let at = at
            .filter(|c| c.x.is_finite() && c.y.is_finite() && (-180.0..=180.0).contains(&c.x) && (-90.0..=90.0).contains(&c.y))
            .ok_or_else(|| format!("point {} has no longitude and latitude in {}", i + 1, out.crs.label()))?;
        features.push(json!({
            "type": "Feature",
            "properties": {"resourceCoords": [p.col, p.row]},
            "geometry": {"type": "Point", "coordinates": [at.x, at.y]},
        }));
    }
    let mut notes = Vec::new();
    let off = out.points.iter().filter(|p| !p.on).count();
    if off > 0 {
        notes.push(Note::loss(
            LossCode::DroppedValue,
            format!("{off} point(s) switched off are left out: an IIIF annotation has no switch for a point"),
        ));
    }
    let mut body = json!({"type": "FeatureCollection", "features": features});
    match out.transformation {
        Some("affine") => body["transformation"] = json!({"type": "polynomial", "options": {"order": 1}}),
        Some("polynomial2") => body["transformation"] = json!({"type": "polynomial", "options": {"order": 2}}),
        Some("polynomial3") => body["transformation"] = json!({"type": "polynomial", "options": {"order": 3}}),
        Some("spline") => body["transformation"] = json!({"type": "thinPlateSpline"}),
        Some(other) if !other.is_empty() => {
            notes.push(Note::loss(LossCode::DroppedValue, format!("IIIF has no transformation called {other}: the annotation names none")));
        }
        _ => {}
    }
    let annotation = json!({
        "@context": [IIIF_GEOREF_CONTEXT, IIIF_PRESENTATION_CONTEXT],
        "type": "Annotation",
        "motivation": "georeferencing",
        "target": {"type": "Canvas", "id": target.id, "width": target.width, "height": target.height},
        "body": body,
    });
    let text = serde_json::to_string_pretty(&annotation).map_err(|e| e.to_string())?;
    Ok((text + "\n", notes))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEGREES: &str = include_str!("../tests/fixtures/gcp/qgis-degrees.points");
    const ONE_OFF: &str = include_str!("../tests/fixtures/gcp/qgis-degrees-one-off.points");
    const PROJECTED: &str = include_str!("../tests/fixtures/gcp/qgis-projected-9377.points");

    fn pt(col: f64, row: f64, x: f64, y: f64, on: bool) -> Point {
        Point { col, row, x, y, on }
    }

    fn sample() -> Vec<Point> {
        vec![
            pt(10.0, 20.0, -74.0, 4.5, true),
            pt(300.5, 40.25, -73.0, 4.4, true),
            pt(50.0, 400.0, -74.1, 3.9, false),
            pt(320.0, 410.0, -72.9, 3.8, true),
        ]
    }

    fn out<'a>(points: &'a [Point], crs: Crs, target: Option<Target<'a>>) -> Out<'a> {
        Out { points, residuals: &[], crs, transformation: Some("affine"), target }
    }

    #[test]
    fn reads_qgis_files_with_row_sign_flipped_and_switch() {
        let l = read(DEGREES, None).unwrap();
        assert_eq!(l.format, Format::Points);
        assert_eq!(l.points.len(), 3);
        assert!(l.points.iter().all(|p| p.on && p.row > 0.0));
        assert_eq!(l.crs, Some(Crs::LonLat));
        assert!(l.notes.is_empty());
        assert!((l.points[0].x - -74.082_224_909_310_75).abs() < 1e-9, "mapX is x");
        assert!((l.points[0].row - 78.947_368_421_052_63).abs() < 1e-9, "sourceY is the row, sign changed");

        let off = read(ONE_OFF, None).unwrap();
        assert_eq!((off.points.len(), off.points.iter().filter(|p| !p.on).count()), (5, 1));

        let projected = read(PROJECTED, None).unwrap();
        assert_eq!(projected.points.len(), 5);
        assert_eq!(projected.crs.map(Crs::epsg), Some(9377));
    }

    #[test]
    fn points_reads_either_zero_as_positive_zero() {
        for source_y in ["0", "-0"] {
            let text = format!("{POINTS_HEADER}\n-60,40,0,{source_y},1,0,0,0\n");
            let row = read(&text, None).unwrap().points[0].row;
            assert!(row == 0.0 && !row.is_sign_negative(), "sourceY {source_y} became row {row}");
        }
    }

    #[test]
    fn points_writes_either_zero_as_zero() {
        for row in [0.0, -0.0] {
            let points = [pt(0.0, row, -60.0, 40.0, true)];
            let (text, _) = write(Format::Points, &out(&points, Crs::LonLat, None)).unwrap();
            assert_eq!(text.lines().nth(2).unwrap().split(',').nth(3), Some("0"));
        }
    }

    #[test]
    fn points_roundtrip_keeps_everything() {
        let pts = sample();
        let (text, notes) = write(Format::Points, &out(&pts, Crs::LonLat, None)).unwrap();
        // The format holds no transformation: the one chosen is the one thing said.
        assert!(notes.len() == 1 && notes[0].loss.is_some() && notes[0].text.contains("doesn't hold the transformation"), "{notes:?}");
        assert!(write(Format::Points, &Out { transformation: None, ..out(&pts, Crs::LonLat, None) }).unwrap().1.is_empty());
        let back = read(&text, None).unwrap();
        assert_eq!(back.format, Format::Points);
        assert_eq!(back.points, pts);
        assert_eq!(back.crs, Some(Crs::LonLat));
    }

    #[test]
    fn points_writes_residuals_and_zero_without_a_fit() {
        let pts = sample();
        let res = [Some((3.0, 4.0)), None, None, None];
        let o = Out { residuals: &res, ..out(&pts, Crs::LonLat, None) };
        let (text, _) = write(Format::Points, &o).unwrap();
        let rows: Vec<&str> = text.lines().skip(2).collect();
        assert!(rows[0].ends_with(",3,4,5"), "{}", rows[0]);
        assert!(rows[1].ends_with(",0,0,0"), "{}", rows[1]);
    }

    #[test]
    fn csv_roundtrip_and_headerless_forms() {
        let pts = sample();
        let (text, _) = write(Format::Csv, &out(&pts, Crs::Epsg(32618), None)).unwrap();
        let back = read(&text, None).unwrap();
        assert_eq!(back.points, pts);
        assert_eq!(back.crs, Some(Crs::Epsg(32618)));
        for sep in [",", ";", "\t", " "] {
            let t = format!("# comment\n1{sep}2{sep}3{sep}4\n5{sep}6{sep}7{sep}8\n");
            let l = read(&t, None).unwrap();
            assert_eq!(l.points, vec![pt(1.0, 2.0, 3.0, 4.0, true), pt(5.0, 6.0, 7.0, 8.0, true)], "separator {sep:?}");
        }
    }

    #[test]
    fn unreadable_rows_are_counted_and_named() {
        let l = read("sourceX,sourceY,mapX,mapY\n1,2,3,4\nx,2,3,4\n5,6\n7,8,9,10\n", None).unwrap();
        assert_eq!(l.points.len(), 2);
        let note = l.notes.iter().find(|n| n.loss.is_some()).expect("a loss note");
        assert!(note.text.contains("2 row(s) skipped") && note.text.contains("line 3") && note.text.contains("line 4"), "{}", note.text);
        assert!(read("sourceX,sourceY,mapX,mapY\n1,2,3,4\n", None).unwrap().notes.is_empty());
    }

    #[test]
    fn a_point_above_the_top_edge_comes_back_with_nothing_said() {
        // RustGIS's own output: a row above the image is saved with a sourceY above 0, and read back as it was.
        let pts = [pt(10.0, -5.0, -74.0, 4.5, true), pt(20.0, 30.0, -73.0, 4.4, true)];
        let (text, _) = write(Format::Points, &Out { transformation: None, ..out(&pts, Crs::LonLat, None) }).unwrap();
        let l = read(&text, None).unwrap();
        assert_eq!(l.points, pts);
        assert!(l.notes.is_empty(), "{:?}", l.notes);
    }

    #[test]
    fn a_points_header_without_its_residual_column_is_points_when_asked() {
        let t = "#CRS: EPSG:4326\nmapX,mapY,sourceX,sourceY,enable\n1,2,3,-4,1\n";
        assert_eq!(read(t, Some(Format::Points)).unwrap().points[0].row, 4.0);
    }

    #[test]
    fn a_qgis_order_header_without_residual_read_as_csv_says_so() {
        let t = "mapX,mapY,sourceX,sourceY,enable\n1,2,3,-4,1\n";
        let l = read(t, None).unwrap();
        assert_eq!(l.points[0].row, -4.0);
        assert!(l.notes.iter().any(|n| n.loss.is_some() && n.text.contains("no residual column")), "{:?}", l.notes);
        // Asked as CSV with its residual column: the note would be false, and isn't said.
        let with = "mapX,mapY,sourceX,sourceY,enable,dX,dY,residual\n1,2,3,-4,1,0,0,0\n";
        assert!(read(with, Some(Format::Csv)).unwrap().notes.iter().all(|n| !n.text.contains("no residual column")));
        // Asked as points, or with its residual column, or in CSV's own order: nothing said.
        for (t, f) in [
            (t, Some(Format::Points)),
            ("mapX,mapY,sourceX,sourceY,enable,dX,dY,residual\n1,2,3,-4,1,0,0,0\n", None),
            ("sourceX,sourceY,mapX,mapY\n3,4,1,2\n", None),
        ] {
            assert!(read(t, f).unwrap().notes.iter().all(|n| !n.text.contains("no residual column")), "{t}");
        }
    }

    #[test]
    fn a_csv_order_header_forced_as_points_is_refused_not_read_backwards() {
        // The pane forces `points` for a `.points` name: a CSV saved under it has `sourceY` as a row, not with its sign changed.
        let csv = "sourceX,sourceY,mapX,mapY\n1,2,3,4\n";
        assert!(read(csv, Some(Format::Points)).unwrap_err().contains("starts with mapX"));
        assert_eq!(read(csv, None).unwrap().points[0].row, 2.0, "read as CSV sourceY is the row it says");
        // The QGIS order, with or without its residual column, reads.
        let qgis = "#CRS: EPSG:4326\nmapX,mapY,sourceX,sourceY,enable\n1,2,3,-4,1\n";
        assert_eq!(read(qgis, Some(Format::Points)).unwrap().points[0].row, 4.0);
    }

    #[test]
    fn hostile_text_is_refused_not_a_panic() {
        let big = "1,2,3,4\n".repeat(MAX_POINTS + 1);
        let huge = " ".repeat(MAX_BYTES + 1);
        let junk = [
            "",
            "   \n",
            "\0",
            "{",
            "[]",
            "{}",
            "#CRS:",
            "#CRS: nonsense\n1,2,3,4",
            "#CRS: EPSG:4326\nmapX,mapY\n1,2",
            "1,2,3,nan\n",
            "1,2,3,inf\n",
            "1e999,2,3,4\n",
            "\u{feff}",
            "#only a comment",
            &big,
            &huge,
            r#"{"@context":"x","motivation":"georeferencing"}"#,
            r#"{"@context":["http://iiif.io/api/extension/georef/1/context.json"],"motivation":"georeferencing","body":{"type":"FeatureCollection","features":[null,1,{}]}}"#,
        ];
        for text in junk {
            for format in [None, Some(Format::Points), Some(Format::Iiif), Some(Format::Csv)] {
                assert!(read(text, format).is_err(), "{:?} as {format:?}", &text[..text.len().min(30)]);
            }
        }
    }

    #[test]
    fn write_refuses_what_it_cannot_hold() {
        assert!(write(Format::Csv, &out(&[], Crs::LonLat, None)).is_err());
        let many = vec![pt(0.0, 0.0, 0.0, 0.0, true); MAX_POINTS + 1];
        assert!(write(Format::Points, &out(&many, Crs::LonLat, None)).is_err());
        let nan = [pt(f64::NAN, 0.0, 0.0, 0.0, true)];
        assert!(write(Format::Csv, &out(&nan, Crs::LonLat, None)).is_err());
        let ok = sample();
        assert!(write(Format::Iiif, &out(&ok, Crs::LonLat, None)).is_err(), "no target, no annotation");
    }

    #[test]
    fn iiif_roundtrip_names_target_transformation_and_the_switch_loss() {
        let pts = sample();
        let target = Target { id: "file:map.tif", width: 640, height: 480 };
        let (text, notes) = write(Format::Iiif, &out(&pts, Crs::LonLat, Some(target))).unwrap();
        assert!(notes.iter().any(|n| n.loss.is_some() && n.text.contains("switched off")), "a switched-off point is a loss");
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["target"]["id"], "file:map.tif");
        assert_eq!(v["target"]["width"], 640);
        assert_eq!(v["body"]["transformation"]["options"]["order"], 1);
        let back = read(&text, None).unwrap();
        assert_eq!(back.format, Format::Iiif);
        assert_eq!(back.transformation.as_deref(), Some("affine"));
        assert_eq!(back.crs, Some(Crs::LonLat));
        // The point switched off is not in the file: nothing in it reads as in use that the user had switched off.
        assert_eq!(back.points.len(), 3);
        assert!(back.points.iter().all(|p| p.on));
        assert!(!back.points.iter().any(|p| (p.col, p.row) == (50.0, 400.0)), "the switched-off point (50, 400) was left out");
        assert!(notes.iter().any(|n| n.text.starts_with("1 point(s) switched off are left out")), "{notes:?}");
        // With none switched on there is nothing to write.
        let all_off: Vec<Point> = pts.iter().map(|p| Point { on: false, ..*p }).collect();
        assert!(write(Format::Iiif, &out(&all_off, Crs::LonLat, Some(target))).unwrap_err().contains("no point is switched on"));
        assert_eq!((back.points[1].col, back.points[1].row, back.points[1].x, back.points[1].y), (300.5, 40.25, -73.0, 4.4));

        let on: Vec<Point> = pts.iter().map(|p| Point { on: true, ..*p }).collect();
        assert!(write(Format::Iiif, &out(&on, Crs::LonLat, Some(target))).unwrap().1.is_empty(), "clean input, no notice");
    }

    #[test]
    fn iiif_projected_points_go_to_lonlat() {
        // Web Mercator metres near (0, 0) degrees.
        let pts = [pt(0.0, 0.0, 111_319.490_793, 110_579.0, true), pt(1.0, 1.0, 0.0, 0.0, true), pt(2.0, 0.0, 222_638.98, 0.0, true)];
        let target = Target { id: "file:a.tif", width: 10, height: 10 };
        let (text, _) = write(Format::Iiif, &out(&pts, Crs::WebMercator, Some(target))).unwrap();
        let back = read(&text, None).unwrap();
        assert!((back.points[0].x - 1.0).abs() < 1e-4 && (back.points[0].y - 0.993).abs() < 1e-2);
        assert!(back.points[1].x.abs() < 1e-9);
    }

    #[test]
    fn iiif_odd_transformation_and_mask_are_said() {
        let t = r#"{"@context":["http://iiif.io/api/extension/georef/1/context.json"],"type":"Annotation","motivation":"georeferencing",
          "target":{"type":"SpecificResource","source":{"id":"x"},"selector":{"type":"SvgSelector"}},
          "body":{"type":"FeatureCollection","transformation":{"type":"helmert"},"features":[
            {"type":"Feature","properties":{"resourceCoords":[1,2]},"geometry":{"type":"Point","coordinates":[10,20]}},
            {"type":"Feature","properties":{"resourceCoords":[3,4]},"geometry":{"type":"Point","coordinates":[999,20]}}]}}"#;
        let l = read(t, None).unwrap();
        assert_eq!(l.points.len(), 1);
        assert_eq!(l.transformation, None);
        let said = |s: &str| l.notes.iter().any(|n| n.text.contains(s));
        assert!(said("1 feature(s) skipped") && said("helmert") && said("resource mask") && said("at least three"));
        // The note names the type and the order as read, without the JSON quotes.
        let no_order = t.replace(r#"{"type":"helmert"}"#, r#"{"type":"polynomial"}"#);
        let l = read(&no_order, None).unwrap();
        assert!(l.notes.iter().any(|n| n.text.contains("the transformation polynomial isn't one this program reads")), "{:?}", l.notes);
        let order = t.replace(r#"{"type":"helmert"}"#, r#"{"type":"polynomial","options":{"order":9}}"#);
        assert!(read(&order, None).unwrap().notes.iter().any(|n| n.text.contains("polynomial of order 9")));
    }

    #[test]
    fn bad_rows_and_too_many_points_cost_a_count_not_a_list() {
        // Only the first rows are named, the rest counted.
        let text = format!("sourceX,sourceY,mapX,mapY\n1,2,3,4\n{}", "x,2,3,4\n".repeat(50));
        let l = read(&text, None).unwrap();
        let note = l.notes.iter().find(|n| n.loss.is_some()).unwrap();
        assert!(note.text.starts_with("50 row(s) skipped") && note.text.contains("and 45 more"), "{}", note.text);
        // A file past the limit is refused as the limit is reached, whatever follows.
        let big = "1,2,3,4\n".repeat(MAX_POINTS) + "1,2,3,4\nnot a row\n";
        assert!(read(&big, None).unwrap_err().contains("more than 1000 points"));
        let at_limit = "1,2,3,4\n".repeat(MAX_POINTS);
        assert_eq!(read(&at_limit, None).unwrap().points.len(), MAX_POINTS);
        let feature = r#"{"type":"Feature","properties":{"resourceCoords":[1,2]},"geometry":{"type":"Point","coordinates":[10,20]}}"#;
        let many = vec![feature; MAX_POINTS + 1].join(",");
        let iiif = format!(
            r#"{{"@context":["http://iiif.io/api/extension/georef/1/context.json"],"motivation":"georeferencing","body":{{"type":"FeatureCollection","features":[{many}]}}}}"#
        );
        assert!(read(&iiif, None).unwrap_err().contains("more than 1000 points"));
    }

    #[test]
    fn what_a_review_found_in_the_readers_and_the_writer() {
        // A QGIS header is a `.points` file with or without its `#CRS:` line, past comments; a CSV that lists mapX first is not.
        let rows = "-74.0,4.5,10,-20,1,0,0,0\n-73.0,4.4,300,-40,1,0,0,0\n";
        for text in [
            format!("mapX,mapY,sourceX,sourceY,enable,dX,dY,residual\n{rows}"),
            format!("# made by hand\n#CRS: EPSG:4326\nmapX,mapY,sourceX,sourceY,enable,dX,dY,residual\n{rows}"),
        ] {
            let l = read(&text, None).unwrap();
            assert_eq!((l.format, l.points[0].row), (Format::Points, 20.0), "{text}");
        }
        assert_eq!(detect("mapX,mapY,sourceX,sourceY\n1,2,3,4\n"), Format::Csv);
        // `#CRS:` with nothing after it says no system.
        let l = read("#CRS: \nmapX,mapY,sourceX,sourceY,enable,dX,dY,residual\n1,2,3,-4,1,0,0,0\n", None).unwrap();
        assert_eq!((l.crs, l.points.len()), (None, 1));
        // The cells past the header's are left out, and said.
        let l = read("sourceX,sourceY,mapX,mapY\n5,6,7,8,9,10\n1,2,3,4\n", None).unwrap();
        assert_eq!(l.points.len(), 2);
        assert!(l.notes.iter().any(|n| n.loss.is_some() && n.text.contains("1 row(s) have more cells than the header names")));
        assert!(read("sourceX,sourceY,mapX,mapY\n1,2,3,4\n", None).unwrap().notes.is_empty());
        // An IIIF annotation says the size of the image it was made for.
        let feature = r#"{"type":"Feature","properties":{"resourceCoords":[1,2]},"geometry":{"type":"Point","coordinates":[10,20]}}"#;
        let annotation = |target: &str| {
            format!(
                r#"{{"@context":["http://iiif.io/api/extension/georef/1/context.json"],"motivation":"georeferencing","target":{target},"body":{{"type":"FeatureCollection","features":[{feature}]}}}}"#
            )
        };
        assert_eq!(
            read(&annotation(r#"{"type":"Canvas","id":"x","width":640,"height":480}"#), None).unwrap().target_size,
            Some((640, 480))
        );
        assert_eq!(
            read(&annotation(r#"{"type":"SpecificResource","source":{"id":"x","width":10,"height":20}}"#), None).unwrap().target_size,
            Some((10, 20))
        );
        assert_eq!(read(&annotation(r#"{"type":"Canvas","id":"x"}"#), None).unwrap().target_size, None);
        // A local engineering system has no longitude and latitude to write.
        let pts = [pt(0.0, 0.0, 100.0, 200.0, true)];
        let target = Target { id: "file:a.tif", width: 10, height: 10 };
        assert!(write(Format::Iiif, &out(&pts, Crs::Engineering, Some(target))).unwrap_err().contains("engineering"));
    }

    #[test]
    fn a_huge_cell_is_not_echoed_whole() {
        let cell = "x".repeat(1 << 20);
        let text = format!("sourceX,sourceY,mapX,mapY\n1,2,3,4\n{cell},2,3,4\n");
        let l = read(&text, None).unwrap();
        let note = l.notes.iter().find(|n| n.loss.is_some()).unwrap();
        assert!(note.text.len() < 400 && note.text.contains('…'), "{}", note.text.len());
    }

    #[test]
    fn columns_the_reader_has_no_use_for_are_named() {
        let l = read("sourceX,sourceY,mapX,mapY,name,note\n1,2,3,4,a,b\n", None).unwrap();
        let note = l.notes.iter().find(|n| n.loss.is_some()).unwrap();
        assert!(note.text.contains("name, note") && note.text.contains("aren't read"), "{}", note.text);
        // A `.points` file's own offsets are documented as ignored: nothing to say.
        let l = read(DEGREES, None).unwrap();
        assert!(l.notes.iter().all(|n| !n.text.contains("aren't read")), "{:?}", l.notes);
        // A blank switch, or the comma a spreadsheet leaves at the end of a line, is a point switched on; a header's trailing
        // comma names no column.
        let l = read("sourceX,sourceY,mapX,mapY,enable,\n1,2,3,4,,\n5,6,7,8,0,\n", None).unwrap();
        assert_eq!(l.points.iter().map(|p| p.on).collect::<Vec<_>>(), [true, false]);
        assert!(l.notes.iter().all(|n| !n.text.contains("aren't read")), "{:?}", l.notes);
        assert_eq!(read("1,2,3,4,\n", None).unwrap().points.len(), 1);
        // A header of many unread columns names the first five and counts the rest.
        let header = format!("sourceX,sourceY,mapX,mapY,{}", (0..40).map(|i| format!("c{i}")).collect::<Vec<_>>().join(","));
        let l = read(&format!("{header}\n1,2,3,4\n"), None).unwrap();
        let note = l.notes.iter().find(|n| n.text.contains("aren't read")).unwrap();
        assert!(note.text.contains("c0, c1, c2, c3, c4, and 35 more") && note.text.len() < 200, "{}", note.text);
        // A header naming a needed column twice is refused: one of them would be lost.
        assert!(read("sourceX,sourceY,mapX,mapY,x\n1,2,3,4,5\n", None).unwrap_err().contains("twice"));
        // A SpecificResource target has a source whatever: only a selector is a mask.
        let feature = r#"{"type":"Feature","properties":{"resourceCoords":[1,2]},"geometry":{"type":"Point","coordinates":[10,20]}}"#;
        let annotation = |target: &str| {
            format!(
                r#"{{"@context":["http://iiif.io/api/extension/georef/1/context.json"],"motivation":"georeferencing","target":{target},"body":{{"type":"FeatureCollection","features":[{feature}]}}}}"#
            )
        };
        let no_mask = annotation(r#"{"type":"SpecificResource","source":{"id":"x"}}"#);
        assert!(read(&no_mask, None).unwrap().notes.iter().all(|n| !n.text.contains("resource mask")));
        let mask = annotation(r#"{"type":"SpecificResource","source":{"id":"x"},"selector":{"type":"SvgSelector"}}"#);
        assert!(read(&mask, None).unwrap().notes.iter().any(|n| n.text.contains("resource mask")));
        let in_source = annotation(r#"{"type":"SpecificResource","source":{"id":"x","selector":{"type":"SvgSelector"}}}"#);
        assert!(read(&in_source, None).unwrap().notes.iter().any(|n| n.text.contains("resource mask")));
        // An annotation is parsed whole, so one over the IIIF limit is refused before it is.
        let big = format!("{{\"x\":\"{}\"}}", "a".repeat(MAX_IIIF_BYTES));
        assert!(read(&big, Some(Format::Iiif)).unwrap_err().contains("larger than 2 MB"));
        // A first line that names no column is a data line: it is skipped and counted like any other that can't be read.
        let l = read("N/A,2,3,4\n1,2,3,4\n", None).unwrap();
        assert_eq!(l.points.len(), 1);
        assert!(l.notes.iter().any(|n| n.text.contains("1 row(s) skipped") && n.text.contains("line 1")), "{:?}", l.notes);
        assert!(read("a,b,c,d\n1,2,3,4\n", Some(Format::Points)).is_err(), "a QGIS file has its header");
        assert!(read("a,b,c,d\n", None).is_err(), "no point to read");
        // A header with some of its columns named but not all is still refused.
        assert!(read("sourceX,sourceY,mapX,foo\n1,2,3,4\n", None).unwrap_err().contains("doesn't name"));
        // A spreadsheet's double quotes are not part of a name or a number.
        let l = read("\"sourceX\",\"sourceY\",\"mapX\",\"mapY\"\n\"1\",\"2\",\"3\",\"4\"\n", None).unwrap();
        assert_eq!(l.points, vec![pt(1.0, 2.0, 3.0, 4.0, true)]);
        // How many points the IIIF writer wrote as active, switched off as they were.
        let pts = [pt(1.0, 2.0, 3.0, 4.0, false), pt(2.0, 3.0, 4.0, 5.0, false), pt(3.0, 4.0, 5.0, 6.0, true)];
        let target = Target { id: "file:a.tif", width: 10, height: 10 };
        let (_, notes) = write(Format::Iiif, &out(&pts, Crs::LonLat, Some(target))).unwrap();
        assert!(notes.iter().any(|n| n.text.starts_with("2 point(s) switched off")), "{notes:?}");
    }

    #[test]
    fn a_systems_definition_is_written_and_its_notes_are_kept() {
        // A system read from a definition is written as that definition, and reads back as the same system.
        let bound = crate::raster::wkt::tests::BOUND_BY_A_GRID;
        let grid = Crs::parse(bound).unwrap();
        let pts = [pt(1.0, 2.0, 500_000.0, 5_000_000.0, true)];
        let (text, _) = write(Format::Csv, &Out { transformation: None, ..out(&pts, grid, None) }).unwrap();
        assert!(text.starts_with("#CRS: BOUNDCRS["), "{}", text.lines().next().unwrap());
        assert_eq!(read(&text, None).unwrap().crs, Some(grid));
        // One given as a PROJ string is written as that, which is all its definition, and reads back as a system of its own.
        let utm = Crs::parse("+proj=utm +zone=33 +datum=WGS84").unwrap();
        let (text, _) = write(Format::Csv, &Out { transformation: None, ..out(&pts, utm, None) }).unwrap();
        assert!(read(&text, None).unwrap().crs.is_some_and(|c| c.epsg() == 0), "{}", text.lines().next().unwrap());
        // An ordinary system keeps its code.
        let (text, _) = write(Format::Csv, &Out { transformation: None, ..out(&pts, Crs::Epsg(32633), None) }).unwrap();
        assert!(text.starts_with("#CRS: EPSG:32633\n"));
        // What a definition keeps to say (a grid shift it can't apply) is said when it is read.
        let l = read(&format!("#CRS: {bound}\n1,2,3,4\n"), None).unwrap();
        assert!(l.notes.iter().any(|n| n.text.starts_with("#CRS: ")), "{:?}", l.notes);
    }

    #[test]
    fn a_quoted_qgis_header_is_points() {
        let header = r#""mapX","mapY","sourceX","sourceY","enable","dX","dY","residual""#;
        let l = read(&format!("{header}\n1,2,3,-4,1,0,0,0\n"), None).unwrap();
        assert_eq!((l.format, l.points[0].row), (Format::Points, 4.0));
        // Without its residual column a header is CSV, quoted or not.
        assert_eq!(detect("\"mapX\",\"mapY\",\"sourceX\",\"sourceY\"\n1,2,3,4\n"), Format::Csv);
    }

    #[test]
    fn a_second_system_line_is_said() {
        let one = read("#CRS: EPSG:4326\n1,2,3,4\n", None).unwrap();
        assert!(one.notes.iter().all(|n| !n.text.contains("coordinate systems")), "{:?}", one.notes);
        let two = read("#CRS: EPSG:4326\n1,2,3,4\n#CRS: EPSG:3857\n5,6,7,8\n", None).unwrap();
        assert_eq!(two.crs, Some(Crs::WebMercator));
        let note = two.notes.iter().find(|n| n.text.contains("coordinate systems")).expect("a note");
        assert!(note.loss.is_some() && note.text.contains("gives 2 coordinate systems"), "{}", note.text);
        // An empty line names no system and replaces nothing.
        let empty = read("#CRS: EPSG:4326\n#CRS:\n1,2,3,4\n", None).unwrap();
        assert!(empty.notes.iter().all(|n| !n.text.contains("coordinate systems")), "{:?}", empty.notes);
    }

    #[test]
    fn a_quoted_cell_may_hold_the_separator() {
        let l = read("name,sourceX,sourceY,mapX,mapY\n\"Plaza, Central\",1,2,3,4\n5,6,7,8,\"Calle 5, Norte\"\n", None).unwrap();
        // The first row reads; the second has a quoted cell where mapY is, which isn't a number: skipped and counted.
        assert_eq!(l.points, vec![pt(1.0, 2.0, 3.0, 4.0, true)]);
        assert!(l.notes.iter().any(|n| n.text.contains("1 row(s) skipped") && n.text.contains("line 3")), "{:?}", l.notes);
        // A quoted separator at the end of a row isn't an extra cell, and a quoted column name may hold one.
        let l = read("sourceX,sourceY,mapX,mapY,\"note, long\"\n1,2,3,4,\"a, b\"\n", None).unwrap();
        assert_eq!(l.points.len(), 1);
        assert!(l.notes.iter().all(|n| !n.text.contains("more cells")), "{:?}", l.notes);
        assert!(l.notes.iter().any(|n| n.text.contains("note, long")), "the unread column is named whole: {:?}", l.notes);
    }

    #[test]
    fn a_column_that_holds_the_word_residual_is_not_qgis_and_a_blank_trailing_cell_is_no_extra() {
        // `residual_note` isn't the `residual` column: the file is CSV, and its sourceY keeps its sign.
        let t = "\"mapX\",\"mapY\",\"sourceX\",\"sourceY\",\"residual_note\"\n1,2,3,4,ok\n";
        assert_eq!(detect(t), Format::Csv);
        assert!(read(t, None).unwrap().points.iter().all(|p| p.row == 4.0));
        assert_eq!(detect("mapX,mapY,sourceX,sourceY,enable,dX,dY,residual\n1,2,3,-4,1,0,0,0\n"), Format::Points);
        // A blank cell past the header leaves nothing out; one with text does.
        let l = read("sourceX,sourceY,mapX,mapY\n1,2,3,4,\n", None).unwrap();
        assert!(l.notes.iter().all(|n| !n.text.contains("more cells")), "{:?}", l.notes);
        let l = read("sourceX,sourceY,mapX,mapY\n1,2,3,4,5\n", None).unwrap();
        assert!(l.notes.iter().any(|n| n.text.contains("1 row(s) have more cells")), "{:?}", l.notes);
    }

    #[test]
    fn the_quoting_rules_are_one() {
        // A quoted `;` in a name doesn't choose the separator; a stray quote in a cell is text, not an opened quote.
        let l = read("sourceX,\"a;b\",sourceY,mapX,mapY\n1,x,2,3,4\n", None).unwrap();
        assert_eq!(l.points, vec![pt(1.0, 2.0, 3.0, 4.0, true)]);
        let l = read("sourceX,sourceY,mapX,mapY,name,enable\n1,2,3,4,a\"b,0\n", None).unwrap();
        assert_eq!(l.points, vec![pt(1.0, 2.0, 3.0, 4.0, false)], "enable is read past the stray quote");
        // A quote after spaces at the start of a cell opens it.
        let l = read("sourceX,sourceY,mapX,mapY,name\n1,2,3,4, \"a, b\"\n", None).unwrap();
        assert_eq!(l.points.len(), 1);
        assert!(l.notes.iter().all(|n| !n.text.contains("more cells")), "{:?}", l.notes);
    }

    #[test]
    fn only_the_last_system_line_is_read() {
        // The lines before the last aren't parsed (a definition parsed stays registered for the process): an unreadable
        // one doesn't refuse a file whose last line is good, and the file says it names several.
        let l = read("#CRS: nonsense\n#CRS: EPSG:4326\n1,2,3,4\n", None).unwrap();
        assert_eq!(l.crs, Some(Crs::LonLat));
        assert!(l.notes.iter().any(|n| n.text.contains("gives 2 coordinate systems")), "{:?}", l.notes);
        // The last one, unreadable, refuses; and a file with no point doesn't parse any.
        assert!(read("#CRS: EPSG:4326\n#CRS: nonsense\n1,2,3,4\n", None).unwrap_err().contains("can't be read"));
        assert!(read("#CRS: nonsense\nsourceX,sourceY,mapX,mapY\n", None).unwrap_err().contains("no control point"));
    }

    #[test]
    fn a_doubled_quote_inside_a_quoted_cell_is_one_quote_of_its_text() {
        // RFC 4180: the row a spreadsheet writes for a name that holds quotes and a comma reads, whole.
        let l = read("name,sourceX,sourceY,mapX,mapY\n\"Plaza \"\"Central, Norte\"\"\",1,2,3,4\n", None).unwrap();
        assert_eq!(l.points, vec![pt(1.0, 2.0, 3.0, 4.0, true)]);
        assert!(l.notes.iter().all(|n| !n.text.contains("skipped") && !n.text.contains("more cells")), "{:?}", l.notes);
        // A cell of only a doubled quote is an empty quoted text; the next cell is not swallowed.
        let l = read("sourceX,sourceY,mapX,mapY,name\n1,2,3,4,\"\"\"\"\n5,6,7,8,x\n", None).unwrap();
        assert_eq!(l.points.len(), 2);
        // One pass: a cell of a million spaces and then a million quotes (what made the old walk re-read the spaces at each
        // quote) is read in a blink, not quadratically.
        let long = format!("sourceX,sourceY,mapX,mapY\n1,2,3,4\n{}{}\n", " ".repeat(1 << 20), "\"".repeat(1 << 20));
        let started = std::time::Instant::now();
        let l = read(&long, None).unwrap();
        assert_eq!(l.points.len(), 1);
        assert!(started.elapsed() < std::time::Duration::from_secs(5), "{:?}", started.elapsed()); // test-wait: a bound on one pass, not a wait
        // A column named with quotes is shown as its name in the notice that says it isn't read.
        let l = read("sourceX,sourceY,mapX,mapY,\"Plaza \"\"Central\"\"\"\n1,2,3,4,x\n", None).unwrap();
        assert!(l.notes.iter().any(|n| n.text.contains("Plaza \"Central\"") && !n.text.contains("\"\"")), "{:?}", l.notes);
    }

    #[test]
    fn an_altitude_and_a_stored_definition_are_not_lost_in_silence() {
        // A third coordinate isn't read, and the file says how many carry one; a clean annotation says nothing.
        let feature = |coords: &str| {
            format!(r#"{{"type":"Feature","properties":{{"resourceCoords":[1,2]}},"geometry":{{"type":"Point","coordinates":{coords}}}}}"#)
        };
        let text = |features: &[String]| {
            format!(
                r#"{{"@context":["http://iiif.io/api/extension/georef/1/context.json"],"motivation":"georeferencing","body":{{"type":"FeatureCollection","features":[{}]}}}}"#,
                features.join(",")
            )
        };
        let l = read(&text(&[feature("[10,20,100]"), feature("[11,21]"), feature("[12,22,5]")]), None).unwrap();
        assert_eq!(l.points.len(), 3);
        assert!(l.notes.iter().any(|n| n.loss.is_some() && n.text.starts_with("2 point(s) have an altitude")), "{:?}", l.notes);
        let l = read(&text(&[feature("[10,20]"), feature("[11,21]"), feature("[12,22]")]), None).unwrap();
        assert!(l.notes.iter().all(|n| !n.text.contains("altitude")), "{:?}", l.notes);
        // A `.points` file writes the definition a system was read from, as the CSV does: a grid shift stays in it.
        let bound = crate::raster::wkt::tests::BOUND_BY_A_GRID;
        let grid = Crs::parse(bound).unwrap();
        let pts = [pt(1.0, 2.0, 500_000.0, 5_000_000.0, true)];
        let (text, _) = write(Format::Points, &Out { transformation: None, ..out(&pts, grid, None) }).unwrap();
        assert!(text.starts_with("#CRS: BOUNDCRS["), "{}", text.lines().next().unwrap());
        assert_eq!(read(&text, None).unwrap().crs, Some(grid));
        // One with only a PROJ string is written as the WKT made for it, which a `.points` file needs.
        let utm = Crs::parse("+proj=utm +zone=33 +datum=WGS84").unwrap();
        let (text, _) = write(Format::Points, &Out { transformation: None, ..out(&pts, utm, None) }).unwrap();
        assert!(text.lines().next().unwrap().contains('['), "{}", text.lines().next().unwrap());
    }

    #[test]
    fn a_definition_with_line_breaks_is_written_on_one_line() {
        // A WKT pasted from a file that breaks its lines: the `#CRS:` line holds it whole and the file reads back.
        let broken = crate::raster::wkt::tests::BOUND_BY_A_GRID.replace(",", ",\n  ");
        let grid = Crs::parse(&broken).unwrap();
        let pts = [pt(1.0, 2.0, 500_000.0, 5_000_000.0, true)];
        for format in [Format::Csv, Format::Points] {
            let (text, _) = write(format, &Out { transformation: None, ..out(&pts, grid, None) }).unwrap();
            let first = text.lines().next().unwrap();
            assert!(first.starts_with("#CRS: ") && first.contains("TARGETCRS") && !first.contains('\n'), "{format:?}: {first}");
            let l = read(&text, Some(format)).unwrap();
            assert_eq!(l.points.len(), 1, "{format:?}");
            assert!(l.crs.is_some_and(|c| c.epsg() == 0), "{format:?}");
            assert!(l.notes.iter().all(|n| !n.text.contains("skipped")), "{format:?}: {:?}", l.notes);
        }
    }

    #[test]
    fn a_first_row_that_starts_with_a_name_like_word_is_a_row_not_a_header() {
        // `x,2,3,4` has a number in it: it is a data line that can't be read, skipped and counted, and the file is read.
        let l = read("x,2,3,4\n1,2,3,4\n5,6,7,8\n", None).unwrap();
        assert_eq!(l.points, vec![pt(1.0, 2.0, 3.0, 4.0, true), pt(5.0, 6.0, 7.0, 8.0, true)]);
        assert!(l.notes.iter().any(|n| n.text.contains("1 row(s) skipped") && n.text.contains("line 1")), "{:?}", l.notes);
        let l = read("lat,2,3,4,1\n1,2,3,4\n", None).unwrap();
        assert_eq!(l.points.len(), 1);
        // A real header, and the file whose only row is the unreadable one.
        assert_eq!(read("sourceX,sourceY,mapX,mapY\n1,2,3,4\n", None).unwrap().points.len(), 1);
        assert!(read("x,2,3,4\n", None).unwrap_err().contains("no row could be read"));
    }

    #[test]
    fn the_offset_columns_are_a_points_files_own_and_a_csvs_are_data() {
        // QGIS's own offsets are derived and rewritten on save: nothing said. A CSV's `residual` column may hold data.
        let l = read("mapX,mapY,sourceX,sourceY,enable,dX,dY,residual\n1,2,3,-4,1,0,0,0\n", None).unwrap();
        assert!(l.notes.iter().all(|n| !n.text.contains("aren't read")), "{:?}", l.notes);
        let l = read("sourceX,sourceY,mapX,mapY,residual\n1,2,3,4,0.5\n", None).unwrap();
        assert!(l.notes.iter().any(|n| n.loss.is_some() && n.text.contains("residual") && n.text.contains("aren't read")), "{:?}", l.notes);
    }

    #[test]
    fn a_header_is_whole_or_refused() {
        // A numeric name on an unused column doesn't make the header a data row: the four columns are named.
        let l = read("mapX,mapY,sourceX,sourceY,2026\n10,20,1,2,0\n", None).unwrap();
        assert_eq!((l.points[0].col, l.points[0].row, l.points[0].x, l.points[0].y), (1.0, 2.0, 10.0, 20.0));
        // A line that names none of them stays a data line to skip.
        let l = read("sourceX,sourceY,mapX,mapY\nx,2,3,4\n1,2,3,4\n", None).unwrap();
        assert_eq!(l.points.len(), 1);
        // A header the cell cap would cut loses the names past it, a switch column among them: refused, either separator.
        for sep in [",", " "] {
            let header = format!("sourceX{sep}sourceY{sep}mapX{sep}mapY{}{sep}enable", format!("{sep}u").repeat(1020));
            let e = read(&format!("{header}\n1{sep}2{sep}3{sep}4\n"), None).unwrap_err();
            assert!(e.contains("columns or more"), "{e}");
        }
    }

    #[test]
    fn a_header_with_two_switch_columns_is_refused() {
        let e = read("sourceX,sourceY,mapX,mapY,enable,use\n1,2,3,4,1,0\n", None).unwrap_err();
        assert!(e.contains("two switch columns"), "{e}");
        assert!(!read("sourceX,sourceY,mapX,mapY,use\n1,2,3,4,0\n", None).unwrap().points[0].on);
    }

    #[test]
    fn a_shown_cell_is_cut_only_when_its_text_is_long() {
        assert_eq!(shown("a\"\"b"), "a\"b", "two quotes are one, and that is no cut");
        assert_eq!(shown(&"é".repeat(32)), "é".repeat(32));
        assert_eq!(shown(&"é".repeat(33)), format!("{}…", "é".repeat(32)));
    }

    #[test]
    fn the_separator_is_picked_the_same_for_a_line_of_millions() {
        assert_eq!(separator_of(&",".repeat(1 << 20)), Some(','));
        assert_eq!(separator_of("a,b;c\td"), Some('\t'));
        assert_eq!(separator_of("a,b;c"), Some(';'));
        assert_eq!(separator_of("a,b"), Some(','));
        assert_eq!(separator_of("a b c"), None);
        assert_eq!(separator_of("\"a,b\" c"), None, "a separator inside quotes is not one");
    }

    #[test]
    fn a_line_is_cut_into_a_bounded_number_of_cells() {
        // A row followed by thousands of separators is read, and the cells past the header are said once, as extra.
        let long = format!("{},x", ",".repeat(5000));
        let l = read(&format!("sourceX,sourceY,mapX,mapY\n1,2,3,4{long}\n5,6,7,8\n"), None).unwrap();
        assert_eq!(l.points.len(), 2);
        assert!(l.notes.iter().any(|n| n.text.contains("1 row(s) have more cells")), "{:?}", l.notes);
        // The same with the whitespace separator.
        let words = " 9".repeat(5000);
        let l = read(&format!("sourceX sourceY mapX mapY\n1 2 3 4{words}\n5 6 7 8\n"), None).unwrap();
        assert_eq!(l.points.len(), 2);
        assert!(l.notes.iter().any(|n| n.text.contains("1 row(s) have more cells")), "{:?}", l.notes);
        // A line of a million separators costs a bounded vector, not a million entries, and is read within a bound.
        let started = std::time::Instant::now();
        let l = read(&format!("sourceX,sourceY,mapX,mapY\n1,2,3,4\n{}x\n", ",".repeat(1 << 20)), None).unwrap();
        assert_eq!(l.points.len(), 1);
        assert!(started.elapsed() < std::time::Duration::from_secs(5), "{:?}", started.elapsed()); // test-wait: a bound on one pass, not a wait
    }

    #[test]
    fn format_ids_and_detection() {
        for f in [Format::Points, Format::Iiif, Format::Csv] {
            assert_eq!(Format::parse(f.id()), Some(f));
        }
        assert_eq!(Format::parse("shp"), None);
        assert_eq!(detect(DEGREES), Format::Points);
        assert_eq!(detect("  {\"a\":1}"), Format::Iiif);
        assert_eq!(detect("1,2,3,4"), Format::Csv);
    }
}
