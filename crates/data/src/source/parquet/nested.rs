//! A list, map or struct column of a GeoParquet read as one Text field holding the value's JSON
//! text (#3889), as a GeoJSON property that is an array or an object is read: `[{"value":"MG"}]`.
//! Each row's value is put back together from its leaf columns' definition and repetition levels,
//! read through the same checked pages and decoded-byte budget as the other fields.
//!
//! A list is a JSON array, a map an object (its keys as text), a struct an object of its fields.
//! Leaves of booleans, integers, floats, decimals and text are read; a non-finite float is written
//! as text (`"NaN"`, `"Infinity"`, `"-Infinity"`), which JSON has no number for, and a decimal
//! exactly, as its digits. A column holding binary values, decimals of more than 38 digits, dates
//! or times, or text in DELTA pages, isn't read.

use super::{
    Budget, ColumnValues, Levels, NESTED_LEVEL_BYTES, Pace, clock_kind, column_reader_within, decimal_i128, decimal_scale, is_text,
    read_binary, read_column_levels, text_len,
};
use crate::{DataError, Result, Value};
use parquet::basic::{ConvertedType, Encoding, LogicalType, Repetition, Type as Physical};
use parquet::column::reader::ColumnReader;
use parquet::data_type::ByteArray;
use parquet::file::metadata::ParquetMetaData;
use parquet::file::reader::RowGroupReader;
use parquet::schema::types::{ColumnDescPtr, SchemaDescriptor, Type};
use std::ops::Range;

/// The deepest nesting read: a file declaring more is refused rather than walked.
const MAX_DEPTH: usize = 32;

/// A column asked for by its path, read as JSON text.
pub(super) struct Nested {
    /// Its leaf columns, in the file's order.
    pub(super) leaves: Range<usize>,
    /// The path asked for, which a refusal names.
    name: String,
    root: Node,
}

/// A value in the column's tree. It is there (not null) when its first leaf's definition level
/// reaches `def`; its leaves are `first..first + count` of the column's.
struct Node {
    def: i16,
    first: usize,
    count: usize,
    shape: Shape,
}

enum Shape {
    Leaf,
    Struct(Vec<(String, Node)>),
    /// Elements are there when the levels reach `def`, and a repetition level of `rep` starts the
    /// next one. A map's element is its key and value, a struct of two.
    List {
        def: i16,
        rep: i16,
        element: Box<Node>,
        map: bool,
    },
}

/// What a leaf holds, as JSON writes it.
#[derive(Clone, Copy)]
enum Kind {
    Bool,
    Int,
    Unsigned,
    Float,
    Text,
    /// A decimal of this scale, held as integers or bytes.
    Decimal(u32),
}

fn repetition(t: &Type) -> Repetition {
    let info = t.get_basic_info();
    if info.has_repetition() { info.repetition() } else { Repetition::REQUIRED }
}

fn is_list(t: &Type) -> bool {
    let info = t.get_basic_info();
    t.is_group()
        && (matches!(info.logical_type_ref(), Some(LogicalType::List | LogicalType::Map))
            || matches!(info.converted_type(), ConvertedType::LIST | ConvertedType::MAP | ConvertedType::MAP_KEY_VALUE))
}

impl Nested {
    /// The column at `path` (its parts split by dots, or a top-level name holding dots), ready to
    /// be read; `None` when the file has no such column, and why when it can't be read.
    pub(super) fn plan(md: &ParquetMetaData, path: &str) -> Option<std::result::Result<Nested, String>> {
        let schema = md.file_metadata().schema_descr();
        let root = schema.root_schema();
        let parts: Vec<&str> = if root.get_fields().iter().any(|f| f.name() == path) { vec![path] } else { path.split('.').collect() };
        let mut t = root;
        let (mut def, mut rep) = (0i16, 0i16);
        let mut list_at = None;
        for (k, part) in parts.iter().enumerate() {
            if !t.is_group() {
                return None;
            }
            let child: &Type = t.get_fields().iter().find(|f| f.name() == *part)?;
            let last = k + 1 == parts.len();
            if !last && list_at.is_none() && (is_list(child) || repetition(child) == Repetition::REPEATED) {
                list_at = Some(k);
            }
            if !last {
                match repetition(child) {
                    Repetition::OPTIONAL => def += 1,
                    Repetition::REPEATED => (def, rep) = (def + 1, rep + 1),
                    Repetition::REQUIRED => {}
                }
            }
            t = child;
        }
        if let Some(k) = list_at
            && rep > 0
        {
            return Some(Err(format!("inside the list {}: ask for the list", parts.get(..=k).unwrap_or_default().join("."))));
        }
        let under = |i: usize| {
            let c = schema.column(i);
            let p = c.path().parts();
            p.len() >= parts.len() && p.iter().zip(&parts).all(|(a, b)| a == b)
        };
        let start = (0..schema.num_columns()).find(|&i| under(i))?;
        let end = (start..schema.num_columns()).find(|&i| !under(i)).unwrap_or(schema.num_columns());
        let mut leaf = 0;
        let built = Plan { schema, base: start }.build(t, def, rep, &mut leaf, 0);
        let root = match built {
            Ok(root) if leaf == end - start => root,
            Ok(_) => return Some(Err("its leaf columns don't match its schema".to_string())),
            Err(why) => return Some(Err(why)),
        };
        // The pace that keeps DELTA text within the budget counts values a row at a time, which a
        // list's text isn't.
        let delta = (start..end).find(|&i| {
            schema.column(i).physical_type() == Physical::BYTE_ARRAY
                && md.row_groups().iter().any(|g| {
                    g.columns()
                        .get(i)
                        .is_some_and(|c| c.encodings().any(|e| matches!(e, Encoding::DELTA_BYTE_ARRAY | Encoding::DELTA_LENGTH_BYTE_ARRAY)))
                })
        });
        if let Some(i) = delta {
            return Some(Err(format!(
                "{} holds text in DELTA pages, which a list or struct read as JSON doesn't take",
                schema.column(i).path().string()
            )));
        }
        Some(Ok(Nested { leaves: start..end, name: path.to_string(), root }))
    }

    /// The JSON text of the rows `take` marks (null where the value is), in order.
    pub(super) fn read(&self, rg: &dyn RowGroupReader, take: &[bool], budget: &Budget<'_>) -> Result<ColumnValues> {
        let mut leaves = Vec::with_capacity(self.leaves.len());
        for col in self.leaves.clone() {
            crate::progress::check()?;
            leaves.push(Leaf::read(rg, col, take, budget)?);
        }
        let wanted = take.iter().filter(|&&t| t).count();
        let mut rows = Rows { leaves, name: &self.name, budget };
        let mut values = Vec::with_capacity(wanted.min(1 << 24));
        for row in 0..wanted {
            if row % super::BATCH == 0 {
                crate::progress::check()?;
            }
            let value = if rows.def(self.root.first)? < self.root.def {
                rows.skip(&self.root, self.root.def)?;
                Value::Null
            } else {
                let mut text = String::new();
                rows.write(&self.root, &mut text)?;
                budget.charge(crate::memory::allocation_block(text.capacity()), &self.name)?;
                Value::Text(text)
            };
            values.push(value);
            rows.row_ended()?;
        }
        if rows.leaves.iter().any(|l| l.at != l.levels.defs.len()) {
            return Err(rows.broken());
        }
        Ok(ColumnValues { values, flags: Vec::new() })
    }
}

/// Builds a column's tree from its schema, checking each leaf's levels against the file's.
struct Plan<'a> {
    schema: &'a SchemaDescriptor,
    /// The column's first leaf, in the file's leaves.
    base: usize,
}

impl Plan<'_> {
    /// The node of `t` under a parent whose levels are `def` and `rep`.
    fn build(&self, t: &Type, def: i16, rep: i16, leaf: &mut usize, depth: usize) -> std::result::Result<Node, String> {
        match repetition(t) {
            Repetition::REPEATED => {
                let first = *leaf;
                let element = self.content(t, def + 1, rep + 1, leaf, depth + 1)?;
                let shape = Shape::List { def: def + 1, rep: rep + 1, element: Box::new(element), map: false };
                Ok(Node { def, first, count: *leaf - first, shape })
            }
            Repetition::OPTIONAL => self.content(t, def + 1, rep, leaf, depth),
            Repetition::REQUIRED => self.content(t, def, rep, leaf, depth),
        }
    }

    /// The node of `t` itself, ignoring its own repetition (already in `def` and `rep`).
    fn content(&self, t: &Type, def: i16, rep: i16, leaf: &mut usize, depth: usize) -> std::result::Result<Node, String> {
        if depth > MAX_DEPTH {
            return Err(format!("nested more than {MAX_DEPTH} deep"));
        }
        let first = *leaf;
        let shape = if t.is_primitive() {
            let c = self.schema.column(self.base + first);
            if c.max_def_level() != def || c.max_rep_level() != rep {
                return Err(format!("{} has levels its schema doesn't give", c.path().string()));
            }
            kind(&c)?;
            *leaf += 1;
            Shape::Leaf
        } else {
            match t.get_fields() {
                [inner] if is_list(t) && repetition(inner) == Repetition::REPEATED => {
                    let (d, r) = (def + 1, rep + 1);
                    let map = matches!(t.get_basic_info().logical_type_ref(), Some(LogicalType::Map))
                        || matches!(t.get_basic_info().converted_type(), ConvertedType::MAP | ConvertedType::MAP_KEY_VALUE);
                    let inner_fields = if inner.is_group() { inner.get_fields() } else { &[] };
                    // A map's entry is its key and, when it has one, its value.
                    let pair = matches!(inner_fields.len(), 1 | 2);
                    // A list's repeated group of one field holds the element, unless it is the
                    // element itself: the older `array` and `<list>_tuple` names, or a group whose
                    // one field repeats.
                    let tuple = format!("{}_tuple", t.name());
                    let element = match inner_fields {
                        [one] if !map && repetition(one) != Repetition::REPEATED && inner.name() != "array" && inner.name() != tuple => {
                            self.build(one, d, r, leaf, depth + 1)?
                        }
                        _ => self.content(inner, d, r, leaf, depth + 1)?,
                    };
                    let map = map && pair && matches!(element.shape, Shape::Struct(_));
                    Shape::List { def: d, rep: r, element: Box::new(element), map }
                }
                fields => {
                    let mut out = Vec::with_capacity(fields.len());
                    for f in fields {
                        out.push((f.name().to_string(), self.build(f, def, rep, leaf, depth + 1)?));
                    }
                    Shape::Struct(out)
                }
            }
        };
        if *leaf == first {
            return Err("it holds an empty group".to_string());
        }
        Ok(Node { def, first, count: *leaf - first, shape })
    }
}

/// What a leaf column holds, or why it isn't read.
fn kind(c: &ColumnDescPtr) -> std::result::Result<Kind, String> {
    let refused = |what: &str| Err(format!("{} holds {what}", c.path().string()));
    if clock_kind(c).is_some() {
        return refused("times of day");
    }
    if let Some(scale) = decimal_scale(c) {
        let precision = match c.logical_type_ref() {
            Some(LogicalType::Decimal(d)) => d.precision,
            _ => c.type_precision(),
        };
        if precision > 38 {
            return refused("decimals of more than 38 digits");
        }
        return match u32::try_from(scale) {
            Ok(s)
                if scale <= precision
                    && matches!(
                        c.physical_type(),
                        Physical::INT32 | Physical::INT64 | Physical::FIXED_LEN_BYTE_ARRAY | Physical::BYTE_ARRAY
                    ) =>
            {
                Ok(Kind::Decimal(s))
            }
            _ => refused("decimals"),
        };
    }
    match c.physical_type() {
        Physical::BOOLEAN => Ok(Kind::Bool),
        Physical::INT32 | Physical::INT64 => {
            use ConvertedType as C;
            let unsigned = matches!(c.logical_type_ref(), Some(LogicalType::Integer(t)) if !t.is_signed)
                || matches!(c.converted_type(), C::UINT_8 | C::UINT_16 | C::UINT_32 | C::UINT_64);
            let integer = matches!(c.logical_type_ref(), None | Some(LogicalType::Integer(_)))
                && matches!(
                    c.converted_type(),
                    C::NONE | C::INT_8 | C::INT_16 | C::INT_32 | C::INT_64 | C::UINT_8 | C::UINT_16 | C::UINT_32 | C::UINT_64
                );
            match (integer, unsigned) {
                (true, true) => Ok(Kind::Unsigned),
                (true, false) => Ok(Kind::Int),
                _ => refused("dates or times"),
            }
        }
        Physical::FLOAT | Physical::DOUBLE => Ok(Kind::Float),
        Physical::BYTE_ARRAY if is_text(c) => Ok(Kind::Text),
        Physical::BYTE_ARRAY => refused("binary values"),
        Physical::INT96 => refused("INT96 timestamps"),
        Physical::FIXED_LEN_BYTE_ARRAY => refused("fixed-length binary values"),
    }
}

/// A leaf column's values, one slot per level read.
enum Slots {
    Bool(Vec<Option<bool>>),
    I32(Vec<Option<i32>>),
    I64(Vec<Option<i64>>),
    F32(Vec<Option<f32>>),
    F64(Vec<Option<f64>>),
    Text(Vec<Option<ByteArray>>),
}

/// A leaf column of the rows a read takes, and how far the rows written have used it.
struct Leaf {
    levels: Levels,
    slots: Slots,
    kind: Kind,
    at: usize,
}

impl Leaf {
    fn read(rg: &dyn RowGroupReader, col: usize, take: &[bool], budget: &Budget<'_>) -> Result<Leaf> {
        let desc = rg.metadata().column(col).column_descr_ptr();
        let name = desc.path().string();
        let kind = kind(&desc).map_err(|why| DataError::Format(format!("GeoParquet: {why}")))?;
        let max_def = desc.max_def_level();
        let mut levels = Levels::default();
        let pace = Pace { watch: None };
        let place = format!("row group {}, column '{name}'", budget.group);
        macro_rules! read {
            ($r:ident, $slots:ident) => {
                Slots::$slots(read_column_levels(&mut $r, take, max_def, &pace, Some(&place), &mut |_| Ok(()), Some(&mut levels))?)
            };
        }
        let size: fn(&[u8]) -> usize = match kind {
            Kind::Decimal(_) => |b| crate::memory::allocation_block(b.len()),
            _ => |b| crate::memory::allocation_block(text_len(b)),
        };
        let slots = match read_binary(rg, col, take, budget, size, Some(&mut levels))? {
            // Each value is copied out of its page, so the pages aren't kept while the rows are
            // written: what stays is what `read_binary` charged.
            Some(text) => Slots::Text(text.into_iter().map(|v| v.map(|b| ByteArray::from(b.data().to_vec()))).collect()),
            None => {
                let (reader, note) = column_reader_within(rg, col, budget.limit)?;
                // The levels of its pages are held against what the budget has left.
                note.left.store(budget.left.get(), std::sync::atomic::Ordering::Relaxed);
                levels.note = Some(note.clone());
                match reader {
                    ColumnReader::BoolColumnReader(mut r) => read!(r, Bool),
                    ColumnReader::Int32ColumnReader(mut r) => read!(r, I32),
                    ColumnReader::Int64ColumnReader(mut r) => read!(r, I64),
                    ColumnReader::FloatColumnReader(mut r) => read!(r, F32),
                    ColumnReader::DoubleColumnReader(mut r) => read!(r, F64),
                    // A decimal's bytes, charged as they are read and copied out of their pages.
                    ColumnReader::FixedLenByteArrayColumnReader(mut r) => {
                        let mut charge = |b: &parquet::data_type::FixedLenByteArray| {
                            budget.charge(crate::memory::allocation_block(b.data().len()), &name)?;
                            note.left.store(budget.left.get(), std::sync::atomic::Ordering::Relaxed);
                            Ok(())
                        };
                        Slots::Text(
                            read_column_levels(&mut r, take, max_def, &pace, Some(&place), &mut charge, Some(&mut levels))?
                                .into_iter()
                                .map(|v| v.map(|b| ByteArray::from(b.data().to_vec())))
                                .collect(),
                        )
                    }
                    _ => return Err(DataError::Format(format!("GeoParquet: column '{name}' can't be read as JSON text"))),
                }
            }
        };
        // The levels and the value slots, held until the rows are written.
        budget.charge(levels.defs.len().saturating_mul(NESTED_LEVEL_BYTES), &name)?;
        Ok(Leaf { levels, slots, kind, at: 0 })
    }
}

/// The rows of a column being written, over its leaves.
struct Rows<'a> {
    leaves: Vec<Leaf>,
    name: &'a str,
    budget: &'a Budget<'a>,
}

impl Rows<'_> {
    fn broken(&self) -> DataError {
        broken(self.name)
    }

    /// The definition level of leaf `i` where the rows have reached.
    fn def(&self, i: usize) -> Result<i16> {
        self.leaves.get(i).and_then(|l| l.levels.defs.get(l.at)).copied().ok_or_else(|| self.broken())
    }

    /// Passes over a value that isn't there, or a list without elements: one level of each leaf.
    /// Every leaf's level must be below `below` too: a leaf whose value is there would be lost.
    fn skip(&mut self, node: &Node, below: i16) -> Result<()> {
        let name = self.name;
        for i in node.first..node.first + node.count {
            let leaf = self.leaves.get_mut(i).filter(|l| l.levels.defs.get(l.at).is_some_and(|&d| d < below));
            let Some(leaf) = leaf else { return Err(broken(name)) };
            leaf.at += 1;
        }
        Ok(())
    }

    /// Whether every leaf of `node` is at a level that repeats at `rep`.
    fn starts(&self, node: &Node, rep: i16) -> bool {
        self.leaves.get(node.first..node.first + node.count).is_some_and(|l| l.iter().all(|l| l.levels.reps.get(l.at) == Some(&rep)))
    }

    /// After a row, every leaf is at the start of the next one (or at its end).
    fn row_ended(&self) -> Result<()> {
        match self.leaves.iter().all(|l| l.levels.reps.get(l.at).is_none_or(|&r| r == 0)) {
            true => Ok(()),
            false => Err(self.broken()),
        }
    }

    fn write(&mut self, node: &Node, out: &mut String) -> Result<()> {
        if self.def(node.first)? < node.def {
            self.skip(node, node.def)?;
            out.push_str("null");
            return Ok(());
        }
        match &node.shape {
            Shape::Leaf => self.scalar(node.first, out),
            Shape::Struct(fields) => {
                out.push('{');
                for (k, (name, child)) in fields.iter().enumerate() {
                    if k > 0 {
                        out.push(',');
                    }
                    push_text(out, name);
                    out.push(':');
                    self.write(child, out)?;
                }
                out.push('}');
                Ok(())
            }
            Shape::List { def, rep, element, map } => {
                out.push(if *map { '{' } else { '[' });
                if self.def(node.first)? < *def {
                    self.skip(node, *def)?;
                } else {
                    loop {
                        match (&element.shape, *map) {
                            (Shape::Struct(pair), true) => self.entry(pair, out)?,
                            _ => self.write(element, out)?,
                        }
                        let next = self.leaves.get(node.first).and_then(|l| l.levels.reps.get(l.at)).copied();
                        // A row's text is charged once written; a long list stops at what the budget has left.
                        if out.capacity() as u64 > self.budget.left.get() {
                            return Err(self.budget.refusal(self.name, out.capacity() as u64));
                        }
                        match next {
                            // Every leaf of the element starts the next one there too.
                            Some(r) if r == *rep && self.starts(node, r) => out.push(','),
                            Some(r) if r == *rep => return Err(self.broken()),
                            Some(r) if r > *rep => return Err(self.broken()),
                            _ => break,
                        }
                    }
                }
                out.push(if *map { '}' } else { ']' });
                Ok(())
            }
        }
    }

    /// A map's key and value, the key as text; a map without values has null ones.
    fn entry(&mut self, pair: &[(String, Node)], out: &mut String) -> Result<()> {
        let (key, value) = match pair {
            [(_, key), (_, value)] => (key, Some(value)),
            [(_, key)] => (key, None),
            _ => return Err(self.broken()),
        };
        let mut k = String::new();
        self.write(key, &mut k)?;
        // A key is never null in a map; one that is would read as the text "null".
        if k == "null" {
            return Err(DataError::Format(format!("GeoParquet: column '{}' has a map key that is null", self.name)));
        }
        if k.starts_with('"') {
            out.push_str(&k);
        } else {
            push_text(out, &k);
        }
        out.push(':');
        match value {
            Some(value) => self.write(value, out),
            None => {
                out.push_str("null");
                Ok(())
            }
        }
    }

    fn scalar(&mut self, i: usize, out: &mut String) -> Result<()> {
        let (name, budget) = (self.name, self.budget);
        let Some(leaf) = self.leaves.get_mut(i) else { return Err(broken(name)) };
        let at = leaf.at;
        leaf.at += 1;
        let unsigned = matches!(leaf.kind, Kind::Unsigned);
        if let Kind::Decimal(scale) = leaf.kind {
            let value = match &leaf.slots {
                Slots::I32(v) => v.get(at).map(|n| n.map(i128::from)),
                Slots::I64(v) => v.get(at).map(|n| n.map(i128::from)),
                Slots::Text(v) => match v.get(at) {
                    Some(Some(b)) => match decimal_i128(b.data()) {
                        Some(n) => Some(Some(n)),
                        None if b.data().is_empty() => {
                            return Err(DataError::Format(format!("GeoParquet: column '{name}' holds an empty decimal")));
                        }
                        None => {
                            return Err(DataError::Format(format!("GeoParquet: column '{name}' holds a decimal longer than 38 digits")));
                        }
                    },
                    Some(None) => Some(None),
                    None => None,
                },
                _ => None,
            };
            return match value {
                Some(Some(n)) => {
                    push_decimal(out, n, scale);
                    Ok(())
                }
                Some(None) => {
                    out.push_str("null");
                    Ok(())
                }
                None => Err(broken(name)),
            };
        }
        let written = match &leaf.slots {
            Slots::Bool(v) => v.get(at).map(|b| b.map(|b| out.push_str(if b { "true" } else { "false" }))),
            // An unsigned integer is stored in the bits of a signed one.
            Slots::I32(v) => v.get(at).map(|n| n.map(|n| out.push_str(&if unsigned { (n as u32).to_string() } else { n.to_string() }))),
            Slots::I64(v) => v.get(at).map(|n| n.map(|n| out.push_str(&if unsigned { (n as u64).to_string() } else { n.to_string() }))),
            Slots::F32(v) => v.get(at).map(|f| f.map(|f| push_float(out, f64::from(f), f.to_string()))),
            Slots::F64(v) => {
                v.get(at).map(|f| f.map(|f| push_float(out, f, serde_json::Number::from_f64(f).map(|n| n.to_string()).unwrap_or_default())))
            }
            Slots::Text(v) => match v.get(at) {
                Some(Some(b)) => {
                    // Escaped, a value can take six times its bytes: refused before it is written
                    // past what the budget has left.
                    // Text that isn't UTF-8 is refused, not changed without a word.
                    let Ok(text) = std::str::from_utf8(b.data()) else {
                        return Err(DataError::Format(format!("GeoParquet: column '{name}' holds text that isn't UTF-8")));
                    };
                    let len = out.len().saturating_add(escaped_len(text));
                    if len as u64 > budget.left.get() {
                        return Err(budget.refusal(name, len as u64));
                    }
                    out.reserve(len.saturating_sub(out.len()));
                    push_text(out, text);
                    Some(Some(()))
                }
                Some(None) => Some(None),
                None => None,
            },
        };
        match written {
            Some(Some(())) => Ok(()),
            Some(None) => {
                out.push_str("null");
                Ok(())
            }
            None => Err(broken(name)),
        }
    }
}

/// The refusal of a column whose levels don't make whole rows (a corrupt file).
fn broken(name: &str) -> DataError {
    DataError::Format(format!("GeoParquet: the levels of column '{name}' don't fit together"))
}

/// The decimal `n` × 10^-`scale` as a JSON number, exactly: `1234` of scale 2 is `12.34`.
fn push_decimal(out: &mut String, n: i128, scale: u32) {
    if n < 0 {
        out.push('-');
    }
    let digits = n.unsigned_abs().to_string();
    let scale = usize::try_from(scale).unwrap_or(usize::MAX);
    if scale == 0 {
        out.push_str(&digits);
        return;
    }
    let padded = format!("{digits:0>width$}", width = scale.saturating_add(1));
    let (whole, fraction) = padded.split_at(padded.len() - scale);
    out.push_str(whole);
    out.push('.');
    out.push_str(fraction);
}

/// A float as JSON: its shortest text when finite, else as text JSON has no number for.
fn push_float(out: &mut String, f: f64, finite: String) {
    match f {
        f if f.is_finite() => out.push_str(&finite),
        f if f.is_nan() => out.push_str("\"NaN\""),
        f if f > 0.0 => out.push_str("\"Infinity\""),
        _ => out.push_str("\"-Infinity\""),
    }
}

/// The bytes [`push_text`] writes for `s`.
fn escaped_len(s: &str) -> usize {
    let inner = s
        .chars()
        .map(|c| match c {
            '"' | '\\' | '\n' | '\r' | '\t' => 2,
            c if u32::from(c) < 0x20 => 6,
            c => c.len_utf8(),
        })
        .fold(0usize, usize::saturating_add);
    inner.saturating_add(2)
}

/// `s` as a JSON string.
fn push_text(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if u32::from(c) < 0x20 => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::super::ParquetSource;
    use crate::source::{FeatureSource, Request};
    use crate::{Geometry, Value, wkb};
    use arrow_array::builder::{
        BinaryBuilder, Float64Builder, Int32Builder, ListBuilder, MapBuilder, StringBuilder, StructBuilder, UInt32Builder,
    };
    use arrow_array::{Array, ArrayRef, BinaryArray, Float64Array, Int64Array, RecordBatch, StructArray};
    use arrow_schema::{DataType, Field, Schema};
    use rustgis_geom::{Coord, Extent};
    use std::sync::Arc;

    /// Three points at x = 0, 1, 2 with a struct holding a map, a list of structs, a list of lists
    /// and lists of text, floats, unsigned integers and binary values, with nulls and empty lists.
    fn file(long: usize, key: &str) -> Vec<u8> {
        type Common = MapBuilder<StringBuilder, StringBuilder>;
        let common_type = MapBuilder::new(None, StringBuilder::new(), StringBuilder::new()).finish().data_type().clone();
        let mut names = StructBuilder::new(
            vec![Field::new("primary", DataType::Utf8, true), Field::new("common", common_type, true)],
            vec![Box::new(StringBuilder::new()), Box::new(Common::new(None, StringBuilder::new(), StringBuilder::new()))],
        );
        names.field_builder::<StringBuilder>(0).unwrap().append_value("Rua A");
        let common = names.field_builder::<Common>(1).unwrap();
        common.keys().append_value(key);
        common.values().append_value("A \"Street\"");
        common.append(true).unwrap();
        names.append(true);
        for there in [true, false] {
            names.field_builder::<StringBuilder>(0).unwrap().append_null();
            names.field_builder::<Common>(1).unwrap().append(false).unwrap();
            names.append(there);
        }
        let names = names.finish();

        let mut levels = ListBuilder::new(StructBuilder::from_fields(vec![Field::new("value", DataType::Utf8, true)], 0));
        for v in ["MG".to_string(), format!("Viçosa{}", "x".repeat(long))] {
            levels.values().field_builder::<StringBuilder>(0).unwrap().append_value(v);
            levels.values().append(true);
        }
        levels.append(true);
        levels.append(true);
        levels.append(false);

        let mut tags = ListBuilder::new(StringBuilder::new());
        tags.values().append_value("a");
        tags.values().append_null();
        tags.values().append_value("b\\c\n");
        tags.append(true);
        tags.append(false);
        tags.append(true);

        let mut nums = ListBuilder::new(ListBuilder::new(Int32Builder::new()));
        nums.values().values().append_slice(&[1, 2]);
        nums.values().append(true);
        nums.values().append(true);
        nums.values().append(false);
        nums.append(true);
        nums.values().values().append_value(3);
        nums.values().append(true);
        nums.append(true);
        nums.append(false);

        let mut vals = ListBuilder::new(Float64Builder::new());
        vals.values().append_slice(&[0.1, f64::NAN]);
        vals.append(true);
        vals.values().append_value(f64::INFINITY);
        vals.append(true);
        vals.append(true);

        let mut counts = ListBuilder::new(UInt32Builder::new());
        counts.values().append_value(4_000_000_000);
        counts.append(true);
        counts.append(false);
        counts.append(true);

        let mut blob = ListBuilder::new(BinaryBuilder::new());
        for _ in 0..3 {
            blob.values().append_value([1u8, 2]);
            blob.append(true);
        }

        let pts: Vec<Coord> = (0..3).map(|i| Coord { x: f64::from(i), y: 0.0 }).collect();
        let bbox_fields: Vec<Arc<Field>> =
            ["xmin", "ymin", "xmax", "ymax"].map(|n| Arc::new(Field::new(n, DataType::Float64, false))).into();
        let coord = |f: fn(&Coord) -> f64| Arc::new(Float64Array::from(pts.iter().map(f).collect::<Vec<_>>())) as ArrayRef;
        let bbox = StructArray::new(bbox_fields.clone().into(), vec![coord(|c| c.x), coord(|c| c.y), coord(|c| c.x), coord(|c| c.y)], None);
        let wkbs: Vec<Vec<u8>> = pts.iter().map(|c| wkb::encode(&Geometry::Point(*c))).collect();
        let cols: Vec<ArrayRef> = vec![
            Arc::new(Int64Array::from(vec![1, 2, 3])),
            Arc::new(BinaryArray::from(wkbs.iter().map(Vec::as_slice).collect::<Vec<_>>())),
            Arc::new(bbox),
            Arc::new(names),
            Arc::new(levels.finish()),
            Arc::new(tags.finish()),
            Arc::new(nums.finish()),
            Arc::new(vals.finish()),
            Arc::new(counts.finish()),
            Arc::new(blob.finish()),
        ];
        let names = ["id", "geometry", "bbox", "names", "levels", "tags", "nums", "vals", "counts", "blob"];
        let schema = Arc::new(Schema::new(
            names
                .iter()
                .zip(&cols)
                .map(|(n, c)| Field::new(*n, c.data_type().clone(), !matches!(*n, "id" | "geometry" | "bbox")))
                .collect::<Vec<_>>(),
        ));
        let geo = r#"{"version":"1.1.0","primary_column":"geometry","columns":{"geometry":{"encoding":"WKB","geometry_types":["Point"],
            "covering":{"bbox":{"xmin":["bbox","xmin"],"ymin":["bbox","ymin"],"xmax":["bbox","xmax"],"ymax":["bbox","ymax"]}}}}}"#;
        let props = ::parquet::file::properties::WriterProperties::builder()
            .set_key_value_metadata(Some(vec![::parquet::file::metadata::KeyValue::new("geo".to_string(), geo.to_string())]))
            .build();
        let mut out = Vec::new();
        let mut w = ::parquet::arrow::ArrowWriter::try_new(&mut out, schema.clone(), Some(props)).unwrap();
        w.write(&RecordBatch::try_new(schema, cols).unwrap()).unwrap();
        w.close().unwrap();
        out
    }

    /// Decimals as pyarrow writes them, in fixed-length bytes: a top-level column read as numbers,
    /// and a list of them read as JSON text, exactly.
    #[test]
    fn decimals_in_fixed_length_bytes_are_read() {
        use arrow_array::builder::Decimal128Builder;
        let wkbs: Vec<Vec<u8>> = (0..2).map(|i| wkb::encode(&Geometry::Point(Coord { x: f64::from(i), y: 0.0 }))).collect();
        let mut price = Decimal128Builder::new().with_precision_and_scale(20, 2).unwrap();
        price.append_value(-123_456);
        price.append_null();
        let mut prices = ListBuilder::new(Decimal128Builder::new().with_precision_and_scale(38, 4).unwrap());
        prices.values().append_value(12_345);
        prices.values().append_value(-1);
        prices.values().append_value(100_000_000_000_000_000_001);
        prices.values().append_null();
        prices.append(true);
        prices.append(false);
        let cols: Vec<ArrayRef> = vec![
            Arc::new(Int64Array::from(vec![1, 2])),
            Arc::new(BinaryArray::from(wkbs.iter().map(Vec::as_slice).collect::<Vec<_>>())),
            Arc::new(price.finish()),
            Arc::new(prices.finish()),
        ];
        let names = ["id", "geometry", "price", "prices"];
        let schema =
            Arc::new(Schema::new(names.iter().zip(&cols).map(|(n, c)| Field::new(*n, c.data_type().clone(), true)).collect::<Vec<_>>()));
        let mut out = Vec::new();
        let mut w = ::parquet::arrow::ArrowWriter::try_new(&mut out, schema.clone(), None).unwrap();
        w.write(&RecordBatch::try_new(schema, cols).unwrap()).unwrap();
        w.close().unwrap();
        let src = ParquetSource::open_bytes(out, "t").unwrap().with_columns(&["prices"]);
        let fields = src.info().fields.clone();
        assert_eq!(fields.iter().find(|f| f.name == "price").map(|f| f.ty), Some(crate::FieldType::Double));
        let features = src.read(&ALL).unwrap().features;
        assert_eq!(column(&fields, &features, "price"), [Value::Float(-1234.56), Value::Null]);
        assert_eq!(column(&fields, &features, "prices"), [text("[1.2345,-0.0001,10000000000000000.0001,null]"), Value::Null]);
        assert!(src.info().notes.iter().all(|n| !n.text.contains("decimal") && !n.text.contains("left out")), "{:?}", src.info().notes);
    }

    /// The values of `field` in the rows read, by id.
    fn column(fields: &[crate::Field], features: &[crate::Feature], field: &str) -> Vec<Value> {
        let k = fields.iter().position(|f| f.name == field).unwrap_or_else(|| panic!("no field {field}"));
        let mut rows: Vec<(u64, Value)> = features.iter().map(|f| (f.id, f.attrs.get(k).cloned().unwrap_or_default())).collect();
        rows.sort_by_key(|(id, _)| *id);
        rows.into_iter().map(|(_, v)| v).collect()
    }

    fn text(s: &str) -> Value {
        Value::Text(s.to_string())
    }

    const ALL: Request = Request { extent: None, limit: 100, own: None };

    #[test]
    fn lists_maps_and_structs_are_read_as_json_text() {
        let src = ParquetSource::open_bytes(file(0, "en"), "t").unwrap().with_columns(&[
            "names.primary",
            "names",
            "names.common",
            "levels",
            "tags",
            "nums",
            "vals",
            "counts",
        ]);
        let fields = src.info().fields.clone();
        let names: Vec<&str> = fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["id", "names.primary", "names", "names.common", "levels", "tags", "nums", "vals", "counts"]);
        assert!(fields.iter().skip(1).all(|f| f.ty == crate::FieldType::Text));
        let batch = src.read(&ALL).unwrap();
        let col = |f| column(&fields, &batch.features, f);
        assert_eq!(col("names.primary"), [text("Rua A"), Value::Null, Value::Null]);
        assert_eq!(
            col("names"),
            [text(r#"{"primary":"Rua A","common":{"en":"A \"Street\""}}"#), text(r#"{"primary":null,"common":null}"#), Value::Null]
        );
        assert_eq!(col("names.common"), [text(r#"{"en":"A \"Street\""}"#), Value::Null, Value::Null]);
        assert_eq!(col("levels"), [text(r#"[{"value":"MG"},{"value":"Viçosa"}]"#), text("[]"), Value::Null]);
        assert_eq!(col("tags"), [text(r#"["a",null,"b\\c\n"]"#), Value::Null, text("[]")]);
        assert_eq!(col("nums"), [text("[[1,2],[],null]"), text("[[3]]"), Value::Null]);
        assert_eq!(col("vals"), [text(r#"[0.1,"NaN"]"#), text(r#"["Infinity"]"#), text("[]")]);
        assert_eq!(col("counts"), [text("[4000000000]"), Value::Null, text("[]")]);
        // The text is JSON.
        let all = ["names", "names.common", "levels", "tags", "nums", "vals", "counts"].map(col);
        for v in all.iter().flatten() {
            if let Value::Text(t) = v {
                serde_json::from_str::<serde_json::Value>(t).unwrap();
            }
        }
    }

    #[test]
    fn a_read_of_some_rows_passes_over_the_others_lists() {
        // Only x = 1 and 2: the first row's lists are skipped, not read into the next row.
        let src = ParquetSource::open_bytes(file(0, "en"), "t").unwrap().with_columns(&["levels", "nums"]);
        let fields = src.info().fields.clone();
        let batch = src.read(&Request { extent: Some(Extent::new(0.5, -1.0, 2.5, 1.0)), limit: 100, own: None }).unwrap();
        assert_eq!(column(&fields, &batch.features, "levels"), [text("[]"), Value::Null]);
        assert_eq!(column(&fields, &batch.features, "nums"), [text("[[3]]"), Value::Null]);
    }

    #[test]
    fn without_columns_the_fields_and_notice_are_as_before() {
        let src = ParquetSource::open_bytes(file(0, "en"), "t").unwrap();
        let names: Vec<&str> = src.info().fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["id"]);
        let left = "7 columns of types RustGIS has no field for were left out: names (struct), levels (list), tags (list), nums (list), vals (list), counts (list), blob (list)";
        assert_eq!(src.info().notes.iter().map(|n| n.text.as_str()).collect::<Vec<_>>(), [left]);
        // Those it can read are offered, a struct's own columns after it; a list of binary values isn't.
        let offered = |src: &ParquetSource| src.nested_columns().into_iter().map(|(p, k)| format!("{p} {k}")).collect::<Vec<_>>();
        let all = [
            "names struct",
            "names.primary value",
            "names.common map",
            "levels list",
            "tags list",
            "nums list",
            "vals list",
            "counts list",
        ];
        assert_eq!(offered(&src), all);
        // A column read whole leaves the notice; a struct's field alone doesn't. Neither is offered again.
        let src = src.with_columns(&["levels", "names.primary"]);
        let left = "6 columns of types RustGIS has no field for were left out: names (struct), tags (list), nums (list), vals (list), counts (list), blob (list)";
        assert_eq!(src.info().notes.iter().map(|n| n.text.as_str()).collect::<Vec<_>>(), [left]);
        assert_eq!(offered(&src), ["names struct", "names.common map", "tags list", "nums list", "vals list", "counts list"]);
    }

    #[test]
    fn columns_not_read_are_said() {
        let src = ParquetSource::open_bytes(file(0, "en"), "t").unwrap();
        let inner = src
            .reader
            .metadata()
            .file_metadata()
            .schema_descr()
            .columns()
            .iter()
            .map(|c| c.path().string())
            .find(|p| p.starts_with("levels."))
            .unwrap();
        // The geometry is read as the geometry already.
        let src = src.with_columns(&["nope", "blob", &inner, "geometry", "bbox.xmin", "levels", "blob", "nope"]);
        let names: Vec<&str> = src.info().fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["id", "levels"]);
        let notes: Vec<&str> = src.info().notes.iter().map(|n| n.text.as_str()).collect();
        let blob = src
            .reader
            .metadata()
            .file_metadata()
            .schema_descr()
            .columns()
            .iter()
            .map(|c| c.path().string())
            .find(|p| p.starts_with("blob."))
            .unwrap();
        let refused = format!(
            "3 columns asked for were left out: blob ({blob} holds binary values), {inner} (inside the list levels: ask for the list), \
             bbox.xmin (the geometry's bounding box, not an attribute)"
        );
        let left = "5 columns of types RustGIS has no field for were left out: names (struct), tags (list), nums (list), vals (list), counts (list)";
        // Nothing for the geometry, its box said as not an attribute, and `blob` said once, with why.
        assert_eq!(notes, [refused.as_str(), "1 column asked for isn't in the file: nope", left]);
        // Past the first 64; a path asked for before (`c0`) or read already (`id`, the geometry) isn't left out.
        let many: Vec<String> = (0..65).map(|i| format!("c{i}")).chain(["c0".into(), "id".into(), "geometry".into()]).collect();
        let paths: Vec<&str> = many.iter().map(String::as_str).collect();
        let src = ParquetSource::open_bytes(file(0, "en"), "t").unwrap().with_columns(&paths);
        let notes: Vec<&str> = src.info().notes.iter().map(|n| n.text.as_str()).collect();
        assert!(notes.contains(&"1 column asked for was left out: c64 (past the first 64)"), "{notes:?}");
        assert!(
            notes.iter().any(|n| n.starts_with("64 columns asked for aren't in the file: c0, c1,") && n.ends_with(" and 52 more")),
            "{notes:?}"
        );
        // Opened again in a system given it, each request is made again as it was: the first 64
        // apply to each alone, so a path the second took is kept.
        let mut second: Vec<String> = (0..63).map(|i| format!("c{i}")).collect();
        second.push("names.primary".into());
        let second: Vec<&str> = second.iter().map(String::as_str).collect();
        let mut src = ParquetSource::open_bytes(file(0, "en"), "t").unwrap().with_columns(&["levels"]).with_columns(&second);
        let read = |s: &ParquetSource| ["levels", "names.primary"].map(|f| s.info().fields.iter().any(|x| x.name == f));
        assert_eq!(read(&src), [true, true]);
        assert!(src.assign_crs(crate::raster::Crs::LonLat).unwrap());
        assert_eq!(read(&src), [true, true]);
    }

    #[test]
    fn json_text_is_charged_to_the_decoded_budget() {
        // One value of about 64 kB: read within a budget that holds it, refused within one that doesn't.
        let bytes = file(64 << 10, "en");
        let src = ParquetSource::open_bytes(bytes.clone(), "t").unwrap().with_columns(&["levels"]).with_decoded_bytes(1 << 20);
        let fields = src.info().fields.clone();
        let read = src.read(&ALL).unwrap();
        assert!(matches!(column(&fields, &read.features, "levels").first(), Some(Value::Text(t)) if t.len() > 64 << 10));
        let src = ParquetSource::open_bytes(bytes, "t").unwrap().with_columns(&["levels"]).with_decoded_bytes(100 << 10);
        let err = src.read(&ALL).unwrap_err().to_string();
        assert!(err.contains("decoded-column budget") && err.contains("'levels'"), "{err}");
    }

    #[test]
    fn a_struct_is_read_by_web_address() {
        // A long map key, and a long value after `names`, put the map's values past what the
        // footer's fetch and the first leaf's bring in: they are read from chunks fetched for them.
        let url = "https://test.example/nested-3889.parquet";
        let key = "k".repeat(200 << 10);
        crate::source::remote::testing::serve(url, file(200 << 10, &key));
        let (fields, batch) = crate::source::query_url_blocking(url, vec!["names".into()], ALL).unwrap();
        let names = format!(r#"{{"primary":"Rua A","common":{{"{key}":"A \"Street\""}}}}"#);
        assert_eq!(column(&fields, &batch.features, "names"), [text(&names), text(r#"{"primary":null,"common":null}"#), Value::Null]);
    }

    /// A point a row of `bare` (x = 0, 1, …) with older lists: a LIST group whose repeated field
    /// is the element (`["a","b"]`, then nulls) and a repeated column without a group (`bare`),
    /// in data pages of about 16 kB. In the first row only: a list whose group is named `_tuple`
    /// but not after it (`[7]`), a list whose group holds one repeated field
    /// (`[{"values":[1,2]}]`), a map without values (`{"en":null}`, then `{}`), text that isn't
    /// UTF-8 (`bad`), a MAP whose entry group is a list (`m`, read as the list `[[1,2]]`) and a
    /// map with a null key (`nk`), a struct holding a decimal (`dec`) and a list of text in DELTA
    /// pages (`dl`), and a struct that its first field says is null while its second holds 7 (`s`).
    fn legacy_file(bare: &[Vec<i32>]) -> Vec<u8> {
        use ::parquet::data_type::{ByteArray, ByteArrayType, Int32Type};
        let message = "message schema { required binary geometry; \
            optional group tags (LIST) { repeated binary array (UTF8); } \
            repeated int32 bare; \
            optional group other (LIST) { repeated group x_tuple { required int32 v; } } \
            optional group nest (LIST) { repeated group element { repeated int32 values; } } \
            optional group keys (MAP) { repeated group key_value { required binary key (UTF8); } } \
            optional group bad (LIST) { repeated binary array (UTF8); } \
            optional group m (MAP) { repeated group key_value (LIST) { repeated int32 element; } } \
            optional group nk (MAP) { repeated group key_value { optional binary key (UTF8); } } \
            optional group dec { optional int32 d (DECIMAL(5,2)); } \
            optional group dl (LIST) { repeated binary array (UTF8); } \
            optional group s { optional int32 a; optional int32 b; } }";
        let schema = Arc::new(::parquet::schema::parser::parse_message_type(message).unwrap());
        let geo = r#"{"version":"1.0.0","primary_column":"geometry","columns":{"geometry":{"encoding":"WKB","geometry_types":["Point"]}}}"#;
        let props = ::parquet::file::properties::WriterProperties::builder()
            .set_key_value_metadata(Some(vec![::parquet::file::metadata::KeyValue::new("geo".to_string(), geo.to_string())]))
            .set_data_page_size_limit(16 << 10)
            .set_write_batch_size(256)
            .set_dictionary_enabled(false)
            .set_column_encoding(vec!["dl".to_string(), "array".to_string()].into(), ::parquet::basic::Encoding::DELTA_BYTE_ARRAY)
            .build();
        let mut out = Vec::new();
        let mut w = ::parquet::file::writer::SerializedFileWriter::new(&mut out, schema, Arc::new(props)).unwrap();
        let mut rg = w.next_row_group().unwrap();
        let wkbs: Vec<ByteArray> =
            (0..bare.len()).map(|i| ByteArray::from(wkb::encode(&Geometry::Point(Coord { x: i as f64, y: 0.0 })))).collect();
        let mut col = rg.next_column().unwrap().unwrap();
        col.typed::<ByteArrayType>().write_batch(&wkbs, None, None).unwrap();
        col.close().unwrap();
        // The first row's values and levels, and the definition level `rest` in the other rows.
        macro_rules! first_row {
            ($t:ty, $values:expr, $defs:expr, $reps:expr, $rest:expr) => {{
                let defs: Vec<i16> = [$defs.as_slice(), &vec![$rest; bare.len() - 1]].concat();
                let reps: Vec<i16> = [$reps.as_slice(), &vec![0; bare.len() - 1]].concat();
                let mut col = rg.next_column().unwrap().unwrap();
                col.typed::<$t>().write_batch(&$values, Some(&defs), Some(&reps)).unwrap();
                col.close().unwrap();
            }};
        }
        first_row!(ByteArrayType, [ByteArray::from("a"), ByteArray::from("b")], [2, 2], [0, 1], 0);
        let (mut values, mut defs, mut reps) = (Vec::new(), Vec::new(), Vec::new());
        for row in bare {
            if row.is_empty() {
                defs.push(0);
                reps.push(0);
            }
            for (k, v) in row.iter().enumerate() {
                values.push(*v);
                defs.push(1);
                reps.push(i16::from(k > 0));
            }
        }
        let mut col = rg.next_column().unwrap().unwrap();
        col.typed::<Int32Type>().write_batch(&values, Some(&defs), Some(&reps)).unwrap();
        col.close().unwrap();
        first_row!(Int32Type, [7], [2], [0], 0);
        first_row!(Int32Type, [1, 2], [3, 3], [0, 2], 0);
        first_row!(ByteArrayType, [ByteArray::from("en")], [2], [0], 1);
        first_row!(ByteArrayType, [ByteArray::from(vec![0xff_u8])], [2], [0], 0);
        first_row!(Int32Type, [1, 2], [3, 3], [0, 2], 0);
        first_row!(ByteArrayType, Vec::<ByteArray>::new(), [2], [0], 0);
        first_row!(Int32Type, [1234], [2], [0], 0);
        first_row!(ByteArrayType, [ByteArray::from("x")], [2], [0], 0);
        first_row!(Int32Type, Vec::<i32>::new(), [0], [0], 0);
        first_row!(Int32Type, [7], [2], [0], 0);
        rg.close().unwrap();
        w.close().unwrap();
        out
    }

    #[test]
    fn older_lists_are_read() {
        let src = ParquetSource::open_bytes(legacy_file(&[vec![1, 2], vec![]]), "t")
            .unwrap()
            .with_columns(&["tags", "bare", "other", "nest", "keys", "m"]);
        let fields = src.info().fields.clone();
        let batch = src.read(&ALL).unwrap();
        assert_eq!(column(&fields, &batch.features, "tags"), [text(r#"["a","b"]"#), Value::Null]);
        assert_eq!(column(&fields, &batch.features, "bare"), [text("[1,2]"), text("[]")]);
        assert_eq!(column(&fields, &batch.features, "other"), [text("[7]"), Value::Null]);
        assert_eq!(column(&fields, &batch.features, "nest"), [text(r#"[{"values":[1,2]}]"#), Value::Null]);
        assert_eq!(column(&fields, &batch.features, "keys"), [text(r#"{"en":null}"#), text("{}")]);
        assert_eq!(column(&fields, &batch.features, "m"), [text("[[1,2]]"), Value::Null]);
        // Read cleanly, nothing is said to be left out of what was asked for.
        assert!(src.info().notes.iter().all(|n| !n.text.contains("asked for")), "{:?}", src.info().notes);
        let src = ParquetSource::open_bytes(legacy_file(&[vec![1], vec![]]), "t").unwrap().with_columns(&["dec", "dl"]);
        let refused = "1 column asked for was left out: \
            dl (dl.array holds text in DELTA pages, which a list or struct read as JSON doesn't take)";
        assert!(src.info().notes.iter().any(|n| n.text == refused), "{:?}", src.info().notes);
        // A decimal is written exactly, as its digits.
        let fields = src.info().fields.clone();
        assert_eq!(column(&fields, &src.read(&ALL).unwrap().features, "dec"), [text(r#"{"d":12.34}"#), Value::Null]);
    }

    #[test]
    fn text_that_isnt_utf8_null_map_keys_and_values_under_a_null_are_refused() {
        let read = |p| ParquetSource::open_bytes(legacy_file(&[vec![1], vec![]]), "t").unwrap().with_columns(&[p]).read(&ALL);
        let err = read("bad").unwrap_err().to_string();
        assert!(err.contains("column 'bad' holds text that isn't UTF-8"), "{err}");
        let err = read("nk").unwrap_err().to_string();
        assert!(err.contains("column 'nk' has a map key that is null"), "{err}");
        // `s.a` says `s` is null where `s.b` holds 7: refused, not read as null.
        let err = read("s").unwrap_err().to_string();
        assert!(err.contains("the levels of column 's' don't fit together"), "{err}");
    }

    #[test]
    fn a_long_lists_levels_are_refused_as_its_page_is_read() {
        // 50,000 levels in one row (about 2.4 MB held as they are read), in a page of 200 kB: refused at the page, before the crate decodes them all.
        let src = ParquetSource::open_bytes(legacy_file(&[(0..50_000).collect(), vec![]]), "t")
            .unwrap()
            .with_columns(&["bare"])
            .with_decoded_bytes(1 << 20);
        let err = src.read(&ALL).unwrap_err().to_string();
        assert!(err.contains("the levels of its pages take") && err.contains("budget has left"), "{err}");
    }

    #[test]
    fn a_page_a_skip_stops_in_is_held_when_the_read_takes_from_it() {
        // Row 1's 50,000 levels (about 2.4 MB) share row 0's page: the skip over row 0 fetches it,
        // and the read of row 1 holds it whole before the crate decodes its levels.
        let src = ParquetSource::open_bytes(legacy_file(&[vec![0], (0..50_000).collect()]), "t")
            .unwrap()
            .with_columns(&["bare"])
            .with_decoded_bytes(1 << 20);
        let err = src.read(&Request { extent: Some(Extent::new(0.5, -1.0, 1.5, 1.0)), limit: 100, own: None }).unwrap_err().to_string();
        assert!(err.contains("the levels of its pages take"), "{err}");
    }

    #[test]
    fn a_lists_values_are_counted_in_the_unbounded_scan_check() {
        // 50,000 values in one row: 6.4 MB of value slots at 128 bytes each, past a 4 MB budget
        // that its two rows and 200 kB of pages would fit.
        let src = ParquetSource::open_bytes(legacy_file(&[(0..50_000).collect(), vec![]]), "t")
            .unwrap()
            .with_columns(&["bare"])
            .with_scan_bytes(4 << 20);
        let md = src.reader.metadata().clone();
        let err = src.check_scan_bytes(&md, 0, false).unwrap_err().to_string();
        assert!(err.contains("decoded-column budget for an unbounded view"), "{err}");
    }

    #[test]
    fn long_lists_in_rows_passed_over_hold_nothing() {
        // 200 rows of 1,000 levels (about 10 MB were they held) over many pages, then the row the extent
        // takes: the pages only skipped aren't held, so it is read within a 1 MB budget.
        let mut bare: Vec<Vec<i32>> = vec![(0..1000).collect(); 200];
        bare.push(vec![7]);
        let src = ParquetSource::open_bytes(legacy_file(&bare), "t").unwrap().with_columns(&["bare"]).with_decoded_bytes(1 << 20);
        let fields = src.info().fields.clone();
        let batch = src.read(&Request { extent: Some(Extent::new(199.5, -1.0, 200.5, 1.0)), limit: 100, own: None }).unwrap();
        assert_eq!(column(&fields, &batch.features, "bare"), [text("[7]")]);
    }

    #[test]
    fn escaped_text_past_the_budget_is_refused() {
        // 100 kB of control characters, read as 100 kB, would be 600 kB of JSON text.
        let field = Field::new("t", DataType::Utf8, true);
        let inner = Arc::new(arrow_array::StringArray::from(vec![Some("\u{1}".repeat(100 << 10))])) as ArrayRef;
        let point = wkb::encode(&Geometry::Point(Coord { x: 0.0, y: 0.0 }));
        let cols: Vec<ArrayRef> = vec![
            Arc::new(BinaryArray::from(vec![point.as_slice()])),
            Arc::new(StructArray::new(vec![Arc::new(field)].into(), vec![inner], None)),
        ];
        let s_type = cols.get(1).map(|c| c.data_type().clone()).unwrap();
        let schema = Arc::new(Schema::new(vec![Field::new("geometry", DataType::Binary, false), Field::new("s", s_type, true)]));
        let geo = r#"{"version":"1.0.0","primary_column":"geometry","columns":{"geometry":{"encoding":"WKB","geometry_types":["Point"]}}}"#;
        let props = ::parquet::file::properties::WriterProperties::builder()
            .set_key_value_metadata(Some(vec![::parquet::file::metadata::KeyValue::new("geo".to_string(), geo.to_string())]))
            .build();
        let mut bytes = Vec::new();
        let mut w = ::parquet::arrow::ArrowWriter::try_new(&mut bytes, schema.clone(), Some(props)).unwrap();
        w.write(&RecordBatch::try_new(schema, cols).unwrap()).unwrap();
        w.close().unwrap();
        let read =
            |budget| ParquetSource::open_bytes(bytes.clone(), "t").unwrap().with_columns(&["s"]).with_decoded_bytes(budget).read(&ALL);
        let err = read(400 << 10).unwrap_err().to_string();
        assert!(err.contains("decoded-column budget") && err.contains("'s'"), "{err}");
        let fields = vec![crate::Field::new("s".to_string(), crate::FieldType::Text)];
        let whole = read(2 << 20).unwrap();
        let expected = format!(r#"{{"t":"{}"}}"#, r"\u0001".repeat(100 << 10));
        assert_eq!(column(&fields, &whole.features, "s"), [text(&expected)]);
    }

    /// Wide dictionary-encoded fixed-length decimals are charged to the decoded-column budget on
    /// both top-level and nested paths, and nested BYTE_ARRAY / sign-extended / invalid byte
    /// decimals behave as declared.
    #[test]
    fn byte_decimals_budget_and_nested_variants() {
        use ::parquet::data_type::{ByteArray, ByteArrayType, FixedLenByteArray, FixedLenByteArrayType};
        use ::parquet::file::writer::SerializedFileWriter;
        let geo = r#"{"version":"1.0.0","primary_column":"geometry","columns":{"geometry":{"encoding":"WKB","geometry_types":["Point"]}}}"#;
        let props = ::parquet::file::properties::WriterProperties::builder()
            .set_key_value_metadata(Some(vec![::parquet::file::metadata::KeyValue::new("geo".to_string(), geo.to_string())]))
            .set_dictionary_enabled(true)
            .build();
        let schema = Arc::new(
            ::parquet::schema::parser::parse_message_type(
                "message m {
                    REQUIRED BINARY geometry;
                    REQUIRED FIXED_LEN_BYTE_ARRAY (2048) top (DECIMAL(10,2));
                    OPTIONAL group nested (LIST) {
                        REPEATED group list {
                            OPTIONAL FIXED_LEN_BYTE_ARRAY (2048) element (DECIMAL(10,2));
                        }
                    }
                }",
            )
            .unwrap(),
        );
        let mut wide = vec![0u8; 2048];
        wide[2047] = 42;
        let wide_val = FixedLenByteArray::from(ByteArray::from(wide));
        let n = 200;
        let mut bytes = Vec::new();
        let mut w = SerializedFileWriter::new(&mut bytes, schema, Arc::new(props)).unwrap();
        let mut rg = w.next_row_group().unwrap();
        let geom = ByteArray::from(wkb::encode(&Geometry::Point(Coord { x: 0.0, y: 0.0 })));
        let mut col = rg.next_column().unwrap().unwrap();
        col.typed::<ByteArrayType>().write_batch(&vec![geom; n], None, None).unwrap();
        col.close().unwrap();
        let mut col = rg.next_column().unwrap().unwrap();
        col.typed::<FixedLenByteArrayType>().write_batch(&vec![wide_val.clone(); n], None, None).unwrap();
        col.close().unwrap();
        let mut col = rg.next_column().unwrap().unwrap();
        col.typed::<FixedLenByteArrayType>().write_batch(&vec![wide_val; n], Some(&vec![3; n]), Some(&vec![0; n])).unwrap();
        col.close().unwrap();
        rg.close().unwrap();
        w.close().unwrap();

        let all = Request { extent: None, limit: n, own: None };
        // Top-level fixed-length decimal: 200 * 2048 = ~400 kB exceeds a 100 kB budget.
        let top_err =
            ParquetSource::open_bytes(bytes.clone(), "t").unwrap().with_decoded_bytes(100 << 10).read(&all).unwrap_err().to_string();
        assert!(top_err.contains("decoded-column budget") && top_err.contains("'top'"), "{top_err}");

        // Nested fixed-length decimal: refused under a 500 kB budget (after top-level takes ~400 kB),
        // succeeds under a 2 MB budget.
        let nested_err = ParquetSource::open_bytes(bytes.clone(), "t")
            .unwrap()
            .with_columns(&["nested"])
            .with_decoded_bytes(500 << 10)
            .read(&all)
            .unwrap_err()
            .to_string();
        assert!(nested_err.contains("decoded-column budget") && nested_err.contains("nested"), "{nested_err}");
        let ok = ParquetSource::open_bytes(bytes, "t").unwrap().with_columns(&["nested"]).with_decoded_bytes(2 << 20).read(&all).unwrap();
        assert_eq!(ok.features.len(), n);

        // Extreme scale (324, where 10^-324 underflows to 0.0) keeps accurate field_range bounds.
        let tiny_schema = Arc::new(
            ::parquet::schema::parser::parse_message_type("message m { REQUIRED BINARY geometry; REQUIRED BINARY d (DECIMAL(324,324)); }")
                .unwrap(),
        );
        let tiny_props = ::parquet::file::properties::WriterProperties::builder()
            .set_key_value_metadata(Some(vec![::parquet::file::metadata::KeyValue::new("geo".to_string(), geo.to_string())]))
            .build();
        let mut tiny_bytes = Vec::new();
        let mut w = SerializedFileWriter::new(&mut tiny_bytes, tiny_schema, Arc::new(tiny_props)).unwrap();
        let mut rg = w.next_row_group().unwrap();
        let geom = ByteArray::from(wkb::encode(&Geometry::Point(Coord { x: 0.0, y: 0.0 })));
        let mut col = rg.next_column().unwrap().unwrap();
        col.typed::<ByteArrayType>().write_batch(&[geom], None, None).unwrap();
        col.close().unwrap();
        let ten38: i128 = 100_000_000_000_000_000_000_000_000_000_000_000_000;
        let mut col = rg.next_column().unwrap().unwrap();
        col.typed::<ByteArrayType>().write_batch(&[ByteArray::from(ten38.to_be_bytes().to_vec())], None, None).unwrap();
        col.close().unwrap();
        rg.close().unwrap();
        w.close().unwrap();
        let tiny_src = ParquetSource::open_bytes(tiny_bytes, "t").unwrap();
        let (lo, hi) = tiny_src.field_range("d").unwrap();
        assert!(lo <= 1e-286 && hi >= 1e-286 && lo > 0.0, "{lo:?} {hi:?}");

        // Exact f64::MAX stored as BYTE_ARRAY DECIMAL(332, 23): integer(f64::MAX) * 10^23 stays
        // finite (f64::MAX) in both read_values and field_range, while a value past f64::MAX reads
        // as empty with DroppedValue.
        let mut fmax_be = vec![0u8; 128];
        // f64::MAX = (2^53 - 1) * 2^971 = (2^53 - 1) << 971 = 0x1f_ffff_ffff_ffff << 971.
        // Byte 0 (bits 1023..1016) = 0xff, ..., byte 6 (bits 975..968) = 0xf8, rest 0.
        let top56: u64 = ((1u64 << 53) - 1) << 3;
        fmax_be[..7].copy_from_slice(&top56.to_be_bytes()[1..8]);
        // Multiply big-endian unsigned bytes by 10^23 (in 23 steps of *10).
        let mul10 = |buf: &mut Vec<u8>| {
            let mut carry = 0u16;
            for b in buf.iter_mut().rev() {
                let v = u16::from(*b) * 10 + carry;
                *b = v as u8;
                carry = v >> 8;
            }
            if carry > 0 {
                buf.insert(0, carry as u8);
            }
        };
        for _ in 0..23 {
            mul10(&mut fmax_be);
        }
        // Ensure positive two's complement sign bit.
        if fmax_be[0] & 0x80 != 0 {
            fmax_be.insert(0, 0);
        }
        let mut past_max = fmax_be.clone();
        mul10(&mut past_max);
        if past_max[0] & 0x80 != 0 {
            past_max.insert(0, 0);
        }
        let max_schema = Arc::new(
            ::parquet::schema::parser::parse_message_type("message m { REQUIRED BINARY geometry; REQUIRED BINARY d (DECIMAL(332,23)); }")
                .unwrap(),
        );
        let max_props = ::parquet::file::properties::WriterProperties::builder()
            .set_key_value_metadata(Some(vec![::parquet::file::metadata::KeyValue::new("geo".to_string(), geo.to_string())]))
            .build();
        let make_max = |vals: &[Vec<u8>]| -> Vec<u8> {
            let mut out = Vec::new();
            let mut w = SerializedFileWriter::new(&mut out, max_schema.clone(), Arc::new(max_props.clone())).unwrap();
            let mut rg = w.next_row_group().unwrap();
            let geom = ByteArray::from(wkb::encode(&Geometry::Point(Coord { x: 0.0, y: 0.0 })));
            let mut col = rg.next_column().unwrap().unwrap();
            col.typed::<ByteArrayType>().write_batch(&vec![geom; vals.len()], None, None).unwrap();
            col.close().unwrap();
            let mut col = rg.next_column().unwrap().unwrap();
            let ba: Vec<ByteArray> = vals.iter().cloned().map(ByteArray::from).collect();
            col.typed::<ByteArrayType>().write_batch(&ba, None, None).unwrap();
            col.close().unwrap();
            rg.close().unwrap();
            w.close().unwrap();
            out
        };
        let max_src = ParquetSource::open_bytes(make_max(&[fmax_be.clone()]), "t").unwrap();
        let max_fields = max_src.info().fields.clone();
        assert_eq!(column(&max_fields, &max_src.read(&ALL).unwrap().features, "d"), [Value::Float(f64::MAX)]);
        assert_eq!(max_src.field_range("d"), Some((f64::MAX.next_down(), f64::MAX)));
        let over_src = ParquetSource::open_bytes(make_max(&[past_max]), "t").unwrap();
        let over_fields = over_src.info().fields.clone();
        let over_batch = over_src.read(&ALL).unwrap();
        assert_eq!(column(&over_fields, &over_batch.features, "d"), [Value::Null]);
        assert_eq!(over_src.field_range("d"), None);

        // Nested BYTE_ARRAY decimal, 32-byte sign-extended decimal, empty bytes, and >16-byte overflow.
        let nested_file = |var_bytes: Vec<u8>, fixed32: Vec<u8>| -> Vec<u8> {
            let schema = Arc::new(
                ::parquet::schema::parser::parse_message_type(
                    "message m {
                        REQUIRED BINARY geometry;
                        OPTIONAL group s {
                            OPTIONAL BINARY v (DECIMAL(10,1));
                            OPTIONAL FIXED_LEN_BYTE_ARRAY (32) w (DECIMAL(38,2));
                        }
                    }",
                )
                .unwrap(),
            );
            let props = ::parquet::file::properties::WriterProperties::builder()
                .set_key_value_metadata(Some(vec![::parquet::file::metadata::KeyValue::new("geo".to_string(), geo.to_string())]))
                .build();
            let mut out = Vec::new();
            let mut w = SerializedFileWriter::new(&mut out, schema, Arc::new(props)).unwrap();
            let mut rg = w.next_row_group().unwrap();
            let geom = ByteArray::from(wkb::encode(&Geometry::Point(Coord { x: 0.0, y: 0.0 })));
            let mut col = rg.next_column().unwrap().unwrap();
            col.typed::<ByteArrayType>().write_batch(&[geom], None, None).unwrap();
            col.close().unwrap();
            let mut col = rg.next_column().unwrap().unwrap();
            col.typed::<ByteArrayType>().write_batch(&[ByteArray::from(var_bytes)], Some(&[2]), None).unwrap();
            col.close().unwrap();
            let mut col = rg.next_column().unwrap().unwrap();
            col.typed::<FixedLenByteArrayType>()
                .write_batch(&[FixedLenByteArray::from(ByteArray::from(fixed32))], Some(&[2]), None)
                .unwrap();
            col.close().unwrap();
            rg.close().unwrap();
            w.close().unwrap();
            out
        };
        let mut neg_sign_ext = vec![0xffu8; 32];
        neg_sign_ext[31] = 0x9c; // -100 => -1.00
        let ok = ParquetSource::open_bytes(nested_file(vec![3], neg_sign_ext.clone()), "t").unwrap().with_columns(&["s"]);
        let fields = ok.info().fields.clone();
        assert_eq!(column(&fields, &ok.read(&ALL).unwrap().features, "s"), [text(r#"{"v":0.3,"w":-1.00}"#)]);

        let empty_err = ParquetSource::open_bytes(nested_file(Vec::new(), neg_sign_ext), "t")
            .unwrap()
            .with_columns(&["s"])
            .read(&ALL)
            .unwrap_err()
            .to_string();
        assert!(empty_err.contains("empty decimal"), "{empty_err}");

        let mut too_wide = vec![0u8; 32];
        too_wide[0] = 1;
        let wide_err = ParquetSource::open_bytes(nested_file(vec![3], too_wide), "t")
            .unwrap()
            .with_columns(&["s"])
            .read(&ALL)
            .unwrap_err()
            .to_string();
        assert!(wide_err.contains("longer than 38 digits"), "{wide_err}");
    }
}
