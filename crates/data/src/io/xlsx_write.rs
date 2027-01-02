//! Writes a layer's attributes as an `.xlsx` workbook (ECMA-376): one sheet named after the layer,
//! a bold header row that stays in view, text as inline strings (never formulas), numbers, yes/no
//! and dates as such. Geometry isn't written, but a point layer's places can go in two columns
//! ([`PlacedSheet`]).

use std::borrow::Cow;
use std::fmt::Write as _;
use std::io::Write;

use crate::capped::Limit;
use crate::error::ErrorCode;
use crate::loss::{LossCode, Note};
use crate::raster::{Crs, Reprojection};
use crate::{Coord, DataError, Dataset, Date, DateTime, Geometry, GeometryType, Result, RowRef, ValueRef};
use rustgis_geom::Extent;

/// The most rows (the header's included), columns and characters in a cell an Excel sheet holds.
const MAX_ROWS: usize = 1_048_576;
const MAX_COLUMNS: usize = 16_384;
const MAX_CELL: usize = 32_767;
/// The largest whole number of 15 digits, all Excel keeps.
const MAX_EXACT: u64 = 999_999_999_999_999;
/// Excel's day number of 1970-01-01, and of 1900-03-01, before which it counts a day that never was.
const EPOCH: i64 = 25_569;
const FIRST_DAY: i64 = 61;

/// The styles of `styles.xml`'s `cellXfs`.
const BOLD: u8 = 1;
const DATE: u8 = 2;
const DATE_TIME: u8 = 3;

/// The day number Excel holds `date` as; `None` for one it can't.
fn date_serial(date: Date) -> Option<i64> {
    Some(i64::from(date.days()) + EPOCH).filter(|d| *d >= FIRST_DAY)
}

/// The day number, with its time as the fraction, of `time`; `None` for one with a zone or finer
/// than a millisecond, which a cell's date can't hold.
fn time_serial(time: DateTime) -> Option<f64> {
    if time.offset().is_some() || time.micros() % 1_000 != 0 {
        return None;
    }
    Some(time.micros() as f64 / 86_400_000_000.0 + EPOCH as f64).filter(|d| *d >= FIRST_DAY as f64)
}

/// `text` as XML content, what XML can't hold (and a carriage return, which reading would turn
/// into a line feed) escaped as Excel escapes it, `_xHHHH_`; so is the `_` of text that already
/// looks like such an escape.
fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (at, c) in text.char_indices() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\t' | '\n' => out.push(c),
            '_' if looks_escaped(text.get(at..).unwrap_or_default()) => out.push_str("_x005F_"),
            c if c < ' ' || matches!(c, '\u{fffe}' | '\u{ffff}') => {
                let _ = write!(out, "_x{:04X}_", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out
}

fn looks_escaped(text: &str) -> bool {
    text.strip_prefix("_x").and_then(|rest| rest.get(..4)).is_some_and(|hex| hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The sheet's name for a layer called `name`: Excel's has at most 31 characters, none of
/// `[]:*?/\`, no apostrophe at either end, and isn't `History`.
fn sheet_name(name: &str) -> String {
    let mut length = 0;
    let cut: String = name
        .chars()
        .map(|c| if c.is_control() || matches!(c, '[' | ']' | ':' | '*' | '?' | '/' | '\\' | '\u{fffe}' | '\u{ffff}') { '_' } else { c })
        .take_while(|c| {
            length += c.len_utf16();
            length <= 31
        })
        .collect();
    let cut = cut.trim_matches('\'');
    if cut.is_empty() || cut.eq_ignore_ascii_case("history") { "Sheet1".to_string() } else { cut.to_string() }
}

/// Whether Excel reads `number` as 0: one nearer to it than the smallest normal double.
fn too_small(number: f64) -> bool {
    number.is_subnormal()
}

/// Whether `value` leaves a cell that reading takes as empty.
fn blank(value: ValueRef<'_>) -> bool {
    match value {
        ValueRef::Null => true,
        ValueRef::Text(text) => text.trim().is_empty(),
        ValueRef::Float(f) => !f.is_finite(),
        _ => false,
    }
}

/// What an export to `target` says of `ds`: its geometry left out, the records reading it back
/// leaves out, and what its sheet holds as something else.
pub(super) fn notes(ds: &Dataset, target: &str) -> Result<Vec<Note>> {
    attribute_notes(ds, None, target)
}

/// [`notes`], for a sheet with the places of `places` too: their geometry isn't said to be left
/// out here, and a record with a place isn't an empty row.
fn attribute_notes(ds: &Dataset, places: Option<(&PlacedSheet<'_>, &Reprojection)>, target: &str) -> Result<Vec<Note>> {
    let (mut geometry, mut long, mut dates, mut empty, mut tiny) = (0usize, 0usize, 0usize, 0usize, 0usize);
    for row in ds.features.rows() {
        crate::progress::check()?;
        geometry += usize::from(places.is_none() && row.has_geometry());
        empty += usize::from(row.values().all(blank) && places.is_none_or(|(sheet, to)| sheet.cells(to, row).into_iter().all(blank)));
        for value in row.values() {
            match value {
                ValueRef::Int(i) if i.unsigned_abs() > MAX_EXACT => long += 1,
                ValueRef::Float(f) if too_small(f) => tiny += 1,
                ValueRef::Date(d) if date_serial(d).is_none() => dates += 1,
                ValueRef::DateTime(t) if time_serial(t).is_none() => dates += 1,
                _ => {}
            }
        }
    }
    let mut notes = Vec::new();
    if geometry > 0 {
        let (what, its) = if geometry == 1 { ("feature", "its") } else { ("features", "their") };
        let text = format!("{target}: the geometry of {geometry} {what} isn't written to an Excel file, only {its} attributes");
        notes.push(Note::loss(LossCode::DroppedGeometry, text));
    }
    if empty > 0 {
        let what = if empty == 1 { "record with no values is an empty row" } else { "records with no values are empty rows" };
        let text = format!("{target}: {empty} {what}, which adding the file back leaves out");
        notes.push(Note::loss(LossCode::DroppedFeature, text));
    }
    if long > 0 {
        let what = if long == 1 { "whole number over 15 digits was" } else { "whole numbers over 15 digits were" };
        let them = if long == 1 { "it" } else { "them" };
        notes.push(Note::plain(format!("{target}: {long} {what} written as text, as Excel would round {them}")));
    }
    if dates > 0 {
        let what = if dates == 1 { "date Excel can't hold was" } else { "dates Excel can't hold were" };
        notes.push(Note::plain(format!("{target}: {dates} {what} written as text")));
    }
    if tiny > 0 {
        let (what, them) = if tiny == 1 { ("number too small for Excel was", "it") } else { ("numbers too small for Excel were", "them") };
        notes.push(Note::plain(format!("{target}: {tiny} {what} written as text, as it would read {them} as 0")));
    }
    let sheet = sheet_name(&ds.name);
    if sheet != ds.name {
        notes.push(Note::plain(format!("{target}: the sheet is named '{sheet}', as Excel can't name one '{}'", ds.name)));
    }
    Ok(notes)
}

/// An Excel file of a point layer with each feature's longitude and latitude (WGS 84) in two
/// columns before its attributes, named as a CSV's are. Each place is worked out as its row is
/// written, so no copy of the layer is held.
pub struct PlacedSheet<'a> {
    ds: &'a Dataset,
    to: Reprojection,
    names: [String; 2],
}

impl<'a> PlacedSheet<'a> {
    /// Refused for a layer not of points, and for one with no place on the globe.
    pub fn of(ds: &'a Dataset) -> Result<Self> {
        if ds.geometry_type != GeometryType::Point {
            return Err(DataError::Format("longitude and latitude columns are for a point layer".into()));
        }
        let to = ds.lonlat_conversion().map_err(DataError::of_conversion)?;
        Ok(Self { ds, to, names: super::csv_coordinate_names(&ds.fields) })
    }

    /// The workbook, within `limit`, or what the memory plans for one where there is none.
    pub fn bytes(&self, limit: &Limit) -> Result<Vec<u8>> {
        within(self.ds, Some(self), limit)
    }

    /// The workbook at `path`, which is left as it was when it can't be written.
    pub fn write(&self, path: &std::path::Path) -> Result<()> {
        crate::open_guard::check(path)?;
        super::write_atomic(path, &self.bytes(&Limit::none())?)?;
        Ok(())
    }

    /// What an export to `target` says of the places and of the attributes, and the box of the
    /// places written.
    pub fn notes(&self, target: &str) -> Result<(Vec<Note>, Extent)> {
        // Counts of what is written, not the writing: not a missing grid's loss.
        let to = self.ds.lonlat_conversion().map(Reprojection::unnoted).map_err(DataError::of_conversion)?;
        let mut extent = Extent::EMPTY;
        let (mut several, mut none, mut unplaced, mut tiny) = (0usize, 0usize, 0usize, 0usize);
        for row in self.ds.features.rows() {
            crate::progress::check()?;
            // Counted whatever becomes of the point that is written.
            several += usize::from(row.coord_count() > 1);
            match placed(&to, row) {
                Placed::NoGeometry => {}
                Placed::NoPoint => none += 1,
                Placed::NoPlace => unplaced += 1,
                Placed::At(c) => {
                    tiny += usize::from(too_small(c.x)) + usize::from(too_small(c.y));
                    extent.expand(c);
                }
            }
        }
        let mut notes = Vec::new();
        let mut lost = |count: usize, one: &str, more: &str, why: &str| {
            if count > 0 {
                let what = if count == 1 { one.to_string() } else { format!("{count} {more}") };
                notes.push(Note::loss(LossCode::DroppedGeometry, format!("{target}: {what} {why}")));
            }
        };
        lost(several, "1 feature has", "features have", "more than one point: a row holds one, so the others aren't written");
        lost(none, "1 feature has", "features have", "a geometry with no point to write, so the longitude and latitude are empty");
        lost(unplaced, "1 feature has", "features have", "a place that can't be given in longitude and latitude, so those are empty");
        if tiny > 0 {
            let what = if tiny == 1 {
                "1 coordinate too small for Excel was".into()
            } else {
                format!("{tiny} coordinates too small for Excel were")
            };
            notes.push(Note::loss(LossCode::ChangedRounded, format!("{target}: {what} written as 0, as Excel would read it")));
        }
        let [x, y] = &self.names;
        if x != "longitude" || y != "latitude" {
            notes.push(Note::plain(format!(
                "{target}: the coordinates are in columns '{x}' and '{y}', as the layer has a field of the usual name"
            )));
        }
        notes.extend(attribute_notes(self.ds, Some((self, &to)), target)?);
        Ok((notes, extent))
    }

    /// The two cells of `row`, empty where it has no place.
    fn cells(&self, to: &Reprojection, row: RowRef<'_>) -> [ValueRef<'static>; 2] {
        // A coordinate nearer to 0 than Excel can tell is 0.
        let cell = |v: f64| ValueRef::Float(if too_small(v) { 0.0 } else { v });
        match placed(to, row) {
            Placed::At(c) => [cell(c.x), cell(c.y)],
            _ => [ValueRef::Null, ValueRef::Null],
        }
    }
}

/// Where a feature's first point is in longitude and latitude.
enum Placed {
    NoGeometry,
    NoPoint,
    NoPlace,
    At(Coord),
}

fn placed(to: &Reprojection, row: RowRef<'_>) -> Placed {
    let Some(shape) = row.geometry() else { return Placed::NoGeometry };
    let Some(point) = shape.label_point().filter(|c| c.is_finite()) else { return Placed::NoPoint };
    match Dataset::converted_to_lonlat(to, &Geometry::Point(point)).as_deref() {
        Some(Geometry::Point(c)) if c.is_finite() => Placed::At(*c),
        _ => Placed::NoPlace,
    }
}

/// The sheet up to its first cell: the header row stays in view.
const SHEET_HEAD: &str = concat!(
    r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">"#,
    r#"<sheetViews><sheetView workbookViewId="0"><pane ySplit="1" topLeftCell="A2" activePane="bottomLeft" state="frozen"/>"#,
    r#"</sheetView></sheetViews><sheetData><row r="1">"#
);

/// What the memory plans for a workbook that no limit holds, as one written to a file: the sheet,
/// its parts and the zip together.
fn room() -> usize {
    #[cfg(test)]
    if let Some(room) = ROOM.with(std::cell::Cell::get) {
        return room;
    }
    crate::memory::planned(256 << 20, usize::MAX, 1)
}

#[cfg(test)]
thread_local! {
    static ROOM: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// The workbook of `ds`, refused past what a sheet holds before any of it reaches a file, and
/// past `limit`, or what the memory plans for one where there is none.
pub(crate) fn xlsx(ds: &Dataset, _: Crs, limit: &Limit) -> Result<(Vec<u8>, usize)> {
    Ok((within(ds, None, limit)?, 0))
}

/// [`xlsx`], with the places of `places` in two columns before the attributes.
fn within(ds: &Dataset, places: Option<&PlacedSheet<'_>>, limit: &Limit) -> Result<Vec<u8>> {
    if limit.bounded() {
        return workbook(ds, places, limit);
    }
    let most = room();
    let planned = Limit::new(most);
    workbook(ds, places, &planned).map_err(|why| {
        if !planned.passed() {
            return why;
        }
        DataError::Format(ErrorCode::MemoryBudgetExceeded.message(format!(
            "an Excel file of this would take more than the {} MiB there is memory for. Export fewer features or fields, or write it as CSV or GeoPackage.",
            most >> 20
        )))
    })
}

fn workbook(ds: &Dataset, places: Option<&PlacedSheet<'_>>, limit: &Limit) -> Result<Vec<u8>> {
    let rows = ds.features.len().saturating_add(1);
    if rows > MAX_ROWS {
        return Err(DataError::Format(format!("an Excel sheet holds 1,048,576 rows (header included); this export has {rows}")));
    }
    let names: Vec<&str> = places.iter().flat_map(|p| &p.names).chain(ds.fields.iter().map(|f| &f.name)).map(String::as_str).collect();
    let columns = names.len();
    if columns > MAX_COLUMNS {
        return Err(DataError::Format(format!("an Excel sheet holds 16,384 columns; this export has {columns}")));
    }
    let letters: Vec<String> = (0..columns).map(crate::sheets::column_letter).collect();
    // Built in a buffer of the limit, which counts what it allocates and refuses a write past it.
    let sheet = limit.file(|sheet| {
        sheet.write_all(SHEET_HEAD.as_bytes())?;
        for (letter, name) in letters.iter().zip(&names) {
            fits(name, name, 0)?;
            text_cell(sheet, letter, 1, name, BOLD)?;
        }
        sheet.write_all(b"</row>")?;
        for (at, row) in ds.features.rows().enumerate() {
            crate::progress::check()?;
            let number = at + 2;
            write!(sheet, r#"<row r="{number}">"#)?;
            let place = places.map(|sheet| sheet.cells(&sheet.to, row));
            for ((letter, name), value) in letters.iter().zip(&names).zip(place.into_iter().flatten().chain(row.values())) {
                let text: Cow<'_, str> = match value {
                    ValueRef::Null => continue,
                    ValueRef::Text(t) => Cow::Borrowed(t),
                    ValueRef::Bool(b) => {
                        write!(sheet, r#"<c r="{letter}{number}" t="b"><v>{}</v></c>"#, u8::from(b))?;
                        continue;
                    }
                    ValueRef::Int(i) if i.unsigned_abs() <= MAX_EXACT => {
                        number_cell(sheet, letter, number, i, 0)?;
                        continue;
                    }
                    ValueRef::Int(i) => Cow::Owned(i.to_string()),
                    ValueRef::Float(f) if too_small(f) => Cow::Owned(format!("{f:e}")),
                    ValueRef::Float(f) => {
                        if f.is_finite() {
                            number_cell(sheet, letter, number, f, 0)?;
                        }
                        continue;
                    }
                    ValueRef::Date(d) => match date_serial(d) {
                        Some(serial) => {
                            number_cell(sheet, letter, number, serial, DATE)?;
                            continue;
                        }
                        None => Cow::Owned(d.to_string()),
                    },
                    ValueRef::DateTime(t) => match time_serial(t) {
                        Some(serial) => {
                            number_cell(sheet, letter, number, serial, DATE_TIME)?;
                            continue;
                        }
                        None => Cow::Owned(t.to_string()),
                    },
                };
                fits(&text, name, at + 1)?;
                text_cell(sheet, letter, number, &text, 0)?;
            }
            sheet.write_all(b"</row>")?;
        }
        sheet.write_all(b"</sheetData></worksheet>")?;
        Ok(())
    })?;
    let entries = parts(&sheet_name(&ds.name), sheet);
    crate::zip::write_within(&entries, limit)
}

/// Refuses text longer than a cell holds, counted as Excel counts it (UTF-16 units).
fn fits(text: &str, field: &str, row: usize) -> Result<()> {
    let length = text.encode_utf16().count();
    if length <= MAX_CELL {
        return Ok(());
    }
    let at = if row == 0 { "the header".to_string() } else { format!("row {row}") };
    let field: String = field.chars().take(80).collect();
    Err(DataError::Format(format!("an Excel sheet holds 32,767 characters in a cell; field '{field}' in {at} has {length}")))
}

fn text_cell(sheet: &mut dyn Write, column: &str, row: usize, text: &str, style: u8) -> std::io::Result<()> {
    write!(sheet, r#"<c r="{column}{row}" s="{style}" t="inlineStr"><is><t xml:space="preserve">{}</t></is></c>"#, escaped(text))
}

fn number_cell(sheet: &mut dyn Write, column: &str, row: usize, value: impl std::fmt::Display, style: u8) -> std::io::Result<()> {
    write!(sheet, r#"<c r="{column}{row}" s="{style}"><v>{value}</v></c>"#)
}

/// The workbook's parts, its one sheet `sheet` called `name`.
fn parts(name: &str, sheet: Vec<u8>) -> Vec<(String, Vec<u8>)> {
    let workbook = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="{}" sheetId="1" r:id="rId1"/></sheets></workbook>"#,
        escaped(name)
    );
    [
        (
            "[Content_Types].xml",
            r#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/></Types>"#.to_string(),
        ),
        (
            "_rels/.rels",
            r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#.to_string(),
        ),
        ("xl/workbook.xml", workbook),
        (
            "xl/_rels/workbook.xml.rels",
            r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#.to_string(),
        ),
        (
            "xl/styles.xml",
            r#"<?xml version="1.0" encoding="UTF-8"?><styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><numFmts count="2"><numFmt numFmtId="164" formatCode="yyyy\-mm\-dd"/><numFmt numFmtId="165" formatCode="yyyy\-mm\-dd\ hh:mm:ss"/></numFmts><fonts count="2"><font><sz val="11"/><name val="Calibri"/></font><font><b/><sz val="11"/><name val="Calibri"/></font></fonts><fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills><borders count="1"><border/></borders><cellStyleXfs count="1"><xf/></cellStyleXfs><cellXfs count="4"><xf xfId="0"/><xf xfId="0" fontId="1" applyFont="1"/><xf xfId="0" numFmtId="164" applyNumberFormat="1"/><xf xfId="0" numFmtId="165" applyNumberFormat="1"/></cellXfs></styleSheet>"#.to_string(),
        ),
    ]
    .into_iter()
    .map(|(part, xml)| (part.to_string(), xml.into_bytes()))
    .chain([("xl/worksheets/sheet1.xml".to_string(), sheet)])
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Field, FieldType, GeometryType, Value};

    #[test]
    fn a_workbook_past_the_memory_planned_for_it_is_refused() {
        let mut ds = Dataset::new("t", GeometryType::Point, vec![Field::new("text", FieldType::Text)]);
        for _ in 0..100 {
            ds.push_next(None, vec![Value::Text("a".repeat(1_000))]);
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.xlsx");
        ROOM.with(|room| room.set(Some(50_000)));
        let error = crate::io::write_path(&ds, &path).unwrap_err().to_string();
        ROOM.with(|room| room.set(None));
        assert!(error.starts_with("[") && error.contains("CSV or GeoPackage"), "{error}");
        assert!(!path.exists());
        crate::io::write_path(&ds, &path).unwrap();
    }
}
