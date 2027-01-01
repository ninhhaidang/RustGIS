//! Shapefile records shared by whole reads and the indexed source. The caller
//! locates each shape and its matching attribute row, even for deleted records.
use crate::{DataError, Field, FieldType, Geometry, Result, Shape, Value};
use rustgis_geom::Coord;
use std::io::Read;

pub(crate) fn bad(msg: impl std::fmt::Display) -> DataError {
    DataError::Format(format!("Shapefile: {msg}"))
}

/// A `.dbf` column.
struct Column {
    name: [u8; 11],
    ty: u8,
    /// Byte offset in the row (after the deletion flag) and width.
    offset: usize,
    len: usize,
    decimals: u8,
    out: FieldType,
}

impl Column {
    fn bytes<'a>(&self, row: &'a [u8]) -> &'a [u8] {
        row.get(1 + self.offset..1 + self.offset + self.len).unwrap_or_default()
    }
}

/// A `.dbf` table's layout: rows of fixed width after the header.
pub(crate) struct Table {
    pub(crate) header_len: u64,
    pub(crate) row_len: usize,
    declared_len: usize,
    pub(crate) rows: u64,
    columns: Vec<Column>,
    pub(crate) ldid: u8,
}

pub(crate) fn le_i32(b: &[u8], at: usize) -> Option<i32> {
    Some(i32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

pub(crate) fn le_f64(b: &[u8], at: usize) -> Option<f64> {
    Some(f64::from_le_bytes(b.get(at..at + 8)?.try_into().ok()?))
}

/// Indexed reads also cap the number of parts and points per shape.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) const MAX_PARTS: usize = 1 << 24;

/// A record's shape: `Ok(None)` for a null shape, `Err` for one that doesn't parse or isn't
/// supported (a multipatch). Its heights and measures are [`with_values`]'s.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn parse_shape(c: &[u8]) -> std::result::Result<Option<Geometry>, ()> {
    parse_shape_checked(c, MAX_PARTS, None).map_err(|_| ())?
}

/// Where a record holds the heights and measures of its shape's `n` vertices, in their order.
struct ValuesAt {
    n: usize,
    z: Option<usize>,
    m: Option<usize>,
}

/// A record contains at least four bytes per part or point. Leave room
/// for both coordinate lists, Z, M and their headers on 32-bit targets.
fn count_at(c: &[u8], at: usize) -> Option<usize> {
    let n = usize::try_from(le_i32(c, at)?).ok()?;
    (n <= c.len() / 4 && n <= usize::MAX / 64).then_some(n)
}

/// Where the record holds its vertices' heights and measures:
/// `None` for a type of x and y alone, `Err` for a record too short for the heights its type says
/// it has. Measures are optional, except a point's of a type without heights.
fn values_at(c: &[u8]) -> std::result::Result<Option<ValuesAt>, ()> {
    let count = |at| count_at(c, at).ok_or(());
    let room = |at: usize| (at + 8 <= c.len()).then_some(at);
    let kind = le_i32(c, 0);
    let tall = matches!(kind, Some(11 | 13 | 15 | 18));
    // The end of the x and y, the vertices they are of, and how many of those come before the first part.
    let (at, points, before) = match kind {
        Some(11) => return Ok(Some(ValuesAt { n: 1, z: Some(room(20).ok_or(())?), m: room(28) })),
        Some(21) => return Ok(Some(ValuesAt { n: 1, z: None, m: Some(room(20).ok_or(())?) })),
        Some(18 | 28) => {
            let points = count(36)?;
            (40 + points * 16, points, 0)
        }
        Some(13 | 15 | 23 | 25) => {
            let (parts, points) = (count(36)?, count(40)?);
            let before = if parts == 0 { points } else { count(44)? };
            (44 + parts * 4 + points * 16, points, before)
        }
        _ => return Ok(None),
    };
    // Each list comes after its range.
    let list = |at: usize| (at + 16 + points * 8 <= c.len()).then_some(at + 16 + before * 8);
    let n = points.checked_sub(before).ok_or(())?;
    if !tall {
        return Ok(Some(ValuesAt { n, z: None, m: list(at) }));
    }
    Ok(Some(ValuesAt { n, z: Some(list(at).ok_or(())?), m: list(at + 16 + points * 8) }))
}

/// Validates record `c`'s Z/M length (`Err(())` if truncated) and reports whether any height or
/// measure in it is infinite, without allocating.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn record_infinite_zm(c: &[u8]) -> std::result::Result<bool, ()> {
    let Some(ValuesAt { n, z, m }) = values_at(c)? else { return Ok(false) };
    let value = |list: Option<usize>, i: usize| list.and_then(|at| le_f64(c, at + i * 8)).unwrap_or(f64::NAN);
    Ok((0..n).any(|i| crate::io::infinite_zm(value(z, i), value(m, i))))
}

/// `geometry`, which [`parse_shape_checked`] read from record `c`, with the heights and measures `c` gives
/// its vertices ([`crate::io::shapefile_zm`]), and whether any was infinite. The outer error stops
/// the read when memory runs short; the inner `Err(())` skips a record too short for its values.
pub(crate) fn with_values(geometry: Geometry, c: &[u8]) -> Result<std::result::Result<(Shape, bool), ()>> {
    let ValuesAt { n, z, m } = match values_at(c) {
        Ok(Some(v)) => v,
        Ok(None) => return Ok(Ok((Shape::flat(geometry), false))),
        Err(()) => return Ok(Err(())),
    };
    let value = |list: Option<usize>, i: usize| list.and_then(|at| le_f64(c, at + i * 8)).unwrap_or(f64::NAN);
    with_values_from(geometry, n, || (0..n).map(|i| (value(z, i), value(m, i))))
}

pub(crate) fn with_values_from<I: Iterator<Item = (f64, f64)>>(
    geometry: Geometry,
    n: usize,
    values: impl Fn() -> I,
) -> Result<std::result::Result<(Shape, bool), ()>> {
    let no_memory = |_| bad("not enough memory for a shape's Z/M values");
    let (zm, any_infinite) = crate::io::shapefile_zm(n, values).map_err(no_memory)?;
    let shape = match zm {
        Some(zm) => Shape::try_with_zm(geometry, zm).map_err(no_memory)?,
        None => Some(Shape::flat(geometry)),
    };
    Ok(shape.map(|s| (s, any_infinite)).ok_or(()))
}

/// The most [`with_values`] allocates for record `c`: one list of its heights and measures.
pub(crate) fn values_workspace(c: &[u8]) -> usize {
    use crate::memory::allocation_block as block;
    let Ok(Some(ValuesAt { n, z, m })) = values_at(c) else { return 0 };
    let list = block(n.saturating_mul(8 * (usize::from(z.is_some()) + usize::from(m.is_some()))));
    // The entry a shape with them is kept in.
    list.saturating_add(block(128))
}

/// The outer error stops a budgeted read. A malformed shape still follows the
/// same skipped-record path as an ordinary read.
pub(crate) fn parse_shape_checked(
    c: &[u8],
    limit: usize,
    workspace: Option<&dyn Fn(usize) -> Result<()>>,
) -> Result<std::result::Result<Option<Geometry>, ()>> {
    use crate::memory::allocation_block as block;

    let kind = le_i32(c, 0);
    let coord = |at: usize| le_f64(c, at).zip(le_f64(c, at + 8)).map(|(x, y)| Coord::new(x, y));
    let coords = |at: usize, indices: std::ops::Range<usize>| {
        let mut out = Vec::with_capacity(indices.len());
        for i in indices {
            out.push(coord(at + i * 16).ok_or(())?);
        }
        Ok(out)
    };
    let coord_bytes = |n: usize| block(n.saturating_mul(size_of::<Coord>()));
    let count = |at| count_at(c, at).filter(|&n| n <= limit);
    match kind {
        Some(0) => Ok(Ok(None)),
        Some(1 | 11 | 21) => Ok(coord(4).map(|p| Some(Geometry::Point(p))).ok_or(())),
        Some(8 | 18 | 28) => {
            let Some(n) = count(36).filter(|&n| 40 + n * 16 <= c.len()) else { return Ok(Err(())) };
            if let Some(check) = workspace {
                check(coord_bytes(n))?;
            }
            Ok(coords(40, 0..n).map(|points| Some(Geometry::MultiPoint(points))))
        }
        Some(t @ (3 | 5 | 13 | 15 | 23 | 25)) => {
            let Some((parts, points)) = count(36).zip(count(40)).filter(|&(parts, points)| 44 + parts * 4 + points * 16 <= c.len()) else {
                return Ok(Err(()));
            };
            let at = 44 + parts * 4;
            let part_start = |p: usize| if p == parts { Some(points) } else { count(44 + p * 4) };
            let range = |p| {
                let start = part_start(p)?;
                let end = part_start(p + 1)?;
                (start <= end && end <= points).then_some(start..end)
            };
            let mut decoded = block(parts.saturating_mul(size_of::<Vec<Coord>>()));
            if let Some(check) = workspace {
                for p in 0..parts {
                    let Some(ring) = range(p) else { return Ok(Err(())) };
                    decoded = decoded.saturating_add(coord_bytes(ring.len()));
                }
                check(decoded)?;
            }
            let mut lines = Vec::with_capacity(parts);
            for p in 0..parts {
                let Some(ring) = range(p) else { return Ok(Err(())) };
                let Ok(coords) = coords(at, ring) else { return Ok(Err(())) };
                lines.push(coords);
            }
            if matches!(t, 3 | 13 | 23) {
                return Ok(Ok(Some(Geometry::Line(lines))));
            }
            // Clockwise rings begin polygons, as when a Shapefile is read whole.
            let outer = |r: &[Coord]| r.windows(2).map(|w| (w[1].x - w[0].x) * (w[1].y + w[0].y)).sum::<f64>() >= 0.0;
            if let Some(check) = workspace {
                let tagged = block(parts.saturating_mul(size_of::<(Vec<Coord>, bool)>()));
                check(decoded.saturating_add(tagged))?;
            }
            let rings: Vec<_> = lines
                .into_iter()
                .map(|r| {
                    let o = outer(&r);
                    (r, o)
                })
                .collect();
            // A first hole starts a polygon too, as does every subsequent outer ring.
            let sizes = || {
                let starts = std::iter::once(0).chain(rings.iter().enumerate().skip(1).filter_map(|(i, (_, outer))| outer.then_some(i)));
                starts
                    .clone()
                    .zip(starts.skip(1).chain(std::iter::once(rings.len())))
                    .map(|(start, end)| end - start)
                    .filter(|&size| size > 0)
            };
            let polygons = sizes().count();
            if let Some(check) = workspace {
                let coords_held = decoded.saturating_sub(block(parts.saturating_mul(size_of::<Vec<Coord>>())));
                let tagged = block(rings.capacity().saturating_mul(size_of::<(Vec<Coord>, bool)>()));
                let polys = block(polygons.saturating_mul(size_of::<Vec<Vec<Coord>>>()));
                let held = sizes().fold(coords_held.saturating_add(tagged).saturating_add(polys), |n, size| {
                    n.saturating_add(block(size.saturating_mul(size_of::<Vec<Coord>>())))
                });
                check(held)?;
            }
            let mut grouped = Vec::with_capacity(polygons);
            let mut rings = rings.into_iter();
            while let Some((ring, _)) = rings.next() {
                let holes = rings.as_slice().iter().take_while(|(_, outer)| !outer).count();
                let mut polygon = Vec::with_capacity(holes + 1);
                polygon.push(ring);
                polygon.extend(rings.by_ref().take(holes).map(|(ring, _)| ring));
                grouped.push(polygon);
            }
            Ok(Ok(Some(Geometry::Polygon(grouped))))
        }
        _ => Ok(Err(())),
    }
}

/// Reads a `.dbf` header: its row layout and columns.
pub(crate) fn read_table(mut f: impl Read, file_len: u64) -> Result<Table> {
    let mut head = [0u8; 32];
    f.read_exact(&mut head).map_err(|_| bad("the .dbf header is cut short"))?;
    let rows = u64::from(u32::from_le_bytes(head.get(4..8).and_then(|b| b.try_into().ok()).unwrap_or([0; 4])));
    let header_len = u64::from(u16::from_le_bytes([head[8], head[9]]));
    let row_len = usize::from(u16::from_le_bytes([head[10], head[11]]));
    if header_len < 33 {
        return Err(bad("the .dbf header is damaged"));
    }
    let mut columns = Vec::new();
    let mut offset = 0usize;
    // Field descriptors, 32 bytes each, until the 0x0D terminator.
    for _ in 0..((header_len - 32) / 32).min(2048) {
        let mut d = [0u8; 32];
        f.read_exact(&mut d[..1]).map_err(|_| bad("the .dbf header is cut short"))?;
        if d[0] == 0x0D {
            break;
        }
        f.read_exact(&mut d[1..]).map_err(|_| bad("the .dbf header is cut short"))?;
        let (ty, len, decimals) = (d[11].to_ascii_uppercase(), usize::from(d[16]), d[17]);
        let out = match ty {
            b'N' if decimals == 0 && len <= 18 => FieldType::Integer,
            b'I' => FieldType::Integer,
            b'N' | b'F' | b'O' | b'Y' => FieldType::Double,
            b'B' if len == 8 => FieldType::Double,
            b'T' | b'@' if len == 8 => FieldType::DateTime,
            b'L' => FieldType::Boolean,
            b'D' => FieldType::Date,
            _ => FieldType::Text,
        };
        let mut name = [0; 11];
        name.copy_from_slice(&d[..11]);
        columns.push(Column { name, ty, offset, len, decimals, out });
        offset += len;
    }
    // A stale width can omit the deletion flag or part of a field, or be zero.
    // The descriptors give the minimum stride. Keep any extra padding.
    let declared_len = row_len;
    let row_len = declared_len.max(offset + 1);
    if row_len != declared_len && rows.saturating_mul(row_len as u64) > file_len.saturating_sub(header_len) {
        return Err(bad("the .dbf field widths require more bytes than the file holds"));
    }
    Ok(Table { header_len, row_len, declared_len, rows, columns, ldid: head.get(29).copied().unwrap_or(0) })
}

impl Table {
    pub(crate) fn fields(&self, encoding: &crate::dbf::DbfEncoding, notes: &mut crate::loss::Notes) -> Vec<Field> {
        if self.row_len != self.declared_len {
            let text = format!(
                "the .dbf declares {} bytes per row. Using {} bytes for each of {} rows to fit the fields and deletion flag. Check the values",
                self.declared_len, self.row_len, self.rows
            );
            notes.push(crate::loss::Note::loss(crate::loss::LossCode::ChangedRepaired, text));
        }
        let decoder = encoding.decoder();
        let mut not_utf8 = Vec::new();
        let mut names = Vec::with_capacity(self.columns.len());
        for col in &self.columns {
            let name = col.name.split(|b| *b == 0).next().unwrap_or_default();
            if encoding.malformed(name) {
                not_utf8.push(names.len() + 1);
            }
            names.push(
                shapefile::dbase::Encoding::decode(&decoder, name).unwrap_or_else(|_| String::from_utf8_lossy(name)).trim().to_string(),
            );
        }
        notes.extend(crate::dbf::not_utf8_names_note(&not_utf8, encoding.name()));
        let unread = self.columns.iter().zip(&names);
        let unread = unread.filter_map(|(c, name)| Some((name.clone(), crate::dbf::unread_kind(c.ty, c.len)?.to_string())));
        notes.extend(crate::dbf::unread_columns_note(&unread.collect::<Vec<_>>()));
        self.columns.iter().zip(names).map(|(c, n)| Field::new(n, c.out)).collect()
    }

    /// A whole read reports invalid text even in an unpaired row. Avoid
    /// decoding all its other fields just for this count.
    pub(crate) fn count_invalid_text(&self, row: &[u8], encoding: &crate::dbf::DbfEncoding, counts: &mut Vec<usize>) {
        if row.first() == Some(&b'*') {
            return;
        }
        for (k, c) in self.columns.iter().enumerate() {
            if c.out == FieldType::Text && crate::dbf::unread_kind(c.ty, c.len).is_none() && encoding.malformed(padded(c.bytes(row))) {
                super::not_utf8_at(counts, k);
            }
        }
    }

    pub(crate) fn values_width(&self, fields: Option<&[usize]>) -> usize {
        fields.map_or(self.columns.len(), |fields| fields.last().map_or(0, |last| last.saturating_add(1)).min(self.columns.len()))
    }

    /// A row's values (the supplied bytes include its deletion flag), counting in `unread_dates` the dates and
    /// numbers that could not be parsed ([`super::Batch::unread_dates`]), in `null_text` the text `<Null>` read as
    /// null ([`super::Batch::null_text`]) and in `not_utf8` the text that isn't valid in `declared`, the
    /// encoding `decoder` reads ([`super::Batch::not_utf8`]).
    pub(crate) fn values(
        &self,
        row: &[u8],
        fields: Option<&[usize]>,
        decoder: &dyn shapefile::dbase::Encoding,
        declared: &crate::dbf::DbfEncoding,
        unread_dates: &mut Vec<usize>,
        null_text: &mut Vec<usize>,
        not_utf8: &mut Vec<usize>,
        nonfinite: &mut Vec<usize>,
        rounded: &mut Vec<usize>,
    ) -> Vec<Value> {
        let width = self.values_width(fields);
        let mut out = Vec::with_capacity(width);
        let mut selected = fields.into_iter().flatten().copied().peekable();
        for (k, c) in self.columns.iter().take(width).enumerate() {
            if fields.is_some() && selected.next_if_eq(&k).is_none() {
                out.push(Value::Null);
                continue;
            }
            let b = c.bytes(row);
            out.push(match c.ty {
                b'C' => {
                    let bytes = padded(b);
                    if bytes.is_empty() {
                        Value::Null
                    } else {
                        let (text, malformed) = declared.decode_reported(bytes, decoder);
                        if Value::is_null_marker(&text) {
                            super::null_text_at(null_text, k);
                            Value::Null
                        } else {
                            if malformed {
                                super::not_utf8_at(not_utf8, k);
                            }
                            Value::Text(text.into_owned())
                        }
                    }
                }
                b'D' if std::str::from_utf8(padded(b)).is_ok_and(Value::is_null_marker) => {
                    // `<Null>` is a missing value's marker, counted as one, not as a date that isn't.
                    super::null_text_at(null_text, k);
                    Value::Null
                }
                b'D' => crate::dbf::date(b)
                    .unwrap_or_else(|()| {
                        super::unread_date(unread_dates, k);
                        None
                    })
                    .map_or(Value::Null, Value::Date),
                _ => {
                    let (mut was_nonfinite, mut unread) = (false, false);
                    let v = value(c, b, decoder, &mut was_nonfinite, &mut unread);
                    if matches!(c.ty, b'N' | b'F')
                        && let Value::Float(f) = v
                        && let Ok(text) = std::str::from_utf8(trimmed(b))
                        && digits_rounded(text, f)
                    {
                        super::rounded_at(rounded, k);
                    }
                    if matches!(v, Value::Text(_)) && declared.malformed(padded(b)) {
                        super::not_utf8_at(not_utf8, k);
                    }
                    if was_nonfinite {
                        super::unread_dates_by(nonfinite, k, 1);
                    }
                    if unread {
                        // `<Null>` is a missing value's marker, as in a date column.
                        if std::str::from_utf8(padded(b)).is_ok_and(Value::is_null_marker) {
                            super::null_text_at(null_text, k);
                        } else {
                            super::unread_date(unread_dates, k);
                        }
                    }
                    v
                }
            });
        }
        out
    }
}

/// A text field's bytes up to the first NUL, without the padding after them: spaces before the
/// text are the text's, as a Shapefile read whole keeps them.
fn padded(b: &[u8]) -> &[u8] {
    let b = if b.contains(&0) { b.split(|c| *c == 0).next().unwrap_or(&[]) } else { b };
    b.get(..b.iter().rposition(|c| *c != b' ').map_or(0, |e| e + 1)).unwrap_or(&[])
}

/// A field's bytes up to the first NUL, without the spaces around them.
fn trimmed(b: &[u8]) -> &[u8] {
    let b = padded(b);
    b.get(b.iter().position(|c| *c != b' ').unwrap_or(b.len())..).unwrap_or(&[])
}

/// The whole number a zero-decimal N or F column writes as `text`, when a Double can't be trusted
/// to hold its digits. Wide columns have a Double schema, but a long ID must keep them.
pub(crate) fn wide_whole(text: &str) -> Option<i64> {
    if text.len() < 16 {
        return None;
    }
    text.parse::<i64>().ok().filter(|i| i.unsigned_abs() > 1 << 53)
}

/// Whether reading `text` as `value` changed digits before the point. Checks the whole digits the
/// field actually gives: zeros supplied by an exponent are not part of the written ID.
pub(crate) fn digits_rounded(text: &str, value: f64) -> bool {
    // Whole numbers up to 2^53 are exact, so rounding changes whole digits only by giving a whole
    // number. Skip the slow check for the rest: most decimals are written with over 15 digits.
    value.fract() == 0.0 && crate::query::whole_digits_round(text.trim_start_matches(['-', '+']))
}

/// A number and whether it was present but nonfinite, using the same parse for both.
fn finite_value(value: Option<f64>, nonfinite: &mut bool, convert: impl FnOnce(f64) -> Value) -> Value {
    match value {
        Some(v) if v.is_finite() => convert(v),
        Some(_) => {
            *nonfinite = true;
            Value::Null
        }
        None => Value::Null,
    }
}

/// One non-character, non-date `.dbf` value. Blank and unreadable values are null; `unread` is set
/// for text in a number column that isn't a number.
fn value(c: &Column, b: &[u8], encoding: &dyn shapefile::dbase::Encoding, nonfinite: &mut bool, unread: &mut bool) -> Value {
    match c.ty {
        b'N' | b'F' => {
            let t = trimmed(b);
            // Blank, or filled with asterisks, as a number that doesn't fit its column is often
            // written: empty and unsaid, as a Shapefile read whole has them.
            if t.iter().all(|c| *c == b'*') {
                return Value::Null;
            }
            let Ok(t) = std::str::from_utf8(t) else {
                *unread = true;
                return Value::Null;
            };
            let integer = c.out == FieldType::Integer;
            // Parse whole integers exactly before accepting decimal or exponent notation.
            if c.decimals == 0
                && let Some(i) = if integer { t.parse().ok() } else { wide_whole(t) }
            {
                return Value::Int(i);
            }
            let number = t.parse::<f64>().ok();
            *unread = number.is_none();
            finite_value(number, nonfinite, |v| {
                if integer && v.fract() == 0.0 && v.abs() < 9.0e15 { Value::Int(v as i64) } else { Value::Float(v) }
            })
        }
        b'I' => b.get(..4).and_then(|v| v.try_into().ok()).map_or(Value::Null, |v| Value::Int(i64::from(i32::from_le_bytes(v)))),
        b'Y' => b.get(..8).and_then(|v| v.try_into().ok()).and_then(crate::dbf::currency).map_or(Value::Null, Value::Float),
        b'T' | b'@' if c.out == FieldType::DateTime => {
            let moment = b.try_into().map_err(|_| ()).and_then(crate::dbf::moment);
            *unread = moment.is_err();
            moment.ok().flatten().map_or(Value::Null, Value::DateTime)
        }
        b'O' => finite_value(b.get(..8).and_then(|v| v.try_into().ok()).map(f64::from_le_bytes), nonfinite, Value::Float),
        b'L' => match trimmed(b).first() {
            Some(b'1' | b'T' | b't' | b'Y' | b'y') => Value::Bool(true),
            Some(b'0' | b'F' | b'f' | b'N' | b'n') => Value::Bool(false),
            _ => Value::Null,
        },
        b'B' if c.out == FieldType::Double => finite_value(b.try_into().ok().map(f64::from_le_bytes), nonfinite, Value::Float),
        // Memos (in a `.dbt` beside the file) and binary fields aren't read ([`crate::dbf::unread_kind`]).
        b'M' | b'T' | b'@' | b'B' | b'G' | b'P' => Value::Null,
        _ => {
            let b = trimmed(b);
            let t = encoding.decode(b).unwrap_or_else(|_| String::from_utf8_lossy(b));
            if t.is_empty() { Value::Null } else { Value::Text(t.into_owned()) }
        }
    }
}
