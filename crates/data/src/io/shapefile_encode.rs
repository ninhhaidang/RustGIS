//! A row's `.shp` and `.dbf` records as bytes, the same ones the `shapefile` and `dbase` crates
//! write, without their per-row map, shapes and strings. Records don't depend on each other (a
//! record's number is filled in as it is written), so rows can be encoded on several threads.

use std::io::{Cursor, Write as _};

use shapefile::dbase::encoding::{DynEncoding, Encoding};

use super::{
    DbfLosses, DbfStyle, FieldText, SHAPEFILE_HEADER, Spec, cut, cut_encoded, dbf_boolean, dbf_date, dbf_float_exponent, shapefile_error,
    shapefile_table,
};
use crate::{Coord, DataError, Field, FieldType, Geometry, GeometryType, Result, RowRef, Value};

/// The byte after a `.dbf`'s last record.
pub(super) const DBF_EOF: u8 = 0x1A;

/// The largest whole number up to which every whole number is exact in an `f64`.
const MAX_EXACT_INT: u64 = 1 << 53;

pub(super) fn size_limit() -> DataError {
    DataError::Format("Shapefile exceeds the format's file size limit; export a smaller area".into())
}

/// A size or an offset in a Shapefile: signed counts of 16-bit words.
pub(super) fn words(bytes: u64) -> Result<i32> {
    i32::try_from(bytes / 2).map_err(|_| size_limit())
}

/// The box of a shape, or of all of them. Which of two equal values stays (`0.0` or `-0.0`) is as
/// the `shapefile` crate has it: the last vertex's in a shape, the first shape's in the header.
#[derive(Clone, Copy)]
pub(super) struct ShpBox {
    min: Coord,
    max: Coord,
}

impl ShpBox {
    pub(super) const EMPTY: Self = Self { min: Coord { x: f64::MAX, y: f64::MAX }, max: Coord { x: f64::MIN, y: f64::MIN } };

    fn add_vertex(&mut self, c: Coord) {
        self.min.x = if self.min.x < c.x { self.min.x } else { c.x };
        self.min.y = if self.min.y < c.y { self.min.y } else { c.y };
        self.max.x = if self.max.x > c.x { self.max.x } else { c.x };
        self.max.y = if self.max.y > c.y { self.max.y } else { c.y };
    }

    pub(super) fn add_box(&mut self, b: Self) {
        self.min.x = if b.min.x < self.min.x { b.min.x } else { self.min.x };
        self.min.y = if b.min.y < self.min.y { b.min.y } else { self.min.y };
        self.max.x = if b.max.x > self.max.x { b.max.x } else { self.max.x };
        self.max.y = if b.max.y > self.max.y { b.max.y } else { self.max.y };
    }

    fn bytes(self) -> [u8; 32] {
        let mut out = [0; 32];
        for (to, v) in out.as_chunks_mut::<8>().0.iter_mut().zip([self.min.x, self.min.y, self.max.x, self.max.y]) {
            to.copy_from_slice(&v.to_le_bytes());
        }
        out
    }
}

/// The shape type a layer of type `gt` is written as.
pub(super) fn shape_type_code(gt: GeometryType, multi_points: bool) -> i32 {
    match gt {
        GeometryType::Point if multi_points => 8,
        GeometryType::Point => 1,
        GeometryType::Polyline => 3,
        GeometryType::Polygon => 5,
        GeometryType::None => 0,
    }
}

/// The header of a `.shp` or `.shx` file of `file_bytes` bytes. Its Z and M ranges are 0.
pub(super) fn shp_header(shape_type: i32, file_bytes: u64, bounds: ShpBox) -> Result<[u8; SHAPEFILE_HEADER]> {
    let mut out = [0; SHAPEFILE_HEADER];
    let mut to = out.as_mut_slice();
    to.write_all(&9994i32.to_be_bytes())?;
    to.write_all(&[0; 20])?;
    to.write_all(&words(file_bytes)?.to_be_bytes())?;
    to.write_all(&1000i32.to_le_bytes())?;
    to.write_all(&shape_type.to_le_bytes())?;
    to.write_all(&bounds.bytes())?;
    Ok(out)
}

/// What [`encode_shape`] wrote: its content's length in 16-bit words, its box, and the vertices
/// and parts it left out of the shape (as [`super::shapefile_geometry_losses`] counts them).
#[cfg_attr(target_arch = "wasm32", allow(dead_code, reason = "the browser counts a file's losses apart from writing it"))]
pub(super) struct ShapeRecord {
    pub(super) words: i32,
    pub(super) bounds: ShpBox,
    pub(super) vertices: usize,
    pub(super) parts: usize,
}

/// A ring to write: its finite vertices, whether the first is repeated to close it, and whether
/// it goes backwards.
struct Ring<'a> {
    coords: &'a [Coord],
    close: bool,
    reverse: bool,
}

fn finite(coords: &[Coord]) -> impl DoubleEndedIterator<Item = Coord> + '_ {
    coords.iter().copied().filter(|c| c.is_finite())
}

impl<'a> Ring<'a> {
    /// An outer ring is written clockwise and a hole counter-clockwise; one whose area isn't a
    /// number counts as clockwise.
    fn new(coords: &'a [Coord], outer: bool) -> Option<Self> {
        let (first, last) = (finite(coords).next()?, finite(coords).next_back()?);
        let close = first != last;
        let mut area = 0.0;
        let mut from = first;
        for to in finite(coords).skip(1).chain(close.then_some(first)) {
            area += (to.x - from.x) * (to.y + from.y);
            from = to;
        }
        let counter_clockwise = area / 2.0 < 0.0;
        Some(Self { coords, close, reverse: outer == counter_clockwise })
    }

    fn each(&self, mut f: impl FnMut(Coord)) {
        let closing = finite(self.coords).next().filter(|_| self.close);
        if self.reverse {
            closing.into_iter().chain(finite(self.coords).rev()).for_each(&mut f);
        } else {
            finite(self.coords).chain(closing).for_each(&mut f);
        }
    }
}

fn put(out: &mut Vec<u8>, c: Coord) {
    out.extend_from_slice(&c.x.to_le_bytes());
    out.extend_from_slice(&c.y.to_le_bytes());
}

/// Starts a record: its number (0, filled in by [`number_record`]), its length and its shape type.
fn begin(out: &mut Vec<u8>, shape_type: i32, content: usize) -> Result<i32> {
    let words = words(content as u64)?;
    out.reserve(content.saturating_add(8));
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&words.to_be_bytes());
    out.extend_from_slice(&shape_type.to_le_bytes());
    Ok(words)
}

/// Writes `number` in the record starting at `at` of `shp`.
pub(super) fn number_record(shp: &mut [u8], at: usize, number: usize) -> Result<()> {
    let number = i32::try_from(number).map_err(|_| size_limit())?;
    if let Some(slot) = shp.get_mut(at..at.saturating_add(4)) {
        slot.copy_from_slice(&number.to_be_bytes());
    }
    Ok(())
}

/// Appends a line's or polygon's record: `lengths` of its parts, then what `each` gives in order.
fn put_parts(out: &mut Vec<u8>, gt: GeometryType, lengths: &[usize], each: impl FnOnce(&mut dyn FnMut(Coord))) -> Result<(i32, ShpBox)> {
    let points = lengths.iter().fold(0usize, |n, l| n.saturating_add(*l));
    let content = 44usize.saturating_add(lengths.len().saturating_mul(4)).saturating_add(points.saturating_mul(16));
    let words = begin(out, shape_type_code(gt, false), content)?;
    let box_at = out.len();
    out.extend_from_slice(&[0; 32]);
    // The whole content fits a signed count of words, so its parts and points do too.
    let count = |n: usize| i32::try_from(n).map(i32::to_le_bytes).map_err(|_| size_limit());
    out.extend_from_slice(&count(lengths.len())?);
    out.extend_from_slice(&count(points)?);
    let mut start = 0usize;
    for length in lengths {
        out.extend_from_slice(&count(start)?);
        start += length;
    }
    let mut bounds = ShpBox::EMPTY;
    each(&mut |c| {
        bounds.add_vertex(c);
        put(out, c);
    });
    if let Some(slot) = out.get_mut(box_at..box_at + 32) {
        slot.copy_from_slice(&bounds.bytes());
    }
    Ok((words, bounds))
}

/// Appends the `.shp` record of `geometry` in a layer of type `gt` to `out`; `None`, with nothing
/// appended, for one left out (the ones [`super::shapefile_keeps`] doesn't keep).
pub(super) fn encode_shape(
    out: &mut Vec<u8>,
    geometry: Option<&Geometry>,
    gt: GeometryType,
    multi_points: bool,
) -> Result<Option<ShapeRecord>> {
    let record = match (geometry, gt) {
        (Some(Geometry::Point(c)), GeometryType::Point) if !multi_points && c.is_finite() => {
            let words = begin(out, shape_type_code(gt, false), 20)?;
            put(out, *c);
            let mut bounds = ShpBox::EMPTY;
            bounds.add_vertex(*c);
            ShapeRecord { words, bounds, vertices: 0, parts: 0 }
        }
        (Some(g @ (Geometry::Point(_) | Geometry::MultiPoint(_))), GeometryType::Point) => {
            let (mut all, mut kept, mut bounds) = (0usize, 0usize, ShpBox::EMPTY);
            g.for_each_coord(|c| {
                all += 1;
                if c.is_finite() {
                    kept += 1;
                    bounds.add_vertex(c);
                }
            });
            if kept == 0 {
                return Ok(None);
            }
            let words = begin(out, shape_type_code(gt, true), 40usize.saturating_add(kept.saturating_mul(16)))?;
            out.extend_from_slice(&bounds.bytes());
            out.extend_from_slice(&i32::try_from(kept).map_err(|_| size_limit())?.to_le_bytes());
            g.for_each_coord(|c| {
                if c.is_finite() {
                    put(out, c);
                }
            });
            ShapeRecord { words, bounds, vertices: all - kept, parts: 0 }
        }
        (Some(Geometry::Line(parts)), GeometryType::Polyline) => {
            let (mut vertices, mut short) = (0, 0);
            let mut kept: Vec<&[Coord]> = Vec::with_capacity(parts.len());
            let mut lengths = Vec::with_capacity(parts.len());
            for part in parts {
                let n = finite(part).count();
                vertices += part.len() - n;
                if n >= 2 {
                    kept.push(part);
                    lengths.push(n);
                } else {
                    short += 1;
                }
            }
            if kept.is_empty() {
                return Ok(None);
            }
            let (words, bounds) = put_parts(out, gt, &lengths, |f| kept.iter().flat_map(|part| finite(part)).for_each(f))?;
            ShapeRecord { words, bounds, vertices, parts: short }
        }
        (Some(Geometry::Polygon(polygons)), GeometryType::Polygon) => {
            let (mut vertices, mut short) = (0, 0);
            let most = polygons.iter().map(Vec::len).sum();
            let mut kept: Vec<Ring<'_>> = Vec::with_capacity(most);
            let mut lengths = Vec::with_capacity(most);
            for polygon in polygons {
                // A polygon whose outer ring is gone loses its holes too.
                let mut drawn = true;
                for (k, coords) in polygon.iter().enumerate() {
                    let n = finite(coords).count();
                    vertices += coords.len() - n;
                    drawn &= k > 0 || n >= 3;
                    match Ring::new(coords, k == 0).filter(|_| drawn && n >= 3) {
                        Some(ring) => {
                            lengths.push(n + usize::from(ring.close));
                            kept.push(ring);
                        }
                        None => short += 1,
                    }
                }
            }
            if kept.is_empty() {
                return Ok(None);
            }
            let (words, bounds) = put_parts(out, gt, &lengths, |f| kept.iter().for_each(|ring| ring.each(&mut *f)))?;
            ShapeRecord { words, bounds, vertices, parts: short }
        }
        _ => return Ok(None),
    };
    Ok(Some(record))
}

/// Where a field's cell is in a `.dbf` record, and how its numbers are written.
struct DbfCell {
    ty: FieldType,
    /// A float (`F`) column kept from an older file, which may hold a number in exponent notation.
    float: bool,
    decimals: usize,
    at: std::ops::Range<usize>,
}

/// The cells of a table's records, after the deletion flag, in the fields' order.
pub(super) struct DbfLayout {
    cells: Vec<DbfCell>,
    pub(super) record: usize,
}

impl DbfLayout {
    pub(super) fn new(fields: &[Field], specs: &[Spec]) -> Self {
        let mut end = 1;
        let cells = fields
            .iter()
            .zip(specs)
            .map(|(f, spec)| {
                let start = end;
                end += usize::from(spec.len);
                DbfCell { ty: f.ty, float: spec.ty == b'F', decimals: usize::from(spec.decimals), at: start..end }
            })
            .collect();
        Self { cells, record: end }
    }
}

/// Where a `.dbf` holds its [`dbf_count`].
pub(super) const DBF_COUNT_AT: usize = 4;

/// A table's count of records, as its header has it.
pub(super) fn dbf_count(records: usize) -> Result<[u8; 4]> {
    u32::try_from(records).map(u32::to_le_bytes).map_err(|_| size_limit())
}

/// The `.dbf` header `dbase` writes, with the language driver and the float columns of an older
/// file's `style`. Its count of records is 0, until [`dbf_count`] replaces it.
pub(super) fn dbf_header(names: &[String], specs: &[Spec], style: Option<&DbfStyle>) -> Result<Vec<u8>> {
    let mut header = Cursor::new(Vec::new());
    shapefile_table(names, specs, style)?.build_with_dest(&mut header).finalize().map_err(shapefile_error)?;
    let mut header = header.into_inner();
    // An empty table: the header, then the byte that ends the file.
    header.pop();
    if let Some(style) = style {
        // The file's language driver, whatever `dbase` takes the encoding for.
        if let Some(b) = header.get_mut(29) {
            *b = style.ldid;
        }
        for (k, _) in specs.iter().enumerate().filter(|(_, spec)| spec.ty == b'F') {
            if let Some(b) = header.get_mut(32 + k * 32 + 11) {
                *b = b'F';
            }
        }
    }
    Ok(header)
}

/// What the rows written lose in each field.
pub(super) struct RowLosses {
    pub(super) dbf: Vec<DbfLosses>,
    pub(super) text: Vec<FieldText>,
}

impl RowLosses {
    pub(super) fn new(fields: &[Field]) -> Self {
        Self { dbf: vec![DbfLosses::default(); fields.len()], text: vec![FieldText::default(); fields.len()] }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn add(&mut self, other: &Self) {
        for (to, from) in self.dbf.iter_mut().zip(&other.dbf) {
            to.text += from.text;
            to.empty += from.empty;
            to.rounded += from.rounded;
        }
        for (to, from) in self.text.iter_mut().zip(&other.text) {
            to.padded += from.padded;
            to.nul += from.nul;
            to.blank += from.blank;
            to.markers += from.markers;
        }
    }
}

/// Appends a row's `.dbf` record to `out`, counting in `losses` what it loses. A null, and a
/// value its column can't hold, is left blank, or `?` in a yes/no column. `encoding` is the code page kept from an older file;
/// `None` writes UTF-8.
pub(super) fn encode_dbf_record(
    out: &mut Vec<u8>,
    row: RowRef<'_>,
    layout: &DbfLayout,
    encoding: Option<&DynEncoding>,
    mut losses: Option<&mut RowLosses>,
) -> Result<()> {
    let start = out.len();
    out.resize(start + layout.record, b' ');
    let Some(record) = out.get_mut(start..) else { return Ok(()) };
    for (k, (cell, value)) in layout.cells.iter().zip(row.values()).enumerate() {
        let Some(to) = record.get_mut(cell.at.clone()) else { continue };
        if cell.ty == FieldType::Boolean {
            // dBase's mark for neither yes nor no: GDAL reads a blank as no.
            put_left(to, b"?");
        }
        if value.is_null() {
            continue;
        }
        let written = match cell.ty {
            FieldType::Text | FieldType::DateTime => {
                let text = value.shown_text();
                if let Some(losses) = losses.as_deref_mut() {
                    if let Some(loss) = losses.dbf.get_mut(k) {
                        loss.text += usize::from(text.len() > 254);
                    }
                    if let (Some(loss), crate::ValueRef::Text(s)) = (losses.text.get_mut(k), value) {
                        count_dbf_text_loss(s, loss);
                    }
                }
                match encoding {
                    None => put_left(to, cut(&text, 254).as_bytes()),
                    Some(e) => put_left(to, &e.encode(cut_encoded(&text, 254, e)).map_err(shapefile_error)?),
                }
                continue;
            }
            FieldType::Boolean => match dbf_boolean(value) {
                Some(b) => {
                    let text = if b { "t" } else { "f" };
                    match encoding {
                        None => put_left(to, text.as_bytes()),
                        Some(e) => put_left(to, &e.encode(text).map_err(shapefile_error)?),
                    }
                    Held::Exact
                }
                None => Held::Empty,
            },
            FieldType::Date => match dbf_date(value) {
                Some(date) => {
                    put_date(to, date);
                    Held::Exact
                }
                None if value.asks_null() => Held::Exact,
                None => Held::Empty,
            },
            FieldType::Integer | FieldType::Double => put_number(to, value, cell, encoding)?,
        };
        if let Some(loss) = losses.as_deref_mut().and_then(|l| l.dbf.get_mut(k)) {
            written.count(loss);
        }
    }
    Ok(())
}

fn put_left(cell: &mut [u8], text: &[u8]) {
    cell.iter_mut().zip(text).for_each(|(to, from)| *to = *from);
}

/// As [`put_left`], the text at the cell's end.
fn put_right(cell: &mut [u8], text: &[u8]) {
    let before = cell.len().saturating_sub(text.len());
    put_left(cell.get_mut(before..).unwrap_or_default(), text);
}

/// `YYYYMMDD`; a year a `.dbf` has no digits for is left blank.
fn put_date(cell: &mut [u8], date: crate::date::Date) {
    let (year, month, day) = date.ymd();
    let Some(cell) = cell.get_mut(..8).filter(|_| (0..=9999).contains(&year)) else { return };
    let mut digits = year * 10_000 + month * 100 + day;
    for to in cell.iter_mut().rev() {
        *to = b'0' + (digits % 10) as u8;
        digits /= 10;
    }
}

/// How a value's cell holds it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Held {
    Exact,
    Rounded,
    Empty,
}

impl Held {
    fn count(self, loss: &mut DbfLosses) {
        match self {
            Held::Exact => {}
            Held::Rounded => loss.rounded += 1,
            Held::Empty => loss.empty += 1,
        }
    }
}

/// Writes a whole number's digits and `decimals` zeros at the cell's end, as `{x:.decimals$}` has
/// them; `false`, with nothing written, where they don't fit.
fn put_whole(cell: &mut [u8], x: f64, decimals: usize) -> bool {
    let mut digits = [0u8; 20];
    let mut left = x.abs() as u64;
    let mut n = 0;
    for to in digits.iter_mut().rev() {
        *to = b'0' + (left % 10) as u8;
        left /= 10;
        n += 1;
        if left == 0 {
            break;
        }
    }
    let digits = digits.get(20 - n..).unwrap_or_default();
    let zeros = if decimals > 0 { 1 + decimals } else { 0 };
    let sign = usize::from(x.is_sign_negative());
    let Some(before) = cell.len().checked_sub(sign + n + zeros) else { return false };
    let mut text = cell.iter_mut().skip(before);
    let sign = x.is_sign_negative().then_some(b'-');
    let point = (decimals > 0).then_some(b'.');
    for from in sign.into_iter().chain(digits.iter().copied()).chain(point).chain(std::iter::repeat_n(b'0', decimals)) {
        if let Some(to) = text.next() {
            *to = from;
        }
    }
    true
}

/// Writes a number into its cell: the values [`super::dbf_number`] gives, as `dbase` writes them,
/// or, in a float column, in exponent notation where only that holds it.
fn put_number(to: &mut [u8], value: crate::ValueRef<'_>, cell: &DbfCell, encoding: Option<&DynEncoding>) -> Result<Held> {
    let d = cell.decimals;
    // A whole number past 2^53 would be held only rounded.
    let exact = !matches!(value, crate::ValueRef::Int(i) if i.unsigned_abs() > MAX_EXACT_INT);
    let Some(x) = value.as_f64().filter(|_| exact) else { return Ok(Held::Empty) };
    if encoding.is_none() && !cell.float && x.fract() == 0.0 && x.abs() <= MAX_EXACT_INT as f64 {
        return Ok(if put_whole(to, x, d) { Held::Exact } else { Held::Empty });
    }
    if cell.float
        && let Some(text) = dbf_float_exponent(value, cell.ty, d, to.len())
    {
        put_right(to, text.as_bytes());
        return Ok(Held::Exact);
    }
    // One too small for the field's decimals would read 0.
    if cell.ty == FieldType::Double && x != 0.0 && x.abs() < 0.5 * 10f64.powi(-(d as i32)) {
        return Ok(Held::Empty);
    }
    // A cell is at most 255 bytes: what doesn't fit here fits none.
    let mut buffer = [0u8; 256];
    let Some(mut text) = fixed(&mut buffer, x, d).filter(|text| text.len() <= to.len()) else { return Ok(Held::Empty) };
    let mut rounded = [0u8; 256];
    if cell.ty == FieldType::Integer {
        text = fixed(&mut rounded, x.round(), d).unwrap_or(text);
    }
    match encoding {
        // Rounding up can add a digit: the cell keeps the first ones, as `dbase` does.
        None => put_right(to, text.as_bytes()),
        Some(e) => put_right(to, &e.encode(text).map_err(shapefile_error)?),
    }
    Ok(if text.parse() == Ok(x) { Held::Exact } else { Held::Rounded })
}

/// `x` with `decimals` decimals, ties rounded to even; `None` where `buffer` can't hold it.
fn fixed(buffer: &mut [u8; 256], x: f64, decimals: usize) -> Option<&str> {
    let mut to = Cursor::new(buffer.as_mut_slice());
    write!(to, "{x:.decimals$}").ok()?;
    let len = usize::try_from(to.position()).ok()?;
    std::str::from_utf8(buffer.get(..len)?).ok()
}

/// Counts what a new numeric column `width` wide with `decimals` decimals loses of `value`.
pub(super) fn count_dbf_number_loss(value: crate::ValueRef<'_>, ty: FieldType, decimals: usize, width: usize, loss: &mut DbfLosses) {
    let mut to = [0u8; 255];
    let cell = DbfCell { ty, float: false, decimals, at: 0..width };
    // Without a code page there is nothing to encode, so nothing fails.
    if let Some(to) = to.get_mut(..width)
        && let Ok(written) = put_number(to, value, &cell, None)
    {
        written.count(loss);
    }
}

/// Counts what reading changes of text written to a Character column, in [`super::TextLosses`].
pub(super) fn count_dbf_text_loss(s: &str, loss: &mut FieldText) {
    // dBase keeps only the text before a NUL in the 254 bytes a Character column keeps: counted
    // apart, and what's kept then loses its trailing spaces as other text does; a blank one, read
    // as null, the NUL's notice says (#2415).
    let mut s = s;
    if let Some(at) = s.bytes().take(254).position(|b| b == 0) {
        loss.nul += 1;
        s = s.get(..at).unwrap_or_default();
        if s.trim_end_matches(' ').is_empty() {
            return;
        }
    }
    let may_be_marker = s.bytes().next().is_some_and(|b| b == b'<' || b <= b' ' || !b.is_ascii());
    if may_be_marker && Value::is_null_marker(s) {
        loss.markers += 1;
    } else if s.len() <= 254 && s.trim_end_matches(' ').is_empty() {
        // Text cut to 254 bytes is said as cut.
        loss.blank += 1;
    } else if s.len() <= 254 && s.ends_with(' ') {
        loss.padded += 1;
    }
}
