//! How [`crate::Features`] keeps a layer's rows (#2431): split into parts of up to [`PART`] rows,
//! and in each part every field's values in a column of their own, beside the part's ids and
//! geometry. Every column of a part, and its ids and geometry, is shared (`Arc`) and copied only by
//! a change to it, so a copy of the layer (an Undo snapshot) holds only what was changed since:
//! setting one value copies one part of one column, and adding or removing a field changes no
//! part of the others.
//!
//! Rows stay dense and in order: removing rows moves the rows after them up, so a row's position
//! is what selection, labels and caches key on. Only parts with rows appear in the row index.

use crate::shapes::{Laid, Shapes};
use crate::{Coord, Feature, Geometry, Shape, Value, ValueRef, memory::allocation_block};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet, TryReserveError, VecDeque};
use std::ops::Range;
use std::sync::Arc;

/// The most rows a part holds: about 100 KB per column of values, small enough that one edit copies
/// little, large enough that a layer of half a million rows is a hundred-odd parts.
pub(crate) const PART: usize = 4096;
const FIRST_READ_ROWS: usize = 4;

/// Minimum rows in a part column before dictionary encoding is attempted.
const DICT_MIN_ROWS: usize = 64;
/// Most distinct values stored in a 1-byte dictionary column (`Col::Dict8`).
const DICT8_MAX: usize = 256;
/// Most distinct values stored in a 2-byte dictionary column (`Col::Dict16`).
const DICT16_MAX: usize = 1024;

#[derive(Hash, PartialEq, Eq)]
enum ValueKey<'a> {
    Null,
    Int(i64),
    Float(u64),
    Text(&'a str),
    Bool(bool),
    Date(crate::Date),
    DateTime(crate::DateTime),
}

impl<'a> ValueKey<'a> {
    fn of(v: &'a Value) -> Self {
        match v {
            Value::Null => Self::Null,
            Value::Int(n) => Self::Int(*n),
            Value::Float(f) => Self::Float(f.to_bits()),
            Value::Text(s) => Self::Text(s.as_str()),
            Value::Bool(b) => Self::Bool(*b),
            Value::Date(d) => Self::Date(*d),
            Value::DateTime(dt) => Self::DateTime(*dt),
        }
    }
}

/// Why a copy of rows stopped: its step said to (Cancel), or the computer refused memory for it.
#[derive(Debug)]
pub enum CopyStop<E> {
    Step(E),
    Memory(TryReserveError),
}

impl<E> From<TryReserveError> for CopyStop<E> {
    fn from(e: TryReserveError) -> Self {
        CopyStop::Memory(e)
    }
}

impl From<CopyStop<crate::DataError>> for crate::DataError {
    fn from(e: CopyStop<crate::DataError>) -> Self {
        match e {
            CopyStop::Step(e) => e,
            CopyStop::Memory(e) => crate::DataError::Io(std::io::Error::new(std::io::ErrorKind::OutOfMemory, e)),
        }
    }
}

#[derive(Clone, Debug)]
enum Dict {
    U8 { dict: Vec<Value>, counts: Vec<u16>, idx: Vec<u8> },
    U16 { dict: Vec<Value>, counts: Vec<u16>, idx: Vec<u16> },
}

fn try_clone_value(v: &Value) -> Result<Value, TryReserveError> {
    match v {
        Value::Text(s) => {
            let mut copy = String::new();
            copy.try_reserve_exact(s.len())?;
            copy.push_str(s);
            Ok(Value::Text(copy))
        }
        other => Ok(other.clone()),
    }
}

impl Dict {
    fn len(&self) -> usize {
        match self {
            Dict::U8 { idx, .. } => idx.len(),
            Dict::U16 { idx, .. } => idx.len(),
        }
    }

    fn into_vec(self) -> Vec<Value> {
        match self {
            Dict::U8 { dict, idx, .. } => idx.into_iter().map(|c| dict.get(usize::from(c)).cloned().unwrap_or(Value::Null)).collect(),
            Dict::U16 { dict, idx, .. } => idx.into_iter().map(|c| dict.get(usize::from(c)).cloned().unwrap_or(Value::Null)).collect(),
        }
    }

    fn try_to_vec(&self, additional: usize) -> Result<Vec<Value>, TryReserveError> {
        let mut out = reserved(self.len().saturating_add(additional))?;
        match self {
            Dict::U8 { dict, idx, .. } => {
                for &c in idx {
                    let v = dict.get(usize::from(c)).map_or(Ok(Value::Null), try_clone_value)?;
                    out.push(v);
                }
            }
            Dict::U16 { dict, idx, .. } => {
                for &c in idx {
                    let v = dict.get(usize::from(c)).map_or(Ok(Value::Null), try_clone_value)?;
                    out.push(v);
                }
            }
        }
        Ok(out)
    }
}

/// The values of a column chunk whose every value has one type (#3902), where a [`Value`] takes
/// 24 bytes a row: plain `i64`s or `f64`s (8 bytes a row); text packed into one buffer, each
/// row's end at 4 bytes a row (and no allocation of its own); yes/no as a bit a row; dates as the
/// `i32` days [`crate::Date`] keeps (4 bytes a row); date-times as the `i64` microseconds
/// [`crate::DateTime`] keeps (8 bytes a row) and their offset from UTC, once for the chunk when
/// every row has the same one and 2 bytes a row otherwise. Each hands back exactly the value it
/// was given, zone and microseconds included.
#[derive(Clone, Debug)]
enum Nums {
    Int(Vec<i64>),
    Float(Vec<f64>),
    /// Boxed, so a column of another kind is no larger for it.
    Text(Box<Packed>),
    /// Boxed, as text is.
    Bool(Box<Bits>),
    /// Days since 1970-01-01.
    Date(Vec<i32>),
    /// Boxed, as text is.
    DateTime(Box<Moments>),
}

/// A chunk's yes/no values: bit `i % 64` of word `i / 64` is row `i`'s (clear for an empty row).
#[derive(Clone, Debug)]
struct Bits {
    words: Vec<u64>,
    len: usize,
}

impl Bits {
    fn get(&self, i: usize) -> Option<bool> {
        (i < self.len).then(|| self.words.get(i / 64).is_some_and(|w| (w >> (i % 64)) & 1 == 1))
    }

    fn put(&mut self, i: usize, on: bool) {
        if let Some(word) = self.words.get_mut(i / 64) {
            if on {
                *word |= 1 << (i % 64);
            } else {
                *word &= !(1 << (i % 64));
            }
        }
    }
}

/// A chunk's date-times: each row's microseconds as [`crate::DateTime::micros`] gives them (0 for
/// an empty row), and their offsets from UTC.
#[derive(Clone, Debug)]
struct Moments {
    micros: Vec<i64>,
    zones: Zones,
}

/// Where a chunk of date-times keeps their offsets: once, when every row that is set has the same
/// one (or none), else a row at a time, [`NO_ZONE`] for a row without one.
#[derive(Clone, Debug)]
enum Zones {
    Same(Option<i16>),
    Each(Vec<i16>),
}

/// The offset a row of [`Zones::Each`] has when it has no zone: outside what any offset can be
/// (±18 hours in minutes).
const NO_ZONE: i16 = i16::MIN;

impl Moments {
    fn get(&self, i: usize) -> Option<crate::DateTime> {
        let micros = *self.micros.get(i)?;
        let zone = match &self.zones {
            Zones::Same(zone) => *zone,
            Zones::Each(each) => Some(*each.get(i)?).filter(|&z| z != NO_ZONE),
        };
        Some(crate::DateTime::from_stored(micros, zone))
    }

    /// Writes `at` into row `i`: false, writing nothing, when the chunk keeps one offset for all
    /// its rows and `at` has another.
    fn put(&mut self, i: usize, at: crate::DateTime) -> bool {
        match &mut self.zones {
            Zones::Same(zone) if *zone != at.offset() => return false,
            Zones::Same(_) => {}
            Zones::Each(each) => {
                if let Some(slot) = each.get_mut(i) {
                    *slot = at.offset().unwrap_or(NO_ZONE);
                }
            }
        }
        if let Some(slot) = self.micros.get_mut(i) {
            *slot = at.micros();
        }
        true
    }
}

/// Every row's text one after another, and where each row's text ends in it: row `i` is
/// `text[ends[i - 1]..ends[i]]` (from 0 for the first). An empty row's text is empty.
#[derive(Clone, Debug)]
struct Packed {
    text: String,
    ends: Vec<u32>,
}

impl Packed {
    /// Row `i`'s text, whether or not its bit is set: a Null written over a row leaves it here.
    fn row(&self, i: usize) -> Option<&str> {
        let end = *self.ends.get(i)? as usize;
        let start = i.checked_sub(1).and_then(|j| self.ends.get(j)).map_or(0, |&s| s as usize);
        Some(self.text.get(start..end).unwrap_or_default())
    }
}

/// What type a chunk's values all have, if they have one ([`chunk_kind`]).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Int,
    Float,
    /// Text, with how many bytes all of it takes.
    Text(usize),
    Bool,
    Date,
    /// Date-times, with the offset every one has (`Some`) or `None` when they differ.
    DateTime(Option<Option<i16>>),
}

/// A column chunk kept typed ([`Nums`]), with a bit per row saying which rows are set; no bits
/// when every row is (512 bytes for a full part when some aren't). An empty row holds 0, no, or no
/// text.
#[derive(Clone, Debug)]
struct Typed {
    nums: Nums,
    /// Bit `i % 64` of word `i / 64` is set when row `i` holds a value; empty when all do.
    set: Vec<u64>,
}

/// Which type a chunk's values all have, if every value that isn't Null has the same one (and one
/// does): integers, floats, text, yes/no, dates or date-times (a date among date-times is another
/// type), the text no more than the `u32` ends can place (4 GiB, past which the chunk keeps its
/// values); and whether any is Null.
fn chunk_kind(values: &[Value]) -> Option<(Kind, bool)> {
    let (mut kind, mut nulls) = (None, false);
    for v in values {
        let this = match v {
            Value::Int(_) => Kind::Int,
            Value::Float(_) => Kind::Float,
            Value::Text(s) => Kind::Text(s.len()),
            Value::Bool(_) => Kind::Bool,
            Value::Date(_) => Kind::Date,
            Value::DateTime(at) => Kind::DateTime(Some(at.offset())),
            Value::Null => {
                nulls = true;
                continue;
            }
        };
        kind = Some(match (kind, this) {
            (None, k) => k,
            (Some(Kind::Text(a)), Kind::Text(b)) => {
                let all = a.saturating_add(b);
                if u32::try_from(all).is_err() {
                    return None;
                }
                Kind::Text(all)
            }
            (Some(Kind::DateTime(a)), Kind::DateTime(b)) => Kind::DateTime(if a == b { a } else { None }),
            (Some(k), t) if k == t => k,
            _ => return None,
        });
    }
    if let Some(Kind::Text(all)) = kind
        && u32::try_from(all).is_err()
    {
        return None;
    }
    kind.map(|k| (k, nulls))
}

impl Typed {
    /// What a chunk of `len` rows keeps typed: its numbers, or its text and ends, and, with an
    /// empty row, its bits.
    fn bytes_for(len: usize, kind: Kind, nulls: bool) -> usize {
        let values = match kind {
            Kind::Int | Kind::Float => len.saturating_mul(size_of::<i64>()),
            Kind::Text(text) => size_of::<Packed>().saturating_add(text).saturating_add(len.saturating_mul(size_of::<u32>())),
            Kind::Bool => size_of::<Bits>().saturating_add(len.div_ceil(64).saturating_mul(size_of::<u64>())),
            Kind::Date => len.saturating_mul(size_of::<i32>()),
            Kind::DateTime(zone) => size_of::<Moments>()
                .saturating_add(len.saturating_mul(size_of::<i64>()))
                .saturating_add(if zone.is_some() { 0 } else { len.saturating_mul(size_of::<i16>()) }),
        };
        values.saturating_add(if nulls { len.div_ceil(64).saturating_mul(size_of::<u64>()) } else { 0 })
    }

    /// What typing a chunk of `len` rows allocates while its values are still held: the numbers,
    /// or the text and its ends, and, with an empty row, the bits, each its own allocation.
    fn scratch_for(len: usize, kind: Kind, nulls: bool) -> usize {
        let values = match kind {
            Kind::Int | Kind::Float => allocation_block(len.saturating_mul(size_of::<i64>())),
            Kind::Text(text) => allocation_block(size_of::<Packed>())
                .saturating_add(allocation_block(text))
                .saturating_add(allocation_block(len.saturating_mul(size_of::<u32>()))),
            Kind::Bool => allocation_block(size_of::<Bits>()).saturating_add(Self::bits_scratch(len)),
            Kind::Date => allocation_block(len.saturating_mul(size_of::<i32>())),
            Kind::DateTime(zone) => allocation_block(size_of::<Moments>())
                .saturating_add(allocation_block(len.saturating_mul(size_of::<i64>())))
                .saturating_add(if zone.is_some() { 0 } else { allocation_block(len.saturating_mul(size_of::<i16>())) }),
        };
        values.saturating_add(if nulls { Self::bits_scratch(len) } else { 0 })
    }

    /// The bits of a chunk of `len` rows, as allocated.
    fn bits_scratch(len: usize) -> usize {
        allocation_block(len.div_ceil(64).saturating_mul(size_of::<u64>()))
    }

    /// `values` typed ([`Nums`]), if [`chunk_kind`] found them all of one type: `None` when the
    /// buffers can't be had, and the caller keeps the values.
    fn of(values: &[Value], kind: Kind, nulls: bool) -> Option<Typed> {
        let len = values.len();
        let mut set = Vec::new();
        if nulls {
            set = reserved(len.div_ceil(64)).ok()?;
            set.resize(len.div_ceil(64), 0u64);
            for (i, v) in values.iter().enumerate() {
                if !v.is_null()
                    && let Some(word) = set.get_mut(i / 64)
                {
                    *word |= 1 << (i % 64);
                }
            }
        }
        let nums = match kind {
            Kind::Int => {
                let mut out = reserved::<i64>(len).ok()?;
                out.extend(values.iter().map(|v| if let Value::Int(n) = v { *n } else { 0 }));
                Nums::Int(out)
            }
            Kind::Float => {
                let mut out = reserved::<f64>(len).ok()?;
                out.extend(values.iter().map(|v| if let Value::Float(f) = v { *f } else { 0.0 }));
                Nums::Float(out)
            }
            Kind::Text(bytes) => {
                let mut text = String::new();
                text.try_reserve_exact(bytes).ok()?;
                let mut ends = reserved::<u32>(len).ok()?;
                for v in values {
                    if let Value::Text(s) = v {
                        text.push_str(s);
                    }
                    ends.push(u32::try_from(text.len()).ok()?);
                }
                Nums::Text(Box::new(Packed { text, ends }))
            }
            Kind::Bool => {
                let mut words = reserved::<u64>(len.div_ceil(64)).ok()?;
                words.resize(len.div_ceil(64), 0);
                let mut bits = Bits { words, len };
                for (i, v) in values.iter().enumerate() {
                    if let Value::Bool(true) = v {
                        bits.put(i, true);
                    }
                }
                Nums::Bool(Box::new(bits))
            }
            Kind::Date => {
                let mut out = reserved::<i32>(len).ok()?;
                out.extend(values.iter().map(|v| if let Value::Date(d) = v { d.days() } else { 0 }));
                Nums::Date(out)
            }
            Kind::DateTime(zone) => {
                let mut micros = reserved::<i64>(len).ok()?;
                micros.extend(values.iter().map(|v| if let Value::DateTime(at) = v { at.micros() } else { 0 }));
                let zones = match zone {
                    Some(zone) => Zones::Same(zone),
                    None => {
                        let mut each = reserved::<i16>(len).ok()?;
                        each.extend(values.iter().map(|v| match v {
                            Value::DateTime(at) => at.offset().unwrap_or(NO_ZONE),
                            _ => NO_ZONE,
                        }));
                        Zones::Each(each)
                    }
                };
                Nums::DateTime(Box::new(Moments { micros, zones }))
            }
        };
        Some(Typed { nums, set })
    }

    #[inline]
    fn len(&self) -> usize {
        match &self.nums {
            Nums::Int(v) => v.len(),
            Nums::Float(v) => v.len(),
            Nums::Text(p) => p.ends.len(),
            Nums::Bool(b) => b.len,
            Nums::Date(v) => v.len(),
            Nums::DateTime(m) => m.micros.len(),
        }
    }

    #[inline]
    fn is_set(&self, i: usize) -> bool {
        self.set.is_empty() || self.set.get(i / 64).is_some_and(|w| (w >> (i % 64)) & 1 == 1)
    }

    #[inline]
    fn value(&self, i: usize) -> Option<ValueRef<'_>> {
        let v = match &self.nums {
            Nums::Int(v) => ValueRef::Int(*v.get(i)?),
            Nums::Float(v) => ValueRef::Float(*v.get(i)?),
            Nums::Text(p) => ValueRef::Text(p.row(i)?),
            Nums::Bool(b) => ValueRef::Bool(b.get(i)?),
            Nums::Date(v) => ValueRef::Date(crate::Date::from_stored(*v.get(i)?)),
            Nums::DateTime(m) => ValueRef::DateTime(m.get(i)?),
        };
        Some(if self.is_set(i) { v } else { ValueRef::Null })
    }

    fn get(&self, i: usize) -> Option<Value> {
        self.value(i).map(ValueRef::to_value)
    }

    /// What row `i` keeps: its number, date or date-time (and offset, kept a row at a time), or
    /// its text and end, and on the first row the box that holds a boxed kind; yes/no values and
    /// the chunk's bits (when it has an empty row) a word at a time on every 64th row. A Null
    /// row's text counts: it stays in the buffer until the chunk is next packed.
    fn kept_bytes(&self, i: usize) -> usize {
        let word = if i.is_multiple_of(64) { size_of::<u64>() } else { 0 };
        let bits = if self.set.is_empty() { 0 } else { word };
        let value = match &self.nums {
            Nums::Int(_) | Nums::Float(_) => size_of::<i64>(),
            Nums::Text(p) => size_of::<u32>().saturating_add(p.row(i).map_or(0, str::len)),
            Nums::Bool(_) => word,
            Nums::Date(_) => size_of::<i32>(),
            Nums::DateTime(m) => size_of::<i64>().saturating_add(if let Zones::Each(_) = m.zones { size_of::<i16>() } else { 0 }),
        };
        let boxed = match &self.nums {
            _ if i != 0 => 0,
            Nums::Text(_) => size_of::<Packed>(),
            Nums::Bool(_) => size_of::<Bits>(),
            Nums::DateTime(_) => size_of::<Moments>(),
            Nums::Int(_) | Nums::Float(_) | Nums::Date(_) => 0,
        };
        value.saturating_add(bits).saturating_add(boxed)
    }

    /// Sets row `i` to `value` when it is Null or a value of this chunk's type (in packed text,
    /// the text the row already holds; in date-times with one offset for the chunk, a date-time
    /// with that offset), returning the value it replaced; gives `value` back when it is anything
    /// else, for the caller to promote the chunk to values. Packed text is never rewritten: a
    /// write of other text would move every row after it, so the chunk is kept as values instead,
    /// and a Null only clears the row's bit, leaving its old text unread until the chunk is next
    /// packed.
    fn set(&mut self, i: usize, value: Value) -> Result<Option<Value>, Value> {
        match (&self.nums, &value) {
            (Nums::Text(_), Value::Null) => {}
            (Nums::Text(_), Value::Text(s)) if self.value(i) == Some(ValueRef::Text(s)) => return Ok(Some(value)),
            (Nums::Text(_), _) => return Err(value),
            (Nums::DateTime(m), Value::DateTime(at)) if matches!(m.zones, Zones::Same(zone) if zone != at.offset()) => {
                return Err(value);
            }
            _ => {}
        }
        let Some(old) = self.get(i) else { return Ok(None) };
        match (&mut self.nums, &value) {
            (Nums::Int(v), Value::Int(n)) => {
                if let Some(slot) = v.get_mut(i) {
                    *slot = *n;
                }
            }
            (Nums::Float(v), Value::Float(f)) => {
                if let Some(slot) = v.get_mut(i) {
                    *slot = *f;
                }
            }
            (Nums::Int(v), Value::Null) => {
                if let Some(slot) = v.get_mut(i) {
                    *slot = 0;
                }
            }
            (Nums::Float(v), Value::Null) => {
                if let Some(slot) = v.get_mut(i) {
                    *slot = 0.0;
                }
            }
            (Nums::Text(_), Value::Null) => {}
            (Nums::Bool(b), Value::Bool(on)) => b.put(i, *on),
            (Nums::Bool(b), Value::Null) => b.put(i, false),
            (Nums::Date(v), Value::Date(d)) => {
                if let Some(slot) = v.get_mut(i) {
                    *slot = d.days();
                }
            }
            (Nums::Date(v), Value::Null) => {
                if let Some(slot) = v.get_mut(i) {
                    *slot = 0;
                }
            }
            // The offset was checked above, so the write can't be refused.
            (Nums::DateTime(m), Value::DateTime(at)) => {
                m.put(i, *at);
            }
            // The row's offset stays: an empty row's isn't read.
            (Nums::DateTime(m), Value::Null) => {
                if let Some(slot) = m.micros.get_mut(i) {
                    *slot = 0;
                }
            }
            _ => return Err(value),
        }
        if value.is_null() {
            if self.set.is_empty() {
                let words = self.len().div_ceil(64);
                crate::rows_copy::allocate(Self::bits_scratch(self.len()));
                let Ok(mut all) = reserved::<u64>(words) else {
                    // Undo the number written: the caller promotes the chunk instead.
                    self.restore(i, &old);
                    return Err(value);
                };
                all.resize(words, u64::MAX);
                self.set = all;
            }
            if let Some(word) = self.set.get_mut(i / 64) {
                *word &= !(1 << (i % 64));
            }
        } else if let Some(word) = self.set.get_mut(i / 64) {
            *word |= 1 << (i % 64);
        }
        Ok(Some(old))
    }

    /// Puts `old` back in row `i`'s slot.
    fn restore(&mut self, i: usize, old: &Value) {
        match (&mut self.nums, old) {
            (Nums::Int(v), Value::Int(n)) => {
                if let Some(slot) = v.get_mut(i) {
                    *slot = *n;
                }
            }
            (Nums::Float(v), Value::Float(f)) => {
                if let Some(slot) = v.get_mut(i) {
                    *slot = *f;
                }
            }
            (Nums::Bool(b), Value::Bool(on)) => b.put(i, *on),
            (Nums::Date(v), Value::Date(d)) => {
                if let Some(slot) = v.get_mut(i) {
                    *slot = d.days();
                }
            }
            (Nums::DateTime(m), Value::DateTime(at)) => {
                m.put(i, *at);
            }
            _ => {}
        }
    }

    /// The rows as values, with room for `additional` more.
    fn try_to_vec(&self, additional: usize) -> Result<Vec<Value>, TryReserveError> {
        let len = self.len();
        let mut out = reserved(len.saturating_add(additional))?;
        for i in 0..len {
            out.push(match self.value(i) {
                Some(ValueRef::Text(s)) => {
                    let mut copy = String::new();
                    copy.try_reserve_exact(s.len())?;
                    copy.push_str(s);
                    Value::Text(copy)
                }
                v => v.map_or(Value::Null, ValueRef::to_value),
            });
        }
        Ok(out)
    }

    fn to_vec(&self) -> Vec<Value> {
        (0..self.len()).map(|i| self.get(i).unwrap_or(Value::Null)).collect()
    }

    /// What decoding the chunk allocates for its text, besides the buffer of values: a copy of
    /// each set row's text; nothing for numbers.
    fn heap_payload_bytes(&self, block: &impl Fn(usize) -> usize) -> usize {
        if !matches!(self.nums, Nums::Text(_)) {
            return 0;
        }
        (0..self.len()).fold(0usize, |n, i| match self.value(i) {
            Some(ValueRef::Text(s)) => n.saturating_add(block(s.len())),
            _ => n,
        })
    }

    fn bytes(&self) -> usize {
        self.measured(&|bytes| bytes)
    }

    fn measured(&self, block: &impl Fn(usize) -> usize) -> usize {
        let values = match &self.nums {
            Nums::Int(v) => block(vec_bytes(v)),
            Nums::Float(v) => block(vec_bytes(v)),
            Nums::Text(p) => block(size_of::<Packed>()).saturating_add(block(p.text.capacity())).saturating_add(block(vec_bytes(&p.ends))),
            Nums::Bool(b) => block(size_of::<Bits>()).saturating_add(block(vec_bytes(&b.words))),
            Nums::Date(v) => block(vec_bytes(v)),
            Nums::DateTime(m) => block(size_of::<Moments>()).saturating_add(block(vec_bytes(&m.micros))).saturating_add(match &m.zones {
                Zones::Same(_) => 0,
                Zones::Each(each) => block(vec_bytes(each)),
            }),
        };
        values.saturating_add(block(vec_bytes(&self.set)))
    }
}

/// One column of a [`Part`]: either a dense `Vec<Value>`, or dictionary-encoded against a small
/// table of distinct values (`u8` for ≤256 distinct values, `u16` for ≤1024) when that saves
/// memory, or typed ([`Typed`]) when every value has one type or is Null.
/// Read by index as a [`ValueRef`] ([`Col::value`]), so callers outside `columns` see no API
/// change. A column is encoded only where a part is built or read whole, and keeps its encoding
/// through `Col::set` (a typed chunk until a value of another type is written to it, which
/// stores that chunk as values); an edit that adds, removes or moves rows decodes it first
/// (`make_dense_mut`).
#[doc(hidden)]
#[derive(Clone, Debug)]
pub struct Col {
    dense: Vec<Value>,
    dict: Option<Box<Dict>>,
    /// Set only when `dict` is `None` and `dense` is empty.
    typed: Option<Typed>,
}

impl Col {
    pub(crate) fn dense(values: Vec<Value>) -> Col {
        Col { dense: values, dict: None, typed: None }
    }

    /// `values` typed ([`Typed`]) when they all have one type or are Null and their buffers fit in
    /// `scratch` bytes (if given), else as they are: what a part built from a batch keeps, with no
    /// encoder scratch beyond the typed buffers.
    pub(crate) fn typed_or_dense(values: Vec<Value>, scratch: Option<usize>) -> Col {
        if values.len() >= DICT_MIN_ROWS
            && let Some((kind, nulls)) = chunk_kind(&values)
            && scratch.is_none_or(|limit| Typed::scratch_for(values.len(), kind, nulls) <= limit)
            && let Some(typed) = Typed::of(&values, kind, nulls)
        {
            return Col { dense: Vec::new(), dict: None, typed: Some(typed) };
        }
        Col::dense(values)
    }

    pub(crate) fn from_values(values: Vec<Value>) -> Col {
        Self::try_from_values(values, None)
    }

    /// Stores `values` in the smallest of three ways that fits `budget` scratch bytes (if given):
    /// dictionary-encoded, typed ([`Typed`]) when they all have one type or are Null, or as they
    /// are. Falls back cleanly to the values on high cardinality,
    /// allocation failure, or a tight budget.
    pub(crate) fn try_from_values(values: Vec<Value>, budget: Option<usize>) -> Col {
        let len = values.len();
        if len < DICT_MIN_ROWS {
            return Col::dense(values);
        }
        let kind = chunk_kind(&values).filter(|&(kind, nulls)| budget.is_none_or(|limit| Typed::scratch_for(len, kind, nulls) <= limit));
        let typed_bytes = kind.map(|(kind, nulls)| Typed::bytes_for(len, kind, nulls));
        let values = match Self::try_dict(values, budget, typed_bytes) {
            Ok(col) => return col,
            Err(values) => values,
        };
        if let Some((kind, nulls)) = kind
            && let Some(typed) = Typed::of(&values, kind, nulls)
        {
            return Col { dense: Vec::new(), dict: None, typed: Some(typed) };
        }
        Col::dense(values)
    }

    /// Dictionary-encodes `values` when that keeps less than storing them as they are, and less
    /// than `typed` bytes when given; gives them back otherwise.
    fn try_dict(mut values: Vec<Value>, budget: Option<usize>, typed: Option<usize>) -> Result<Col, Vec<Value>> {
        let len = values.len();
        // Upper bound on transient encoder scratch (raw_idx + first_at + hash table + idx). The hash
        // table counts twice: while it grows, the old table and the new one are both alive.
        let scratch = dict_scratch(len);
        if let Some(limit) = budget
            && scratch > limit
        {
            return Err(values);
        }
        let Ok(mut raw_idx) = reserved::<u16>(len) else {
            return Err(values);
        };
        // A fast hash: SipHash took about a twelfth of a whole GeoPackage read's time. The seed is
        // still random for each process, and the table holds at most `DICT16_MAX` values.
        let mut map: std::collections::HashMap<ValueKey<'_>, u16, foldhash::fast::RandomState> = Default::default();
        let mut first_at: Vec<usize> = Vec::new();
        for (row, v) in values.iter().enumerate() {
            let key = ValueKey::of(v);
            if let Some(&code) = map.get(&key) {
                raw_idx.push(code);
            } else {
                let code = first_at.len();
                if code >= DICT16_MAX {
                    return Err(values);
                }
                let Ok(code16) = u16::try_from(code) else {
                    return Err(values);
                };
                // Kept typed, the values take `typed` bytes: past this many distinct values a
                // dictionary can't take less, whatever the rest of the column holds.
                if let Some(typed) = typed {
                    let idx = if code < DICT8_MAX { len } else { len.saturating_mul(size_of::<u16>()) };
                    let least = (code + 1).saturating_mul(size_of::<Value>() + size_of::<u16>()).saturating_add(idx);
                    if least >= typed {
                        return Err(values);
                    }
                }
                if map.try_reserve(1).is_err() || first_at.try_reserve(1).is_err() {
                    return Err(values);
                }
                map.insert(key, code16);
                first_at.push(row);
                raw_idx.push(code16);
            }
        }
        drop(map);
        let distinct = first_at.len();
        let dense_bytes = values_bytes(&values);
        let dict_bytes: usize =
            first_at.iter().filter_map(|&row| values.get(row)).fold(distinct.saturating_mul(size_of::<Value>()), |n, v| {
                n.saturating_add(match v {
                    Value::Text(s) => s.capacity(),
                    _ => 0,
                })
            });
        let idx_bytes = if distinct <= DICT8_MAX { len } else { len.saturating_mul(size_of::<u16>()) };
        // Everything the encoded column keeps: its dictionary, indices, counts and the boxed `Dict`.
        let counts_bytes = distinct.saturating_mul(size_of::<u16>());
        let beat = typed.map_or(dense_bytes, |typed| typed.min(dense_bytes));
        if dict_bytes.saturating_add(idx_bytes).saturating_add(counts_bytes).saturating_add(size_of::<Dict>()) >= beat {
            return Err(values);
        }
        let Ok(mut dict) = reserved::<Value>(distinct) else {
            return Err(values);
        };
        let Ok(mut counts) = reserved::<u16>(distinct) else {
            return Err(values);
        };
        counts.resize(distinct, 0);
        for &c in &raw_idx {
            if let Some(cnt) = counts.get_mut(usize::from(c)) {
                *cnt = cnt.saturating_add(1);
            }
        }
        if distinct <= DICT8_MAX {
            let Ok(mut idx) = reserved::<u8>(len) else {
                return Err(values);
            };
            for row in first_at {
                if let Some(cell) = values.get_mut(row) {
                    dict.push(std::mem::take(cell));
                }
            }
            idx.extend(raw_idx.into_iter().map(|c| c as u8));
            Ok(Col { dense: Vec::new(), dict: Some(Box::new(Dict::U8 { dict, counts, idx })), typed: None })
        } else {
            for row in first_at {
                if let Some(cell) = values.get_mut(row) {
                    dict.push(std::mem::take(cell));
                }
            }
            Ok(Col { dense: Vec::new(), dict: Some(Box::new(Dict::U16 { dict, counts, idx: raw_idx })), typed: None })
        }
    }

    pub(crate) fn try_empty(n: usize) -> Result<Col, TryReserveError> {
        Ok(Col::dense(reserved(n)?))
    }

    /// Whether the column is kept other than as values (dictionary-encoded, typed or packed), so an
    /// edit that adds, removes or moves rows decodes it first.
    pub(crate) fn is_encoded(&self) -> bool {
        self.dict.is_some() || self.typed.is_some()
    }

    #[cfg(test)]
    pub(crate) fn is_typed(&self) -> bool {
        self.typed.is_some()
    }

    #[inline]
    pub(crate) fn len(&self) -> usize {
        if let Some(t) = &self.typed {
            return t.len();
        }
        match &self.dict {
            None => self.dense.len(),
            Some(d) => d.len(),
        }
    }

    /// Free dense capacity for appending without reallocating; 0 for an encoded column, so a
    /// reservation decodes it first.
    pub(crate) fn capacity(&self) -> usize {
        if self.is_encoded() { 0 } else { self.dense.capacity() }
    }

    /// Row `i`'s value, read where it is kept.
    #[inline]
    pub(crate) fn value(&self, i: usize) -> Option<ValueRef<'_>> {
        if let Some(t) = &self.typed {
            return t.value(i);
        }
        match self.dict.as_deref() {
            None => self.dense.get(i).map(Value::view),
            Some(Dict::U8 { dict, idx, .. }) => idx.get(i).and_then(|&c| dict.get(usize::from(c))).map(Value::view),
            Some(Dict::U16 { dict, idx, .. }) => idx.get(i).and_then(|&c| dict.get(usize::from(c))).map(Value::view),
        }
    }

    /// Row `i`'s value as a [`Value`]: borrowed where the column keeps values, made for a typed
    /// chunk (nothing allocated for a number or Null, a copy of packed text).
    #[inline]
    pub(crate) fn stored(&self, i: usize) -> Option<Cow<'_, Value>> {
        if let Some(t) = &self.typed {
            return t.get(i).map(Cow::Owned);
        }
        match self.dict.as_deref() {
            None => self.dense.get(i).map(Cow::Borrowed),
            Some(Dict::U8 { dict, idx, .. }) => idx.get(i).and_then(|&c| dict.get(usize::from(c))).map(Cow::Borrowed),
            Some(Dict::U16 { dict, idx, .. }) => idx.get(i).and_then(|&c| dict.get(usize::from(c))).map(Cow::Borrowed),
        }
    }

    /// What row `i` keeps: its number, or its packed text and end, in a typed chunk, and the
    /// chunk's bits a word at a time on every 64th row when it has an empty row; else its
    /// [`Value`] and the value's text (counted whole where a dictionary shares it).
    pub(crate) fn kept_bytes(&self, i: usize) -> usize {
        if let Some(t) = &self.typed {
            return t.kept_bytes(i);
        }
        self.stored(i).map_or(0, |v| {
            size_of::<Value>().saturating_add(match &*v {
                Value::Text(s) => s.capacity(),
                _ => 0,
            })
        })
    }

    /// What a copy of row `i`'s value allocates for its text, measured where it is kept.
    pub(crate) fn heap_bytes_at(&self, i: usize, block: &impl Fn(usize) -> usize) -> usize {
        match self.value(i) {
            Some(ValueRef::Text(s)) if self.typed.is_some() => block(s.len()),
            _ => self.stored(i).map_or(0, |v| v.heap_bytes(block)),
        }
    }

    /// A copy of row `i`'s value.
    pub(crate) fn cloned(&self, i: usize) -> Option<Value> {
        self.stored(i).map(Cow::into_owned)
    }

    /// [`Col::cloned`], copying text fallibly, whether the column keeps it as a value, in its
    /// dictionary or packed.
    pub(crate) fn try_cloned(&self, i: usize) -> Result<Option<Value>, TryReserveError> {
        self.value(i).map(ValueRef::try_to_value).transpose()
    }

    /// The `Value` row `i` is kept as, for tests of chunks kept as values.
    #[cfg(test)]
    pub(crate) fn get(&self, i: usize) -> Option<&Value> {
        assert!(self.typed.is_none(), "a typed chunk keeps numbers, not values");
        match self.stored(i)? {
            Cow::Borrowed(v) => Some(v),
            Cow::Owned(_) => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn first(&self) -> Option<&Value> {
        self.get(0)
    }

    #[cfg(test)]
    pub(crate) fn as_ptr(&self) -> *const Value {
        if let Some(t) = &self.typed {
            return match &t.nums {
                Nums::Int(v) => v.as_ptr().cast(),
                Nums::Float(v) => v.as_ptr().cast(),
                Nums::Text(p) => p.text.as_ptr().cast(),
                Nums::Bool(b) => b.words.as_ptr().cast(),
                Nums::Date(v) => v.as_ptr().cast(),
                Nums::DateTime(m) => m.micros.as_ptr().cast(),
            };
        }
        match self.dict.as_deref() {
            None => self.dense.as_ptr(),
            Some(Dict::U8 { dict, .. } | Dict::U16 { dict, .. }) => dict.as_ptr(),
        }
    }

    #[cfg(test)]
    pub(crate) fn to_vec(&self) -> Vec<Value> {
        (0..self.len()).filter_map(|i| self.cloned(i)).collect()
    }

    pub(crate) fn make_dense(&mut self) -> &mut Vec<Value> {
        if let Some(t) = self.typed.take() {
            self.dense = t.to_vec();
        }
        if let Some(d) = self.dict.take() {
            self.dense = d.into_vec();
        }
        &mut self.dense
    }

    pub(crate) fn try_make_dense(&mut self, additional: usize) -> Result<&mut Vec<Value>, TryReserveError> {
        if let Some(t) = &self.typed {
            let dense = t.try_to_vec(additional)?;
            self.typed = None;
            self.dense = dense;
        } else if let Some(d) = &self.dict {
            let dense = d.try_to_vec(additional)?;
            self.dict = None;
            self.dense = dense;
        } else {
            self.dense.try_reserve_exact(additional)?;
        }
        Ok(&mut self.dense)
    }

    pub(crate) fn into_vec(self) -> Vec<Value> {
        if let Some(t) = self.typed {
            return t.to_vec();
        }
        match self.dict {
            None => self.dense,
            Some(d) => d.into_vec(),
        }
    }

    pub(crate) fn set(&mut self, i: usize, value: Value) -> Option<Value> {
        if i >= self.len() {
            return None;
        }
        if let Some(t) = &mut self.typed {
            return match t.set(i, value) {
                Ok(old) => old,
                // A value of another type: this chunk alone is kept as values from now on, at most
                // `PART` rows, the footprint `main` holds for every part.
                Err(value) => {
                    crate::rows_copy::allocate(self.decoded_bytes());
                    self.make_dense().get_mut(i).map(|cell| std::mem::replace(cell, value))
                }
            };
        }
        match self.dict.as_deref_mut() {
            None => self.dense.get_mut(i).map(|cell| std::mem::replace(cell, value)),
            Some(Dict::U8 { dict, counts, idx }) => {
                let old_code = *idx.get(i)?;
                let old_pos = usize::from(old_code);
                let sole_ref = counts.get(old_pos).copied().unwrap_or(0) <= 1;
                let key = ValueKey::of(&value);
                if let Some(pos) =
                    dict.iter().enumerate().position(|(p, d)| counts.get(p).copied().unwrap_or(0) > 0 && ValueKey::of(d) == key)
                    && let Ok(code) = u8::try_from(pos)
                {
                    if code == old_code {
                        return dict.get(old_pos).cloned();
                    }
                    if let Some(slot) = idx.get_mut(i) {
                        *slot = code;
                    }
                    if let Some(c) = counts.get_mut(pos) {
                        *c = c.saturating_add(1);
                    }
                    if let Some(c) = counts.get_mut(old_pos) {
                        *c = c.saturating_sub(1);
                    }
                    return if sole_ref { dict.get_mut(old_pos).map(std::mem::take) } else { dict.get(old_pos).cloned() };
                }
                if sole_ref {
                    return dict.get_mut(old_pos).map(|cell| std::mem::replace(cell, value));
                }
                // Reuse a dead dictionary slot (count == 0) before growing or promoting.
                if let Some(free) = counts.iter().position(|&c| c == 0)
                    && let Ok(code) = u8::try_from(free)
                {
                    let old = dict.get(old_pos).cloned()?;
                    if let Some(slot) = dict.get_mut(free) {
                        *slot = value;
                    }
                    if let Some(c) = counts.get_mut(free) {
                        *c = 1;
                    }
                    if let Some(c) = counts.get_mut(old_pos) {
                        *c = c.saturating_sub(1);
                    }
                    if let Some(slot) = idx.get_mut(i) {
                        *slot = code;
                    }
                    return Some(old);
                }
                if dict.len() < DICT8_MAX
                    && let Ok(code) = u8::try_from(dict.len())
                {
                    let old = dict.get(old_pos).cloned()?;
                    dict.push(value);
                    counts.push(1);
                    if let Some(c) = counts.get_mut(old_pos) {
                        *c = c.saturating_sub(1);
                    }
                    if let Some(slot) = idx.get_mut(i) {
                        *slot = code;
                    }
                    return Some(old);
                }
                // Full at one byte: widen the indices to two, keeping the dictionary, rather than
                // expanding every row.
                if let Ok(mut wide) = reserved::<u16>(idx.len()) {
                    wide.extend(idx.iter().map(|&c| u16::from(c)));
                    let (dict, counts) = (std::mem::take(dict), std::mem::take(counts));
                    self.dict = Some(Box::new(Dict::U16 { dict, counts, idx: wide }));
                    return self.set(i, value);
                }
                self.make_dense().get_mut(i).map(|cell| std::mem::replace(cell, value))
            }
            Some(Dict::U16 { dict, counts, idx }) => {
                let old_code = *idx.get(i)?;
                let old_pos = usize::from(old_code);
                let sole_ref = counts.get(old_pos).copied().unwrap_or(0) <= 1;
                let key = ValueKey::of(&value);
                if let Some(pos) =
                    dict.iter().enumerate().position(|(p, d)| counts.get(p).copied().unwrap_or(0) > 0 && ValueKey::of(d) == key)
                    && let Ok(code) = u16::try_from(pos)
                {
                    if code == old_code {
                        return dict.get(old_pos).cloned();
                    }
                    if let Some(slot) = idx.get_mut(i) {
                        *slot = code;
                    }
                    if let Some(c) = counts.get_mut(pos) {
                        *c = c.saturating_add(1);
                    }
                    if let Some(c) = counts.get_mut(old_pos) {
                        *c = c.saturating_sub(1);
                    }
                    return if sole_ref { dict.get_mut(old_pos).map(std::mem::take) } else { dict.get(old_pos).cloned() };
                }
                if sole_ref {
                    return dict.get_mut(old_pos).map(|cell| std::mem::replace(cell, value));
                }
                if let Some(free) = counts.iter().position(|&c| c == 0)
                    && let Ok(code) = u16::try_from(free)
                {
                    let old = dict.get(old_pos).cloned()?;
                    if let Some(slot) = dict.get_mut(free) {
                        *slot = value;
                    }
                    if let Some(c) = counts.get_mut(free) {
                        *c = 1;
                    }
                    if let Some(c) = counts.get_mut(old_pos) {
                        *c = c.saturating_sub(1);
                    }
                    if let Some(slot) = idx.get_mut(i) {
                        *slot = code;
                    }
                    return Some(old);
                }
                if dict.len() < DICT16_MAX
                    && let Ok(code) = u16::try_from(dict.len())
                {
                    let old = dict.get(old_pos).cloned()?;
                    dict.push(value);
                    counts.push(1);
                    if let Some(c) = counts.get_mut(old_pos) {
                        *c = c.saturating_sub(1);
                    }
                    if let Some(slot) = idx.get_mut(i) {
                        *slot = code;
                    }
                    return Some(old);
                }
                // Past the dictionary's cap the part decodes to dense: at most `PART` rows, the
                // footprint `main` holds for every part.
                self.make_dense().get_mut(i).map(|cell| std::mem::replace(cell, value))
            }
        }
    }

    /// Encodes a finished dense part column, one a reader built or a tool's pushes filled, within
    /// `budget` scratch bytes when given (dictionary scratch is bounded by one part's rows).
    pub(crate) fn encode(&mut self, budget: Option<usize>) {
        if !self.is_encoded() && self.dense.len() >= DICT_MIN_ROWS {
            let values = std::mem::take(&mut self.dense);
            *self = Col::try_from_values(values, budget);
        }
    }

    pub(crate) fn bytes(&self) -> usize {
        if let Some(t) = &self.typed {
            return t.bytes();
        }
        match self.dict.as_deref() {
            None => values_bytes(&self.dense),
            Some(Dict::U8 { dict, counts, idx }) => {
                size_of::<Dict>().saturating_add(values_bytes(dict)).saturating_add(vec_bytes(counts)).saturating_add(vec_bytes(idx))
            }
            Some(Dict::U16 { dict, counts, idx }) => {
                size_of::<Dict>().saturating_add(values_bytes(dict)).saturating_add(vec_bytes(counts)).saturating_add(vec_bytes(idx))
            }
        }
    }

    pub(crate) fn measured(&self, block: &impl Fn(usize) -> usize) -> usize {
        if let Some(t) = &self.typed {
            return t.measured(block);
        }
        match self.dict.as_deref() {
            None => measured(&self.dense, block),
            Some(Dict::U8 { dict, counts, idx }) => block(size_of::<Dict>())
                .saturating_add(measured(dict, block))
                .saturating_add(block(vec_bytes(counts)))
                .saturating_add(block(vec_bytes(idx))),
            Some(Dict::U16 { dict, counts, idx }) => block(size_of::<Dict>())
                .saturating_add(measured(dict, block))
                .saturating_add(block(vec_bytes(counts)))
                .saturating_add(block(vec_bytes(idx))),
        }
    }

    /// What decoding the column allocates: a dense buffer of its rows and a copy of each value's text.
    pub(crate) fn decoded_bytes(&self) -> usize {
        column_buffer_bytes(self.len()).saturating_add(self.heap_payload_bytes(&allocation_block))
    }

    /// What an edit that adds, removes or moves rows allocates rebuilding a typed chunk as values
    /// ([`make_dense_mut`]: three times its numbers, or a value and a copy of each text for packed
    /// text), while the typed chunk stays for Undo; 0 for a chunk kept otherwise.
    pub(crate) fn rebuilt_bytes(&self) -> usize {
        if self.typed.is_some() { self.decoded_bytes() } else { 0 }
    }

    pub(crate) fn heap_payload_bytes(&self, block: &impl Fn(usize) -> usize) -> usize {
        if let Some(t) = &self.typed {
            return t.heap_payload_bytes(block);
        }
        match self.dict.as_deref() {
            None => self.dense.iter().fold(0usize, |n, cell| n.saturating_add(cell.heap_bytes(block))),
            Some(Dict::U8 { dict, idx, .. }) => {
                idx.iter().filter_map(|&c| dict.get(usize::from(c))).fold(0usize, |n, cell| n.saturating_add(cell.heap_bytes(block)))
            }
            Some(Dict::U16 { dict, idx, .. }) => {
                idx.iter().filter_map(|&c| dict.get(usize::from(c))).fold(0usize, |n, cell| n.saturating_add(cell.heap_bytes(block)))
            }
        }
    }
}

/// Up to [`PART`] consecutive rows.
#[derive(Clone, Debug)]
pub(crate) struct Part {
    pub(crate) ids: Arc<Vec<u64>>,
    /// Each row's geometry, with its heights and measures when it has them, kept flat.
    pub(crate) geoms: Arc<Shapes>,
    /// One per field, each as long as `ids`.
    pub(crate) cols: Vec<Arc<Col>>,
}

impl Part {
    pub(crate) fn len(&self) -> usize {
        self.ids.len()
    }

    /// Builds a part from rows, every one given `ncols` values (Null where a row has fewer).
    fn of_rows(rows: impl ExactSizeIterator<Item = Feature>, ncols: usize) -> Part {
        Part::of_entries(rows.map(Feature::into_shape_parts), ncols)
    }

    /// [`Part::of_rows`] of rows given as their id, stored geometry and values.
    fn of_entries(rows: impl ExactSizeIterator<Item = (u64, Option<Shape>, Vec<Value>)>, ncols: usize) -> Part {
        let n = rows.len();
        let mut ids = Vec::with_capacity(n);
        let mut geoms = Shapes::default();
        let mut cols: Vec<Vec<Value>> = (0..ncols).map(|_| Vec::with_capacity(n)).collect();
        for (id, shape, attrs) in rows {
            ids.push(id);
            geoms.push(shape);
            let mut values = attrs.into_iter();
            for col in &mut cols {
                col.push(values.next().unwrap_or(Value::Null));
            }
        }
        geoms.fit();
        let mut shared = Vec::with_capacity(cols.len());
        shared.extend(cols.into_iter().map(|c| Arc::new(Col::from_values(c))));
        Part { ids: Arc::new(ids), geoms: Arc::new(geoms), cols: shared }
    }

    fn of(ids: Vec<u64>, geoms: Shapes, cols: Vec<Vec<Value>>) -> Part {
        let mut shared = Vec::with_capacity(cols.len());
        shared.extend(cols.into_iter().map(|c| Arc::new(Col::dense(c))));
        Part { ids: Arc::new(ids), geoms: Arc::new(geoms), cols: shared }
    }

    /// An empty part with all its row buffers reserved.
    fn try_empty(n: usize, width: usize) -> Result<Self, TryReserveError> {
        let ids = reserved(n)?;
        let geoms = Shapes::try_with_capacity(n)?;
        let mut cols = reserved(width)?;
        for _ in 0..width {
            cols.push(Arc::new(Col::try_empty(n)?));
        }
        Ok(Part { ids: Arc::new(ids), geoms: Arc::new(geoms), cols })
    }

    /// Encodes the columns of a part a reader has finished or a tool's pushes filled
    /// ([`Table::push`]), within `budget` scratch bytes when given.
    fn encode_cols(&mut self, budget: Option<usize>) {
        for c in &mut self.cols {
            if let Some(col) = Arc::get_mut(c) {
                col.encode(budget);
            }
        }
    }

    /// [`Part::encode_cols`] for a reader that counted `held` bytes with the columns as values: what
    /// it holds after, the columns counted at what they keep. A column's values are freed as it is
    /// encoded, before the next is, so the part never holds more than its values did and the scratch
    /// of one column.
    fn encode_cols_counted(&mut self, budget: Option<usize>, held: usize) -> usize {
        let values = self.cols_measured();
        self.encode_cols(budget);
        held.saturating_sub(values).saturating_add(self.cols_measured())
    }

    /// What the columns hold, each allocation counted as the reader counts it.
    fn cols_measured(&self) -> usize {
        self.cols.iter().fold(0usize, |n, c| n.saturating_add(c.measured(&allocation_block)))
    }

    fn is_owned(&self) -> bool {
        Arc::strong_count(&self.ids) == 1 && Arc::strong_count(&self.geoms) == 1 && self.cols.iter().all(|c| Arc::strong_count(c) == 1)
    }

    fn capacity(&self) -> usize {
        self.cols.iter().map(|c| c.capacity()).fold(self.ids.capacity().min(self.geoms.capacity()), usize::min)
    }

    /// Reserves room to grow an owned part to `len` rows.
    fn try_grow(&mut self, len: usize) -> Result<(), TryReserveError> {
        let additional = len.saturating_sub(self.len());
        Arc::make_mut(&mut self.ids).try_reserve_exact(additional)?;
        Arc::make_mut(&mut self.geoms).try_reserve_exact(additional)?;
        for c in &mut self.cols {
            if c.is_encoded() {
                crate::rows_copy::allocate(c.decoded_bytes());
            }
            Arc::make_mut(c).try_make_dense(additional)?;
        }
        Ok(())
    }

    /// Fills this part from its right neighbor. For compaction we require exclusive access,
    /// including no weak handles that a reader could upgrade during the move.
    fn fill_from(&mut self, right: &mut Part) -> bool {
        let take = PART.saturating_sub(self.len()).min(right.len());
        if take == 0 || self.cols.len() != right.cols.len() || !self.can_move() || !right.can_move() {
            return false;
        }
        // Give repeated fills room to grow, while keeping capacity within one part.
        let len = self.len() + take;
        if self.capacity() < len && self.try_grow(len.max(grown_capacity(self.len()))).is_err() {
            return false;
        }
        // Moving rows is a structural edit: the right part's columns are decoded first, as the
        // left's were by `try_grow`, so the move is a plain `Vec<Value>` drain.
        for c in &mut right.cols {
            if c.is_encoded() {
                crate::rows_copy::allocate(c.decoded_bytes());
            }
            if Arc::make_mut(c).try_make_dense(0).is_err() {
                return false;
            }
        }
        // The geometry first, its allocations refused rather than made: a refusal moves nothing,
        // and leaves the compaction undone.
        if Arc::make_mut(&mut self.geoms).try_move_from(Arc::make_mut(&mut right.geoms), take).is_err() {
            return false;
        }
        move_prefix(&mut self.ids, &mut right.ids, take);
        for (left, right) in self.cols.iter_mut().zip(&mut right.cols) {
            Arc::make_mut(left).make_dense().extend(Arc::make_mut(right).make_dense().drain(..take));
        }
        true
    }

    fn can_move(&mut self) -> bool {
        let len = self.len();
        Arc::get_mut(&mut self.ids).is_some()
            && self.geoms.len() == len
            && Arc::get_mut(&mut self.geoms).is_some()
            && self.cols.iter_mut().all(|c| c.len() == len && Arc::get_mut(c).is_some())
    }

    /// Row `i` as a [`Feature`].
    pub(crate) fn feature(&self, i: usize) -> Option<Feature> {
        let (geometry, zm) = Shape::into_feature(self.geoms.shape(i));
        Some(Feature { id: *self.ids.get(i)?, geometry, attrs: self.cols.iter().map(|c| c.cloned(i).unwrap_or(Value::Null)).collect(), zm })
    }

    /// Keeps the selected rows, moving them out of buffers with no other owner. Their geometry is
    /// copied out of its buffers, or left in them where nothing else holds them and the copy's
    /// room is refused: `copy` is told what the selected rows' copy takes, before it is made, when
    /// another owner shares them.
    fn kept(self, keep: &[bool], count: usize, copy: &mut dyn FnMut(usize)) -> (Vec<u64>, Shapes, Vec<Vec<Value>>) {
        let geoms = match Arc::try_unwrap(self.geoms) {
            Ok(owned) => owned.into_kept(keep),
            Err(shared) => {
                copy(shared.kept_bytes(keep, &allocation_block));
                shared.kept(keep, count)
            }
        };
        (kept_values(self.ids, keep, count, copy), geoms, self.cols.into_iter().map(|col| kept_col(col, keep, count, copy)).collect())
    }

    /// Heap memory the part holds: its vectors (spare capacity included), text and geometry.
    fn bytes(&self) -> usize {
        let mut n = vec_bytes(&self.ids).saturating_add(self.geoms.heap_bytes(&|bytes| bytes));
        for c in &self.cols {
            n = n.saturating_add(c.bytes());
        }
        n
    }
}

/// Rows [`Table::subset`] copies out of parts it can't share, gathered into a part of their own.
struct Copied {
    ids: Vec<u64>,
    geoms: Shapes,
    cols: Vec<Vec<Value>>,
}

impl Copied {
    fn new(ncols: usize) -> Result<Copied, TryReserveError> {
        let mut cols = reserved(ncols)?;
        cols.extend((0..ncols).map(|_| Vec::new()));
        Ok(Copied { ids: Vec::new(), geoms: Shapes::default(), cols })
    }

    /// Room for `n` more rows, growing as a vector does.
    fn reserve(&mut self, n: usize) -> Result<(), TryReserveError> {
        self.ids.try_reserve(n)?;
        self.geoms.try_reserve_exact(n.max(self.ids.capacity().saturating_sub(self.geoms.len())))?;
        self.cols.iter_mut().try_for_each(|c| c.try_reserve(n))
    }

    /// Adds the rows gathered so far to `parts` as one part, its columns encoded where that saves memory.
    fn flush(&mut self, parts: &mut Vec<Part>) -> Result<(), TryReserveError> {
        if self.ids.is_empty() {
            return Ok(());
        }
        parts.try_reserve(1)?;
        let ids = fitted(std::mem::take(&mut self.ids))?;
        let mut geoms = std::mem::take(&mut self.geoms);
        geoms.try_fit()?;
        let mut cols = reserved(self.cols.len())?;
        for col in &mut self.cols {
            cols.push(Arc::new(Col::from_values(fitted(std::mem::take(col))?)));
        }
        parts.push(Part { ids: Arc::new(ids), geoms: Arc::new(geoms), cols });
        Ok(())
    }
}

/// `v` without its spare room: moved into a buffer of its own length, as `shrink_to_fit` does but
/// giving an error where that would end the program.
fn fitted<T>(mut v: Vec<T>) -> Result<Vec<T>, TryReserveError> {
    if v.capacity() == v.len() {
        return Ok(v);
    }
    let mut fit = reserved(v.len())?;
    fit.append(&mut v);
    Ok(fit)
}

fn column_buffer_bytes(len: usize) -> usize {
    allocation_block(len.saturating_mul(size_of::<Value>())).saturating_add(allocation_block(size_of::<Col>() + 2 * size_of::<usize>()))
}

/// `laid` once `rows` are added, as [`Shapes::push`] lays them out.
fn laid_out(mut laid: Laid, rows: &[Feature]) -> Laid {
    for f in rows {
        laid.add(f.geometry.as_ref(), f.zm());
    }
    laid
}

fn row_bytes(width: usize) -> usize {
    size_of::<u64>().saturating_add(Shapes::ROW_BYTES).saturating_add(width.saturating_mul(size_of::<Value>()))
}

fn vec_bytes<T>(v: &Vec<T>) -> usize {
    v.capacity().saturating_mul(size_of::<T>())
}

/// What a column of values holds: the vector and the text in it.
pub(crate) fn values_bytes(values: &Vec<Value>) -> usize {
    values.iter().fold(vec_bytes(values), |n, v| {
        n.saturating_add(match v {
            Value::Text(s) => s.capacity(),
            _ => 0,
        })
    })
}

/// The full parts of a table [`Table::bytes_counted`] has measured, and what they hold.
#[derive(Default)]
pub(crate) struct Counted {
    parts: usize,
    bytes: usize,
    ncols: usize,
}

/// A layer's rows in parts. Cache keys use this type through `crate::Features::allocation_key`.
#[derive(Debug)]
pub struct Table {
    /// The first row of each part, then the row count: part `p` holds rows `starts[p]..starts[p + 1]`.
    starts: Vec<usize>,
    /// Every part but the last holds [`PART`] rows, so a row's part is a division.
    uniform: bool,
    /// How many values each row has (the fields).
    ncols: usize,
    parts: Vec<Part>,
    /// Reserved parts, still empty. Only the last can have capacity for fewer than PART rows.
    /// Kept separate so the row index and iteration see only parts that have rows.
    spare: VecDeque<Part>,
    /// Start the next spare part without growing the old tail. This keeps a reservation behind
    /// a shared tail even if the tail becomes writable in the meantime.
    skip_tail: bool,
    /// The rows as features, built on the first read through the row slice tests use
    /// (`row-slice`) and dropped by any change.
    #[cfg(any(test, feature = "row-slice"))]
    rows: std::sync::OnceLock<Vec<Feature>>,
}

impl Clone for Table {
    fn clone(&self) -> Table {
        Table {
            starts: self.starts.clone(),
            uniform: self.uniform,
            ncols: self.ncols,
            parts: self.parts.clone(),
            spare: VecDeque::new(),
            skip_tail: false,
            #[cfg(any(test, feature = "row-slice"))]
            rows: Default::default(),
        }
    }
}

impl Default for Table {
    fn default() -> Table {
        Table {
            starts: vec![0],
            uniform: true,
            ncols: 0,
            parts: Vec::new(),
            spare: VecDeque::new(),
            skip_tail: false,
            #[cfg(any(test, feature = "row-slice"))]
            rows: Default::default(),
        }
    }
}

/// An Arc-shared read-only snapshot of a single column across a `Table`'s parts, holding no
/// strong reference to the `Table`, geometries, ids, or any other column (#2643).
pub struct ColumnSnapshot(Vec<Arc<Col>>);

impl ColumnSnapshot {
    /// Total rows in this column snapshot.
    pub fn len(&self) -> usize {
        self.0.iter().map(|c| c.len()).sum()
    }

    /// Whether this column snapshot has no rows.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Number of column chunks in this snapshot (each up to 4,096 rows).
    pub fn chunk_count(&self) -> usize {
        self.0.len()
    }

    /// Visits each value in chunk `chunk` in row order until `visit` returns `false`.
    pub fn for_each_in_chunk(&self, chunk: usize, mut visit: impl FnMut(usize, ValueRef<'_>) -> bool) {
        let Some(part) = self.0.get(chunk) else { return };
        for i in 0..part.len() {
            let v = part.value(i).unwrap_or(ValueRef::Null);
            if !visit(i, v) {
                return;
            }
        }
    }

    /// Visits each value in the column in row order until `visit` returns `false`.
    pub fn for_each_while(&self, mut visit: impl FnMut(usize, ValueRef<'_>) -> bool) {
        let mut row = 0;
        for part in &self.0 {
            for i in 0..part.len() {
                let v = part.value(i).unwrap_or(ValueRef::Null);
                if !visit(row, v) {
                    return;
                }
                row += 1;
            }
        }
    }
}

impl Table {
    pub(crate) fn column_snapshot(&self, field: usize) -> ColumnSnapshot {
        ColumnSnapshot(self.parts.iter().filter_map(|p| p.cols.get(field).cloned()).collect())
    }
}

/// Appends decoded rows to a reader-owned table. Only the tail can grow. Other
/// parts are installed as they will be kept, with no row batch to transpose.
pub(crate) struct ReadBuilder {
    table: Table,
    /// Bytes already installed, including capacities and the shared buffers' headers.
    held: usize,
    /// The bytes left on the last `push`, the scratch the tail part may use when it is encoded.
    last_headroom: usize,
    /// The heap payload (text, geometry) of the rows in the last part.
    tail_payload: usize,
}

/// What a [`ReadBuilder::push`] grows.
struct Growth {
    /// The rows the last part's buffers will be reserved for, and were.
    rows: usize,
    old_rows: usize,
    /// Whether the row starts a part.
    new_part: bool,
    /// The bytes it adds, besides the row's own.
    added: usize,
    /// The old buffers alive while one grows.
    resizing: usize,
    /// The rows in the part it goes in, before it.
    #[cfg_attr(target_arch = "wasm32", expect(dead_code, reason = "only the desktop's GeoPackage reader builds parts on threads"))]
    part_len: usize,
}

/// Rows a reader built into columns on a thread of its own, for the whole read to take in order
/// ([`crate::source::FeatureSource::visit_whole_rows_in_parts`]).
#[doc(hidden)]
pub struct BuiltRows(pub(crate) ReadBuilder);

impl ReadBuilder {
    pub(crate) fn new(fields: &[crate::Field]) -> Self {
        let table = Table { ncols: fields.len(), ..Table::default() };
        Self { table, held: Self::empty_bytes(), last_headroom: 0, tail_payload: 0 }
    }

    pub(crate) fn empty_bytes() -> usize {
        allocation_block(size_of::<Table>() + 2 * size_of::<usize>())
            .saturating_add(allocation_block(size_of::<usize>()))
            .saturating_add(allocation_block(2 * size_of::<usize>()))
    }

    /// The first part and its index, with the old index still live during growth.
    /// A reader adds the input row and its geometry and text payload to this amount.
    pub(crate) fn first_part_bytes(width: usize) -> usize {
        Self::empty_bytes()
            .saturating_add(Self::row_buffers(FIRST_READ_ROWS, width))
            .saturating_add(Self::part_metadata(width))
            .saturating_add(allocation_block(next_index_capacity(0).saturating_mul(size_of::<Part>())))
            .saturating_add(allocation_block(next_index_capacity(1).saturating_mul(size_of::<usize>())))
    }

    fn row_buffers(rows: usize, width: usize) -> usize {
        allocation_block(rows.saturating_mul(size_of::<u64>()))
            .saturating_add(allocation_block(rows))
            .saturating_add(allocation_block(rows.saturating_mul(size_of::<u32>())))
            .saturating_add(width.saturating_mul(allocation_block(rows.saturating_mul(size_of::<Value>()))))
    }

    /// A part's shared headers, each with an `Arc`'s two counts: its ids, its geometry and each
    /// column, and the list of its columns.
    fn part_metadata(width: usize) -> usize {
        let arc = |header: usize| allocation_block(header + 2 * size_of::<usize>());
        arc(size_of::<Vec<u64>>())
            .saturating_add(arc(size_of::<Shapes>()))
            .saturating_add(arc(size_of::<Col>()).saturating_mul(width))
            .saturating_add(allocation_block(width.saturating_mul(size_of::<Arc<Col>>())))
    }

    pub(crate) fn held_bytes(&self) -> usize {
        self.held
    }

    /// The rows taken so far.
    pub(crate) fn len(&self) -> usize {
        self.table.len()
    }

    pub(crate) fn push_next(
        &mut self,
        geometry: Option<Geometry>,
        attrs: Vec<Value>,
        left: usize,
        too_large: impl FnOnce() -> crate::DataError,
    ) -> crate::Result<()> {
        self.push_next_shape(geometry.map(Shape::flat), attrs, left, too_large)
    }

    /// [`ReadBuilder::push_next`] of a geometry with the heights and measures of its vertices.
    pub(crate) fn push_next_shape(
        &mut self,
        shape: Option<Shape>,
        attrs: Vec<Value>,
        left: usize,
        too_large: impl FnOnce() -> crate::DataError,
    ) -> crate::Result<()> {
        let id = self.table.len().saturating_add(1) as u64;
        self.push(id, shape, attrs, left, too_large)
    }

    /// What [`ReadBuilder::push`] needs `left` to be for this row, and the scratch encoding the
    /// part it fills takes at most (0 when it does not fill a part).
    #[cfg_attr(target_arch = "wasm32", expect(dead_code, reason = "only the desktop's GeoPackage reader builds parts on threads"))]
    pub(crate) fn push_cost(&self, geometry: &Option<Shape>, attrs: &Vec<Value>) -> (usize, usize) {
        let growth = self.growth();
        let (needed, payload) = self.needed(&growth, geometry.as_ref(), attrs);
        let encode = if growth.part_len.saturating_add(1) == PART { self.encode_bound(payload) } else { 0 };
        (needed, encode)
    }

    /// What `left` must be for a push growing `growth`, and the row's payload.
    /// The row's geometry is counted at what its part's flat buffers grow by (their row slots are
    /// in `growth`), the old buffer one of them moves out of while it grows, and, while it is
    /// copied into them, the geometry as it came.
    fn needed(&self, growth: &Growth, geometry: Option<&Shape>, attrs: &Vec<Value>) -> (usize, usize) {
        let empty = Shapes::default();
        let geoms = self.table.parts.last().filter(|p| !growth.new_part && p.len() < PART).map_or(&empty, |p| &*p.geoms);
        let (geometry_bytes, moving, copied) = geoms.push_bytes(geometry, growth.rows, &allocation_block);
        let payload = attrs.iter().fold(geometry_bytes, |n, v| n.saturating_add(v.heap_bytes(&allocation_block)));
        let row = allocation_block(attrs.capacity().saturating_mul(size_of::<Value>()));
        let resizing = growth.resizing.max(moving);
        let needed = [growth.added, payload, row, resizing, copied].into_iter().fold(self.held, usize::saturating_add);
        (needed, payload)
    }

    /// At most what encoding the last part, once full, takes beside the builder: a column is
    /// encoded at a time, as a dictionary or typed (numbers, packed text, yes/no, dates), and its
    /// text is at most the part's, including `extra_payload` from a filling row
    /// ([`Col::try_from_values`]).
    #[cfg_attr(target_arch = "wasm32", expect(dead_code, reason = "only the desktop's GeoPackage reader builds parts on threads"))]
    pub(crate) fn encode_bound(&self, extra_payload: usize) -> usize {
        let payload = self.tail_payload.saturating_add(extra_payload);
        [Kind::Text(payload), Kind::Int, Kind::Float, Kind::Bool, Kind::Date, Kind::DateTime(None)]
            .into_iter()
            .fold(dict_scratch(PART), |most, kind| most.max(Typed::scratch_for(PART, kind, true)))
    }

    /// At most what encoding an unfinished last part takes beside the builder (0 when the last
    /// part is full or there is none).
    #[cfg_attr(target_arch = "wasm32", expect(dead_code, reason = "only the desktop's GeoPackage reader builds parts on threads"))]
    pub(crate) fn tail_encode_bound(&self) -> usize {
        if self.table.parts.last().is_some_and(|p| p.len() < PART) { self.encode_bound(0) } else { 0 }
    }

    /// Number of parts currently held in this builder.
    #[cfg_attr(target_arch = "wasm32", expect(dead_code, reason = "only the desktop's GeoPackage reader builds parts on threads"))]
    pub(crate) fn part_count(&self) -> usize {
        self.table.parts.len()
    }

    /// Upper bound on index growth and resize scratch when appending `adding` parts to a builder
    /// holding `current` parts.
    #[cfg_attr(target_arch = "wasm32", expect(dead_code, reason = "only the desktop's GeoPackage reader builds parts on threads"))]
    pub(crate) fn append_index_bound(current: usize, adding: usize) -> usize {
        if adding == 0 {
            return 0;
        }
        let next_cap = current.saturating_add(adding).saturating_add(1).next_power_of_two().max(4).saturating_mul(2);
        let slot = size_of::<Part>().max(size_of::<usize>());
        allocation_block(next_cap.saturating_mul(size_of::<Part>()))
            .saturating_add(allocation_block(next_cap.saturating_mul(size_of::<usize>())))
            .saturating_add(allocation_block(next_cap.saturating_mul(slot)))
    }

    /// What the next push grows: the buffers added and those alive while they grow.
    fn growth(&self) -> Growth {
        let table = &self.table;
        let width = table.ncols;
        let tail = table.parts.last().filter(|p| p.len() < PART);
        // The builder reserves all buffers in a part to the same row count.
        let old_rows = tail.map_or(0, |p| p.ids.capacity());
        let rows = tail.map_or(FIRST_READ_ROWS, |p| if p.len() == old_rows { grown_capacity(p.len()) } else { old_rows });
        let new_part = tail.is_none();
        let mut added = 0;
        let mut resizing = 0;
        if rows > old_rows {
            added = Self::row_buffers(rows, width).saturating_sub(Self::row_buffers(old_rows, width));
            // Only one buffer is reallocated at a time. The other old buffers
            // are already counted in their old or new size.
            let slot = size_of::<Value>().max(size_of::<u64>());
            resizing = allocation_block(old_rows.saturating_mul(slot));
        }
        if new_part {
            added = added.saturating_add(Self::part_metadata(width));
            for (len, capacity, slot) in [
                (table.parts.len(), table.parts.capacity(), size_of::<Part>()),
                (table.starts.len(), table.starts.capacity(), size_of::<usize>()),
            ] {
                if len == capacity {
                    let old = allocation_block(capacity.saturating_mul(slot));
                    let new = allocation_block(next_index_capacity(capacity).saturating_mul(slot));
                    added = added.saturating_add(new.saturating_sub(old));
                    resizing = resizing.max(old);
                }
            }
        }
        Growth { rows, old_rows, new_part, added, resizing, part_len: tail.map_or(0, Part::len) }
    }

    /// Appends one row within the bytes left after the reader's other live buffers.
    /// A caller discards the builder after an allocation failure.
    pub(crate) fn push(
        &mut self,
        id: u64,
        geometry: Option<Shape>,
        attrs: Vec<Value>,
        left: usize,
        too_large: impl FnOnce() -> crate::DataError,
    ) -> crate::Result<()> {
        if attrs.len() > self.table.ncols {
            return Err(crate::DataError::Format("a row has more values than the reader's declared fields".into()));
        }
        let growth = self.growth();
        let (needed, payload) = self.needed(&growth, geometry.as_ref(), &attrs);
        let Growth { rows, old_rows, new_part, added, .. } = growth;
        let mut held = self.held.saturating_add(added).saturating_add(payload);
        if needed > left {
            return Err(too_large());
        }
        let table = &mut self.table;
        let width = table.ncols;
        let part_capacity = table.parts.capacity();
        let index_capacity = table.starts.capacity();

        let no_memory = |_| crate::DataError::Format("not enough memory to store the layer's rows".into());
        if new_part {
            if table.parts.len() == part_capacity {
                table.parts.try_reserve_exact(next_index_capacity(part_capacity) - part_capacity).map_err(no_memory)?;
            }
            if table.starts.len() == index_capacity {
                table.starts.try_reserve_exact(next_index_capacity(index_capacity) - index_capacity).map_err(no_memory)?;
            }
            table.start_part(Part::try_empty(rows, width).map_err(no_memory)?);
        }
        if let Some(part) = table.parts.last_mut() {
            if !new_part && rows > old_rows {
                part.try_grow(rows).map_err(no_memory)?;
            }
            Arc::make_mut(&mut part.geoms).try_push(geometry).map_err(no_memory)?;
            Arc::make_mut(&mut part.ids).push(id);
            let mut attrs = attrs.into_iter();
            for col in &mut part.cols {
                Arc::make_mut(col).make_dense().push(attrs.next().unwrap_or(Value::Null));
            }
            drop(attrs);
            self.tail_payload = if new_part { payload } else { self.tail_payload.saturating_add(payload) };
            let headroom = left.saturating_sub(held);
            self.last_headroom = headroom;
            if part.len() == PART {
                // Its geometry's spare room freed, and its columns encoded within the bytes left,
                // then counted at what it keeps (packed, typed or a dictionary), not as values: the
                // memory its values held is the next part's to use.
                let geoms = Arc::make_mut(&mut part.geoms);
                let before = geoms.heap_bytes(&allocation_block);
                // Fitting makes each smaller buffer beside the one it replaces, one at a time: only
                // where the largest fits in what is left, and a smaller buffer refused, the part
                // keeps its spare room, counted as it is.
                if geoms.fit_peak_bytes(&allocation_block) <= headroom {
                    let _ = geoms.try_fit();
                }
                held = held.saturating_sub(before.saturating_sub(geoms.heap_bytes(&allocation_block)));
                held = part.encode_cols_counted(Some(headroom), held);
            }
        }
        if let Some(end) = table.starts.last_mut() {
            *end += 1;
        }
        self.held = held;
        Ok(())
    }

    /// Takes the rows `other` built after this builder's, its parts as they are, within `left`
    /// bytes; an unfinished last part here is encoded first, within what is left. The index grows
    /// as pushing the rows would grow it, so the builder holds and counts what it would had they
    /// been pushed here, part for part.
    pub(crate) fn append(&mut self, other: ReadBuilder, left: usize, too_large: impl FnOnce() -> crate::DataError) -> crate::Result<()> {
        let ReadBuilder { table: from, held: from_held, tail_payload, .. } = other;
        if from.parts.is_empty() {
            return Ok(());
        }
        if from.ncols != self.table.ncols {
            return Err(crate::DataError::Format("rows built with other fields than the reader's".into()));
        }
        let index = |parts: usize, starts: usize| {
            allocation_block(parts.saturating_mul(size_of::<Part>()))
                .saturating_add(allocation_block(starts.saturating_mul(size_of::<usize>())))
        };
        // What `other` holds in its parts, without its own table and index.
        let empty =
            ReadBuilder::empty_bytes().saturating_add(index(from.parts.capacity(), from.starts.capacity())).saturating_sub(index(0, 1));
        let rows = from_held.saturating_sub(empty);
        let table = &mut self.table;
        let (mut parts, mut starts) = (table.parts.capacity(), table.starts.capacity());
        let mut resizing = 0;
        for k in 0..from.parts.len() {
            for (len, capacity) in [(table.parts.len() + k, &mut parts), (table.starts.len() + k, &mut starts)] {
                if len == *capacity {
                    resizing = resizing.max(*capacity);
                    *capacity = next_index_capacity(*capacity);
                }
            }
        }
        let old_parts_cap = table.parts.capacity();
        let old_starts_cap = table.starts.capacity();
        let grown = index(parts, starts).saturating_sub(index(old_parts_cap, old_starts_cap));
        let mut held = self.held.saturating_add(rows).saturating_add(grown);
        let resizing = allocation_block(resizing.saturating_mul(size_of::<Part>().max(size_of::<usize>())));
        if held.saturating_add(resizing) > left {
            return Err(too_large());
        }
        let no_memory = |_| crate::DataError::Format("not enough memory to store the layer's rows".into());
        table.parts.try_reserve_exact(parts - table.parts.len()).map_err(no_memory)?;
        if let Err(error) = table.starts.try_reserve_exact(starts - table.starts.len()) {
            let parts_grown = index(table.parts.capacity(), old_starts_cap).saturating_sub(index(old_parts_cap, old_starts_cap));
            self.held = self.held.saturating_add(parts_grown);
            return Err(no_memory(error));
        }
        // A last part left short (rows the source couldn't read) is finished as a full one is,
        // within what remains beside the incoming parts and grown index already live.
        if let Some(tail) = table.parts.last_mut().filter(|p| p.len() < PART) {
            held = tail.encode_cols_counted(Some(left.saturating_sub(held)), held);
        }
        for part in from.parts {
            table.start_part(part);
        }
        self.held = held;
        self.last_headroom = left.saturating_sub(held);
        self.tail_payload = tail_payload;
        Ok(())
    }

    pub(crate) fn finish(mut self) -> crate::Features {
        if self.table.len() == 0 {
            self.table.ncols = 0;
        } else if let Some(tail) = self.table.parts.last_mut() {
            tail.encode_cols(Some(self.last_headroom));
        }
        crate::Features {
            table: Arc::new(self.table),
            shapes: Default::default(),
            whole: Default::default(),
            codes: Default::default(),
            max_id: None,
            id_floor: 0,
            numbers: crate::RowNumbers::Rows,
        }
    }
}

/// The scratch dictionary-encoding `len` values takes at most ([`Col::try_dict`]).
fn dict_scratch(len: usize) -> usize {
    allocation_block(len.saturating_mul(size_of::<u16>()))
        .saturating_add(allocation_block(DICT16_MAX.saturating_mul(size_of::<usize>())))
        .saturating_add(allocation_block(DICT16_MAX.saturating_mul(size_of::<Value>())))
        .saturating_add(allocation_block(len.saturating_mul(size_of::<u16>())))
        .saturating_add(allocation_block(DICT16_MAX.saturating_mul(64)).saturating_mul(2))
}

fn next_index_capacity(capacity: usize) -> usize {
    capacity.saturating_mul(2).max(4)
}

impl Table {
    /// The rows in parts, each row given as many values as the longest has (Null where it has fewer).
    pub(crate) fn from_rows(rows: Vec<Feature>) -> Table {
        let ncols = rows.iter().map(|f| f.attrs.len()).max().unwrap_or(0);
        let nparts = rows.len().div_ceil(PART);
        let mut t = Table { ncols, parts: Vec::with_capacity(nparts), starts: Vec::with_capacity(nparts + 1), ..Table::default() };
        let mut rows = rows.into_iter();
        loop {
            let n = rows.len().min(PART);
            if n == 0 {
                break;
            }
            t.parts.push(Part::of_rows(rows.by_ref().take(n), ncols));
        }
        t.restart();
        t
    }

    /// Sets `starts` and `uniform` from the parts, after a change to how many rows they hold.
    fn restart(&mut self) {
        self.parts.retain(|p| p.len() > 0);
        self.starts.clear();
        self.starts.reserve(self.parts.len() + 1);
        let mut at = 0usize;
        self.starts.push(0);
        for p in &self.parts {
            at = at.saturating_add(p.len());
            self.starts.push(at);
        }
        let n = self.parts.len();
        self.uniform = self.parts.iter().take(n.saturating_sub(1)).all(|p| p.len() == PART);
    }

    /// The rows as features ([`Table::rows`]).
    #[cfg(any(test, feature = "row-slice"))]
    pub(crate) fn row_slice(&self) -> &[Feature] {
        self.rows.get_or_init(|| {
            let mut v = Vec::with_capacity(self.len());
            for p in &self.parts {
                v.extend((0..p.len()).filter_map(|i| p.feature(i)));
            }
            v
        })
    }

    /// Drops the reservation before an edit can change the tail or the width.
    pub(crate) fn clear_reservation(&mut self) {
        self.spare = VecDeque::new();
        self.skip_tail = false;
    }

    /// Drops the rows built for the old row slice, before a change.
    pub(crate) fn changing(&mut self) {
        #[cfg(any(test, feature = "row-slice"))]
        self.rows.take();
    }

    pub(crate) fn len(&self) -> usize {
        self.starts.last().copied().unwrap_or(0)
    }

    pub(crate) fn ncols(&self) -> usize {
        self.ncols
    }

    pub(crate) fn parts(&self) -> &[Part] {
        &self.parts
    }

    /// Whether every part but the last holds [`PART`] rows.
    #[cfg(test)]
    pub(crate) fn is_uniform(&self) -> bool {
        self.uniform
    }

    /// What decoding the encoded (typed or packed) columns of an unfinished last part allocates
    /// ([`Col::decoded_bytes`]): a read that appends to that part decodes them while they are
    /// still held ([`Table::try_extend_read`]).
    pub(crate) fn decoded_tail_bytes(&self) -> usize {
        self.parts
            .last()
            .filter(|p| p.len() < PART)
            .map_or(0, |p| p.cols.iter().filter(|c| c.is_encoded()).fold(0usize, |n, c| n.saturating_add(c.decoded_bytes())))
    }

    /// The most the geometry buffers [`Table::try_extend_read`] reserves for `rows` take beside
    /// what the table holds: their vertices are copied in (a row kept whole is moved, and adds only
    /// its slot). Laid out in the parts the rows go in, the first of them filling an unfinished
    /// last part: heights or measures they bring there pad every vertex it has, and its buffers are
    /// moved to larger ones.
    pub(crate) fn read_geometry_bytes(&self, rows: &[Feature]) -> usize {
        let last = self.parts.last().filter(|p| p.len() < PART);
        let (tail, new) = rows.split_at(last.map_or(0, |p| PART - p.len()).min(rows.len()));
        let grown = last.map_or(0, |p| p.geoms.reserve_laid_bytes(&laid_out(p.geoms.laid(), tail)));
        new.chunks(PART).fold(grown, |n, part| n.saturating_add(laid_out(Laid::default(), part).bytes()))
    }

    /// The part row `row` is in and where in it, if there is a row `row`.
    #[inline]
    pub(crate) fn locate(&self, row: usize) -> Option<(usize, usize)> {
        if row >= self.len() {
            return None;
        }
        if self.uniform {
            return Some((row / PART, row % PART));
        }
        let p = self.starts.partition_point(|&s| s <= row).checked_sub(1)?;
        Some((p, row.checked_sub(*self.starts.get(p)?)?))
    }

    /// The part and position of row `row`, and the part to change it in.
    fn part_mut(&mut self, row: usize) -> Option<(&mut Part, usize)> {
        let (p, i) = self.locate(row)?;
        Some((self.parts.get_mut(p)?, i))
    }

    /// The rows kept in one part with row `row`.
    pub(crate) fn part_rows(&self, row: usize) -> Option<Range<usize>> {
        let (p, i) = self.part_of(row)?;
        let start = row.checked_sub(i)?;
        Some(start..start.saturating_add(p.len()))
    }

    pub(crate) fn part_of(&self, row: usize) -> Option<(&Part, usize)> {
        let (p, i) = self.locate(row)?;
        Some((self.parts.get(p)?, i))
    }

    /// The installed size of `from_rows`, without allocating a second copy.
    pub(crate) fn held_bytes_for_rows(rows: &[Feature]) -> usize {
        if rows.is_empty() {
            return 0;
        }
        let width = rows.iter().map(|row| row.attrs.len()).max().unwrap_or(0);
        let parts = rows.len().div_ceil(PART);
        let part = size_of::<Part>().saturating_add(size_of::<usize>()).saturating_add(width.saturating_mul(size_of::<Arc<Col>>()));
        // A row's id and values; its kind and offset are the geometry's, below.
        let row = size_of::<u64>().saturating_add(width.saturating_mul(size_of::<Value>()));
        let buffers = row.saturating_mul(rows.len()).saturating_add(part.saturating_mul(parts)).saturating_add(size_of::<usize>());
        let bytes = |n: usize| n;
        // Parts of `PART` rows, their geometry buffers as long as `Shapes::push` lays the rows
        // out (`try_extend_read` reserves them at just that): heights or measures for every
        // vertex of a part's rows laid flat once one of those has them, and none without. A row
        // kept whole keeps its own, in its entry, with its slot.
        rows.chunks(PART).fold(buffers, |n, part| {
            let mut laid = Laid::default();
            part.iter()
                .fold(n, |n, f| {
                    let whole = laid.add(f.geometry.as_ref(), f.zm());
                    let entry = f.geometry.as_ref().filter(|_| whole).map_or(0, |g| Shape::heap_bytes_of(g, f.zm(), &bytes));
                    n.saturating_add(entry).saturating_add(f.attrs.iter().fold(0usize, |v, cell| v.saturating_add(cell.heap_bytes(&bytes))))
                })
                .saturating_add(laid.bytes())
        })
    }

    /// [`Table::bytes`] for a table a reader grows at its end, measuring each full part once in
    /// `counted`: rows added after a full part don't change it, though widening the table does.
    pub(crate) fn bytes_counted(&self, counted: &mut Counted) -> usize {
        let full = self.parts.iter().take_while(|p| p.len() == PART).count();
        if counted.ncols != self.ncols || counted.parts > full {
            *counted = Counted { ncols: self.ncols, ..Counted::default() };
        }
        let part = |n: usize, p: &Part| n.saturating_add(p.bytes()).saturating_add(vec_bytes(&p.cols));
        counted.bytes = self.parts.get(counted.parts..full).unwrap_or_default().iter().fold(counted.bytes, part);
        counted.parts = full;
        let index = vec_bytes(&self.starts)
            .saturating_add(vec_bytes(&self.parts))
            .saturating_add(self.spare.capacity().saturating_mul(size_of::<Part>()));
        self.parts.get(full..).unwrap_or_default().iter().chain(&self.spare).fold(counted.bytes.saturating_add(index), part)
    }

    /// The memory every part holds, each counted once.
    pub(crate) fn bytes(&self) -> usize {
        if self.parts.is_empty() && self.spare.is_empty() {
            return 0;
        }
        self.parts.iter().chain(&self.spare).fold(
            vec_bytes(&self.starts)
                .saturating_add(vec_bytes(&self.parts))
                .saturating_add(self.spare.capacity().saturating_mul(size_of::<Part>())),
            |n, p| n.saturating_add(p.bytes()).saturating_add(vec_bytes(&p.cols)),
        )
    }

    /// Each piece of storage the parts hold, for counting shared ones once.
    pub(crate) fn pieces(&self) -> impl Iterator<Item = crate::Piece> + '_ {
        self.parts
            .iter()
            .flat_map(|p| [crate::Piece::of(&p.ids), crate::Piece::of(&p.geoms)].into_iter().chain(p.cols.iter().map(crate::Piece::of)))
    }

    pub(crate) fn column_pieces(&self, field: usize) -> impl Iterator<Item = crate::Piece> + '_ {
        self.parts.iter().filter_map(move |p| p.cols.get(field)).map(crate::Piece::of)
    }

    pub(crate) fn id_pieces(&self) -> impl Iterator<Item = crate::Piece> + '_ {
        self.parts.iter().map(|p| crate::Piece::of(&p.ids))
    }

    /// The rows' ids with the columns at `kept`, in that order, both shared with these, and no
    /// geometry: the values can be held on to without keeping the geometry they went with.
    pub(crate) fn values_only(&self, kept: &[usize]) -> Table {
        let kept: Vec<usize> = kept.iter().copied().filter(|&c| c < self.ncols).collect();
        // Nearly every part holds PART rows, so one empty run of geometry serves them.
        let mut empty: HashMap<usize, Arc<Shapes>> = HashMap::new();
        let parts = self.parts.iter().map(|p| {
            let none = || Arc::new(Shapes::of(std::iter::repeat_with(|| None).take(p.len())));
            let geoms = Arc::clone(empty.entry(p.len()).or_insert_with(none));
            Part { ids: Arc::clone(&p.ids), geoms, cols: kept.iter().filter_map(|&c| p.cols.get(c).cloned()).collect() }
        });
        let parts = parts.collect();
        Table { starts: self.starts.clone(), uniform: self.uniform, ncols: kept.len(), parts, ..Table::default() }
    }

    /// The rows that `before` doesn't have by id, or has with another value, or type of value, in
    /// one of `columns` (each a column here and the one of `before` it is compared with). A part
    /// that shares its ids and those columns with a part of `before` isn't read, so this costs what
    /// changed.
    pub(crate) fn rows_differing(&self, before: &Self, columns: &[(usize, usize)]) -> Vec<usize> {
        let shared = |p: &Part, q: &Part| {
            columns.iter().all(|&(a, b)| matches!((p.cols.get(a), q.cols.get(b)), (Some(x), Some(y)) if Arc::ptr_eq(x, y)))
        };
        let held: HashMap<*const Vec<u64>, &Part> = before.parts.iter().map(|q| (Arc::as_ptr(&q.ids), q)).collect();
        let kept: HashSet<*const Vec<u64>> = self
            .parts
            .iter()
            .filter(|p| held.get(&Arc::as_ptr(&p.ids)).is_some_and(|q| shared(p, q)))
            .map(|p| Arc::as_ptr(&p.ids))
            .collect();
        // Where each id of the other parts was.
        let mut places: HashMap<u64, (&Part, usize)> = HashMap::new();
        for q in before.parts.iter().filter(|q| !kept.contains(&Arc::as_ptr(&q.ids))) {
            places.extend(q.ids.iter().enumerate().map(|(i, &id)| (id, (q, i))));
        }
        let mut out = Vec::new();
        let mut row = 0;
        for p in &self.parts {
            if !kept.contains(&Arc::as_ptr(&p.ids)) {
                for (i, id) in p.ids.iter().enumerate() {
                    let Some(&(q, j)) = places.get(id) else {
                        out.push(row + i);
                        continue;
                    };
                    let differs = columns.iter().any(|&(a, b)| {
                        let now = p.cols.get(a).and_then(|c| c.value(i));
                        let then = q.cols.get(b).and_then(|c| c.value(j));
                        match (now, then) {
                            (Some(ValueRef::Float(x)), Some(ValueRef::Float(y))) => x.to_bits() != y.to_bits(),
                            _ => now != then,
                        }
                    });
                    if differs {
                        out.push(row + i);
                    }
                }
            }
            row += p.len();
        }
        out
    }

    pub(crate) fn try_reserve_rows(table: &mut Arc<Self>, n: usize) -> Result<(), TryReserveError> {
        if n == 0 {
            return Ok(());
        }
        if row_bytes(table.ncols).checked_mul(n).is_none() {
            // Even all the row buffers together cannot fit in the address space. Get the
            // capacity-overflow error without attempting to allocate a buffer.
            return Vec::<u8>::new().try_reserve_exact(usize::MAX);
        }
        if Arc::strong_count(table) == 1 {
            return Arc::make_mut(table).reserve_rows(n);
        }

        // Detach the index, leaving the snapshot's data buffers shared. Appends use a new part
        // if the old tail is shared, so they never need to copy it just to add rows.
        let mut starts = reserved(table.starts.len())?;
        starts.extend_from_slice(&table.starts);
        let mut parts = reserved(table.parts.len())?;
        for p in &table.parts {
            let mut cols = reserved(p.cols.len())?;
            cols.extend(p.cols.iter().cloned());
            parts.push(Part { ids: p.ids.clone(), geoms: p.geoms.clone(), cols });
        }
        let mut detached = Table { starts, parts, ncols: table.ncols, uniform: table.uniform, ..Table::default() };
        detached.reserve_rows(n)?;
        *table = Arc::new(detached);
        Ok(())
    }

    fn reserve_rows(&mut self, n: usize) -> Result<(), TryReserveError> {
        let in_tail =
            self.parts.last().filter(|p| !self.skip_tail && p.len() < PART && p.is_owned()).map_or(0, |p| (PART - p.len()).min(n));
        let pending = n - in_tail;
        let wanted = pending.div_ceil(PART);
        let have = self.spare.len();
        self.parts.try_reserve(wanted.max(have))?;
        self.starts.try_reserve(wanted.max(have))?;

        // Build new parts off the table so a failed allocation can't install a partial
        // reservation. A previous last part needs filling out if more parts follow it.
        let mut new = VecDeque::new();
        new.try_reserve_exact(wanted.saturating_sub(have))?;
        for i in have..wanted {
            new.push_back(Part::try_empty((pending - i * PART).min(PART), self.ncols)?);
        }
        if wanted >= have
            && let Some(part) = self.spare.back_mut()
        {
            part.try_grow((pending - (have - 1) * PART).min(PART))?;
        }
        if in_tail > 0
            && let Some(part) = self.parts.last_mut()
            && part.capacity().saturating_sub(part.len()) < in_tail
        {
            // Reserving one row at a time grows at the same rate as a series of pushes.
            let len = part.len();
            part.try_grow((len + in_tail).max(grown_capacity(len)))?;
        }
        if self.spare.is_empty() {
            self.spare = new;
        } else {
            self.spare.try_reserve(new.len())?;
            self.spare.append(&mut new);
        }
        self.skip_tail = in_tail == 0 && !self.spare.is_empty();
        Ok(())
    }

    fn appends_to_tail(&self) -> bool {
        !self.skip_tail && self.parts.last().is_some_and(|p| p.len() < PART)
    }

    /// Unused row-slot bytes currently held by the unfinished last part of the table (0 when
    /// empty, full, or encoded).
    pub(crate) fn tail_spare_bytes(&self) -> usize {
        let Some(p) = self.parts.last() else { return 0 };
        if p.len() >= PART {
            return 0;
        }
        let spare_ids = p.ids.capacity().saturating_sub(p.ids.len()).saturating_mul(size_of::<u64>());
        let spare_geoms =
            p.geoms.capacity().saturating_sub(p.geoms.len()).saturating_mul(Shapes::ROW_BYTES).saturating_add(p.geoms.spare_vertex_bytes());
        let spare_cols =
            p.cols.iter().fold(0usize, |n, c| n.saturating_add(c.capacity().saturating_sub(c.len()).saturating_mul(size_of::<Value>())));
        spare_ids.saturating_add(spare_geoms).saturating_add(spare_cols)
    }

    /// Unused bytes the unfinished last part would hold right after [`Table::try_push_row`]
    /// appends one row of `width` values and `geometry` with `zm`, as [`Table::tail_spare_bytes`]
    /// counts them, computed before the growth allocation happens. For the row that fills the
    /// part, which then holds none, the most fitting its vertices holds beside it instead, let go
    /// once the push is done. A table another owner shares is detached first, without its
    /// reservation, so the row starts a part of its own of one row.
    pub(crate) fn next_push_spare_bytes(table: &Arc<Self>, width: usize, geometry: Option<&Geometry>, zm: Option<&crate::Zm>) -> usize {
        // A part of its own starts with no room for vertices: they get what the row grows them by.
        let fresh = || Shapes::default().spare_vertex_bytes_after(geometry, zm);
        if Arc::strong_count(table) > 1 {
            return fresh();
        }
        let ncols = table.ncols.max(width);
        // A wider row drops the reservation and may add to the last part again, whose new columns
        // of Null are only as long as it, so it regrows (`try_push_row`).
        let widens = width > table.ncols;
        let tail = table.parts.last().filter(|p| (widens || !table.skip_tail) && p.len() < PART && p.is_owned());
        let Some(p) = tail else {
            if let Some(p) = table.spare.front().filter(|_| !widens) {
                let cap = p.capacity().max(1);
                return cap
                    .saturating_sub(1)
                    .saturating_mul(row_bytes(ncols))
                    .saturating_add(p.geoms.spare_vertex_bytes_after(geometry, zm));
            }
            // A fresh part starts with capacity 1, so its first row leaves no spare slots.
            return fresh();
        };
        let next_len = p.len().saturating_add(1);
        if next_len >= PART {
            // A full part keeps no spare room: its vertices are fitted (`push_entry`), each
            // smaller buffer made beside the one it replaces, the largest of which is foretold
            // here so it can be counted for the push.
            return p.geoms.fit_peak_bytes_after(geometry, zm, &allocation_block);
        }
        // Each buffer as `tail_spare_bytes` counts it: grown to the part's new capacity if the row
        // doesn't fit (`reserve_rows`), as it is otherwise.
        let grow = widens || p.capacity() < next_len;
        let target = next_len.max(grown_capacity(p.len()));
        let spare = |cap: usize| if grow { cap.max(target) } else { cap }.saturating_sub(next_len);
        let added = ncols.saturating_sub(p.cols.len());
        let cols = p.cols.iter().map(|c| spare(c.capacity())).chain(std::iter::repeat_n(spare(p.len()), added));
        cols.fold(
            spare(p.ids.capacity())
                .saturating_mul(size_of::<u64>())
                .saturating_add(spare(p.geoms.capacity()).saturating_mul(Shapes::ROW_BYTES))
                .saturating_add(p.geoms.spare_vertex_bytes_after(geometry, zm)),
            |n, c| n.saturating_add(c.saturating_mul(size_of::<Value>())),
        )
    }

    /// Appends `f`, propagating allocation failures when growing the table's part or column
    /// buffers. On error the table is left unchanged.
    pub(crate) fn try_push_row(table: &mut Arc<Self>, f: Feature, copy: &mut dyn FnMut(usize)) -> Result<(), TryReserveError> {
        let Feature { id, geometry, attrs, zm } = f;
        let shape = Shape::try_of_feature(geometry, zm)?;
        Self::try_push_entry(table, id, shape, attrs, copy)
    }

    /// [`Table::try_push_row`] of a row given as its id, stored geometry and values.
    pub(crate) fn try_push_entry(
        table: &mut Arc<Self>,
        id: u64,
        shape: Option<Shape>,
        attrs: Vec<Value>,
        copy: &mut dyn FnMut(usize),
    ) -> Result<(), TryReserveError> {
        let extra = attrs.len().saturating_sub(table.ncols);
        if extra == 0 {
            Self::try_reserve_rows(table, 1)?;
            let t = Arc::make_mut(table);
            t.try_reserve_geometry(shape.as_ref(), copy)?;
            t.changing();
            t.push_entry(id, shape, attrs, copy);
            return Ok(());
        }
        // Empty table with no spare reservation: widen `ncols` transiently so `reserve_rows`
        // builds the first part at the row's width, rolling `ncols` back on error.
        if table.parts.is_empty() && table.spare.is_empty() && Arc::strong_count(table) == 1 {
            let t = Arc::make_mut(table);
            let old_ncols = t.ncols;
            let old_skip = t.skip_tail;
            t.ncols = attrs.len();
            if let Err(e) = t.reserve_rows(1).and_then(|()| t.try_reserve_geometry(shape.as_ref(), copy)) {
                // The part reserved is of the row's width: not kept for a later row.
                t.ncols = old_ncols;
                t.spare = VecDeque::new();
                t.skip_tail = old_skip;
                return Err(e);
            }
            t.changing();
            t.push_entry(id, shape, attrs, copy);
            return Ok(());
        }
        // Build the new Null columns for every existing part before mutating the table.
        let mut added = reserved::<Vec<Arc<Col>>>(table.parts.len())?;
        for p in &table.parts {
            let len = p.len();
            let mut cols = reserved::<Arc<Col>>(extra)?;
            for _ in 0..extra {
                let mut v = reserved::<Value>(len)?;
                v.resize(len, Value::Null);
                cols.push(Arc::new(Col::dense(v)));
            }
            added.push(cols);
        }
        if Arc::strong_count(table) > 1 {
            let mut starts = reserved(table.starts.len())?;
            starts.extend_from_slice(&table.starts);
            let mut parts = reserved(table.parts.len())?;
            for (p, extra_cols) in table.parts.iter().zip(added) {
                let mut cols = reserved(p.cols.len().saturating_add(extra_cols.len()))?;
                cols.extend(p.cols.iter().cloned());
                cols.extend(extra_cols);
                parts.push(Part { ids: p.ids.clone(), geoms: p.geoms.clone(), cols });
            }
            let mut detached = Table { starts, parts, ncols: attrs.len(), uniform: table.uniform, ..Table::default() };
            detached.reserve_rows(1)?;
            detached.try_reserve_geometry(shape.as_ref(), copy)?;
            detached.changing();
            detached.push_entry(id, shape, attrs, copy);
            *table = Arc::new(detached);
            return Ok(());
        }
        let t = Arc::make_mut(table);
        for p in &mut t.parts {
            p.cols.try_reserve_exact(extra)?;
        }
        let old_ncols = t.ncols;
        let old_spare = std::mem::take(&mut t.spare);
        let old_skip = t.skip_tail;
        t.skip_tail = false;
        t.ncols = attrs.len();
        for (p, extra_cols) in t.parts.iter_mut().zip(added) {
            p.cols.extend(extra_cols);
        }
        if let Err(e) = t.reserve_rows(1).and_then(|()| t.try_reserve_geometry(shape.as_ref(), copy)) {
            for p in &mut t.parts {
                p.cols.truncate(old_ncols);
            }
            t.ncols = old_ncols;
            t.spare = old_spare;
            t.skip_tail = old_skip;
            return Err(e);
        }
        t.changing();
        t.push_entry(id, shape, attrs, copy);
        Ok(())
    }

    /// Reserves, fallibly, the geometry buffers of the part [`Table::push_entry`] will append
    /// `shape` to, after the rows are reserved ([`Table::reserve_rows`]), so the push allocates
    /// nothing for it; on an error the rows are as they were.
    fn try_reserve_geometry(&mut self, shape: Option<&Shape>, copy: &mut dyn FnMut(usize)) -> Result<(), TryReserveError> {
        #[cfg(test)]
        if REFUSE_GEOMETRY.with(std::cell::Cell::get) {
            return Vec::<u8>::new().try_reserve(usize::MAX);
        }
        let part = if self.appends_to_tail() { self.parts.last_mut() } else { self.spare.front_mut() };
        match part {
            Some(p) => make_shapes_mut(&mut p.geoms, copy).try_reserve_for(shape),
            None => Ok(()),
        }
    }

    /// Appends a row, giving it `ncols` values; more add columns of Null to the other rows.
    pub(crate) fn push(&mut self, f: Feature, copy: &mut dyn FnMut(usize)) {
        let (id, shape, attrs) = f.into_shape_parts();
        self.push_entry(id, shape, attrs, copy);
    }

    /// [`Table::push`] of a row given as its id, stored geometry and values.
    fn push_entry(&mut self, id: u64, shape: Option<Shape>, attrs: Vec<Value>, copy: &mut dyn FnMut(usize)) {
        if attrs.len() > self.ncols {
            self.add_columns(attrs.len() - self.ncols, &Value::Null);
        }
        if !self.appends_to_tail() {
            if let Some(part) = self.spare.pop_front() {
                self.start_part(part);
                self.skip_tail = false;
                if self.spare.is_empty() {
                    self.clear_reservation();
                }
            } else {
                self.start_part(Part::of_entries(std::iter::once((id, shape, attrs)), self.ncols));
                return;
            }
        }
        if let Some(p) = self.parts.last_mut() {
            grow(make_mut(&mut p.ids, copy)).push(id);
            make_shapes_mut(&mut p.geoms, copy).push(shape);
            let mut values = attrs.into_iter();
            for c in &mut p.cols {
                grow(make_dense_mut(c, copy)).push(values.next().unwrap_or(Value::Null));
            }
            // A part this row fills is stored as a reader's is (numbers, packed text or a
            // dictionary), a column at a time, so rows a tool makes keep what read rows keep.
            if p.len() == PART {
                p.encode_cols(None);
                // Its vertices without the room they grew into, as a reader's full part keeps
                // them. Kept as they are where the smaller buffers can't be had: they still hold
                // the rows.
                let _ = make_shapes_mut(&mut p.geoms, copy).try_fit();
            }
            if let Some(end) = self.starts.last_mut() {
                *end = end.saturating_add(1);
            }
        }
    }

    fn start_part(&mut self, part: Part) {
        self.uniform = self.uniform && self.parts.last().is_none_or(|p| p.len() == PART);
        let end = self.len().saturating_add(part.len());
        self.parts.push(part);
        self.starts.push(end);
    }

    /// Appends `rows` in order: the last part filled up first, then whole new parts built at
    /// their size, so appending a reader's chunks leaves no spare room but the last part's.
    pub(crate) fn extend(&mut self, rows: Vec<Feature>, copy: &mut dyn FnMut(usize)) {
        let mut rows = rows.into_iter();
        while !self.spare.is_empty() || self.appends_to_tail() {
            let Some(f) = rows.next() else { return };
            self.push(f, copy);
        }
        let width = rows.as_slice().iter().map(|f| f.attrs.len()).max().unwrap_or(0);
        if width > self.ncols {
            self.add_columns(width - self.ncols, &Value::Null);
        }
        let ncols = self.ncols;
        loop {
            let n = rows.len().min(PART);
            if n == 0 {
                break;
            }
            self.parts.push(Part::of_rows(rows.by_ref().take(n), ncols));
        }
        self.restart();
    }

    /// Appends a read batch to a table owned by its reader. All variable-sized destination
    /// buffers are reserved before filling them, the geometry's and the index's at just what the
    /// rows take, as [`Table::held_bytes_for_rows`] counts them, so nothing is left to fit. A
    /// part's numbers are typed only within `scratch` bytes (if given) beyond what the reader
    /// holds. The reader discards the table on error.
    pub(crate) fn try_extend_read(
        &mut self,
        rows: Vec<Feature>,
        width: usize,
        scratch: Option<usize>,
    ) -> Result<(), std::collections::TryReserveError> {
        if rows.is_empty() {
            return Ok(());
        }
        let mut rows = rows.into_iter();
        let tail = self.parts.last().map_or(0, |p| PART.saturating_sub(p.len())).min(rows.len());
        let new_parts = (rows.len() - tail).div_ceil(PART);
        // The index too at just its size, a start for each part and one past the last, as
        // `held_bytes_for_rows` counts it.
        self.parts.try_reserve_exact(new_parts)?;
        self.starts.try_reserve_exact(self.parts.len().saturating_add(new_parts).saturating_add(1).saturating_sub(self.starts.len()))?;
        if width > self.ncols {
            for p in &mut self.parts {
                let n = p.len();
                p.cols.try_reserve_exact(width - self.ncols)?;
                for _ in self.ncols..width {
                    let mut col = reserved(n)?;
                    col.resize(n, Value::Null);
                    p.cols.push(Arc::new(Col::dense(col)));
                }
            }
            self.ncols = width;
        }
        if tail > 0
            && let Some(p) = self.parts.last_mut()
        {
            let ids = Arc::make_mut(&mut p.ids);
            let geoms = Arc::make_mut(&mut p.geoms);
            ids.try_reserve_exact(tail)?;
            geoms.try_reserve_laid(&laid_out(geoms.laid(), rows.as_slice().get(..tail).unwrap_or_default()))?;
            let len = geoms.len();
            let mut cols = reserved(width)?;
            for c in &mut p.cols {
                let col = Arc::make_mut(c).try_make_dense(tail)?;
                cols.push(col);
            }
            for f in rows.by_ref().take(tail) {
                let shape = Shape::try_of_feature(f.geometry, f.zm).inspect_err(|_| geoms.truncate(len))?;
                geoms.try_push(shape).inspect_err(|_| geoms.truncate(len))?;
                ids.push(f.id);
                let mut attrs = f.attrs.into_iter();
                for c in &mut cols {
                    c.push(attrs.next().unwrap_or(Value::Null));
                }
            }
            // A part this batch completes is typed as one read whole is.
            if p.len() == PART {
                for c in &mut p.cols {
                    let col = Arc::make_mut(c);
                    if !col.is_encoded() {
                        *col = Col::typed_or_dense(std::mem::take(&mut col.dense), scratch);
                    }
                }
            }
        }
        while !rows.as_slice().is_empty() {
            let n = rows.len().min(PART);
            let mut ids = reserved(n)?;
            let mut geoms = Shapes::default();
            geoms.try_reserve_laid(&laid_out(Laid::default(), rows.as_slice().get(..n).unwrap_or_default()))?;
            let mut values = reserved(width)?;
            let mut cols = reserved(width)?;
            for _ in 0..width {
                values.push(reserved(n)?);
            }
            for f in rows.by_ref().take(n) {
                let shape = Shape::try_of_feature(f.geometry, f.zm)?;
                geoms.try_push(shape)?;
                ids.push(f.id);
                let mut attrs = f.attrs.into_iter();
                for c in &mut values {
                    c.push(attrs.next().unwrap_or(Value::Null));
                }
            }
            // Numbers are typed, which takes no scratch beyond the numbers and a third of the
            // values they replace; nothing else is encoded: a bounded area read checks its budget
            // against dense rows.
            cols.extend(values.into_iter().map(|c| Arc::new(Col::typed_or_dense(c, scratch))));
            self.parts.push(Part { ids: Arc::new(ids), geoms: Arc::new(geoms), cols });
        }
        self.restart();
        Ok(())
    }

    pub(crate) fn set_value(&mut self, row: usize, field: usize, value: Value, copy: &mut dyn FnMut(usize)) -> Option<Value> {
        let (p, i) = self.part_mut(row)?;
        let col = p.cols.get_mut(field)?;
        col.value(i)?;
        make_col_mut(col, copy).set(i, value)
    }

    pub(crate) fn set_shape(&mut self, row: usize, shape: Option<Shape>, copy: &mut dyn FnMut(usize)) -> Option<Option<Shape>> {
        let (p, i) = self.part_mut(row)?;
        if i >= p.geoms.len() {
            return None;
        }
        make_shapes_mut(&mut p.geoms, copy).replace(i, shape)
    }

    /// [`Table::set_shape`] for each of `shapes` (a row and its shape) in turn, rows past the end
    /// skipped, telling `lost` each time a write takes away heights or measures the row had
    /// (as [`crate::Features::set_shape`] counts them): the writes to a part, taken while they
    /// follow one another, go in together ([`Table::write_part`]), so a part is rebuilt at most
    /// once for them, not moved along for each. Only one part's writes are held at a time.
    pub(crate) fn set_shapes(
        &mut self,
        shapes: &mut dyn Iterator<Item = (usize, Option<Shape>)>,
        copy: &mut dyn FnMut(usize),
        lost: &mut dyn FnMut(),
    ) {
        let kinds = |shape: &Shape| shape.zm().map_or((false, false), |zm| (zm.z().is_some(), zm.m().is_some()));
        let mut at = None;
        let mut writes: Vec<(usize, Option<Shape>)> = Vec::new();
        // Where in `writes` each row of the part is, plus one; 0 for a row not written yet.
        let mut slots: Vec<u32> = Vec::new();
        for (row, shape) in shapes {
            let Some((p, i)) = self.locate(row) else { continue };
            if at != Some(p) {
                if let Some(q) = at {
                    self.write_part(q, std::mem::take(&mut writes), copy);
                }
                at = Some(p);
                slots.clear();
                slots.resize(self.parts.get(p).map_or(0, Part::len), 0);
            }
            let Some(part) = self.parts.get(p) else { continue };
            let slot = slots.get(i).map_or(0, |&k| k as usize);
            // What the row has now: its last write here, or what it holds.
            let had = match slot.checked_sub(1).and_then(|k| writes.get(k)) {
                Some((_, written)) => written.as_ref().map(kinds),
                None => part.geoms.is_some(i).then(|| {
                    let (z, m) = part.geoms.saved_lists(i);
                    (z.is_some(), m.is_some())
                }),
            };
            if let (Some((z, m)), Some((had_z, had_m))) = (shape.as_ref().map(kinds), had)
                && ((had_z && !z) || (had_m && !m))
            {
                lost();
            }
            match slot.checked_sub(1).and_then(|k| writes.get_mut(k)) {
                Some((_, written)) => *written = shape,
                None => {
                    writes.push((i, shape));
                    if let Some(s) = slots.get_mut(i) {
                        *s = u32::try_from(writes.len()).unwrap_or(u32::MAX);
                    }
                }
            }
        }
        if let Some(q) = at {
            self.write_part(q, writes, copy);
        }
    }

    /// Writes `writes` (rows of part `p` and their shapes, each row once) into it. A row laid out
    /// as the one it replaces is written over it in place; when no more than [`SPLICED_ROWS`] are
    /// left, each is laid in its row's place, the rows after it moved along, as one write is;
    /// otherwise the part's geometry is built again once with them, beside the part it replaces:
    /// its rows kept whole are moved ([`Shapes::rebuild`]), or copied where another owner shares
    /// the part, without copying it all first ([`Shapes::rebuilt`]).
    /// Where the room for that is refused, the rows are written one at a time, as
    /// [`Table::set_shape`] writes them (memory running out then ends the program, as it does there).
    fn write_part(&mut self, p: usize, mut writes: Vec<(usize, Option<Shape>)>, copy: &mut dyn FnMut(usize)) {
        let Some(part) = self.parts.get_mut(p) else { return };
        writes.sort_unstable_by_key(|(i, _)| *i);
        let len = part.geoms.len();
        writes.retain(|(i, _)| *i < len);
        if writes.is_empty() {
            return;
        }
        let one_at_a_time = |geoms: &mut Shapes, writes: Vec<(usize, Option<Shape>)>| {
            writes.into_iter().for_each(|(i, shape)| geoms.write(i, shape));
        };
        if Arc::strong_count(&part.geoms) > 1 && writes.len() > SPLICED_ROWS {
            copy(part.geoms.heap_bytes(&allocation_block));
            match part.geoms.rebuilt(writes) {
                Ok(geoms) => part.geoms = Arc::new(geoms),
                Err(writes) => one_at_a_time(Arc::make_mut(&mut part.geoms), writes),
            }
            return;
        }
        let geoms = make_shapes_mut(&mut part.geoms, copy);
        writes.retain(|(i, shape)| !geoms.overwrite(*i, shape.as_ref()));
        if writes.len() <= SPLICED_ROWS {
            one_at_a_time(geoms, writes);
            return;
        }
        if let Err(writes) = geoms.rebuild(writes) {
            one_at_a_time(geoms, writes);
        }
    }

    pub(crate) fn set_id(&mut self, row: usize, id: u64, copy: &mut dyn FnMut(usize)) -> Option<u64> {
        let (p, i) = self.part_mut(row)?;
        p.ids.get(i)?;
        make_mut(&mut p.ids, copy).get_mut(i).map(|v| std::mem::replace(v, id))
    }

    /// Peak index and pointer storage for a schema edit while the original table is shared.
    pub(crate) fn column_edit_metadata_bytes(&self, added: usize) -> usize {
        let parts = self.parts.len();
        let fixed = allocation_block(size_of::<Table>() + 2 * size_of::<usize>())
            .saturating_add(allocation_block(self.starts.len().saturating_mul(size_of::<usize>())))
            .saturating_add(allocation_block(parts.saturating_mul(size_of::<Part>())));
        let pointers = |count: usize| allocation_block(count.saturating_mul(size_of::<Arc<Col>>()));
        self.parts.iter().fold(fixed, |bytes, part| {
            // During growth the cloned pointer vector and the larger one can overlap.
            let bytes = bytes.saturating_add(pointers(part.cols.len()));
            if added == 0 { bytes } else { bytes.saturating_add(pointers(part.cols.len().saturating_add(added))) }
        })
    }

    /// The prepared columns' pointer vectors for every part, plus one part's temporary Vec headers.
    fn column_build_metadata_bytes(&self, added: usize) -> usize {
        let parts = self.parts.len();
        if parts == 0 {
            return 0;
        }
        allocation_block(parts.saturating_mul(size_of::<Vec<Arc<Col>>>()))
            .saturating_add(parts.saturating_mul(allocation_block(added.saturating_mul(size_of::<Arc<Col>>()))))
            .saturating_add(allocation_block(added.saturating_mul(size_of::<Col>())))
    }

    pub(crate) fn add_null_column_bytes(&self) -> usize {
        let metadata = self.column_edit_metadata_bytes(1).saturating_add(self.column_build_metadata_bytes(1));
        self.parts.iter().fold(metadata, |bytes, part| bytes.saturating_add(column_buffer_bytes(part.len())))
    }

    pub(crate) fn column_write_bytes(&self, field: usize, mut measure: impl FnMut(crate::Piece) -> usize) -> usize {
        self.parts.iter().filter_map(|part| part.cols.get(field)).fold(self.column_edit_metadata_bytes(0), |bytes, column| {
            let piece_bytes = measure(crate::Piece::of(column));
            // A dictionary-encoded column may promote to Dense during a write (e.g. Calculate Field),
            // while a copy of the encoded column held by an Undo step or snapshot is still alive. Before
            // it promotes, its dictionary can grow to the cap with two-byte indices, and that is alive
            // while the dense buffer is built.
            let grown = allocation_block(DICT16_MAX.saturating_mul(size_of::<Value>()))
                .saturating_add(allocation_block(DICT16_MAX.saturating_mul(size_of::<u16>())))
                .saturating_add(allocation_block(column.len().saturating_mul(size_of::<u16>())));
            // A typed column promotes without growing first, but a Null written to one with no
            // empty row adds its bits before that.
            let bits = column.typed.as_ref().filter(|t| t.set.is_empty()).map_or(0, |t| Typed::bits_scratch(t.len()));
            let worst = if column.dict.is_some() {
                piece_bytes.saturating_add(column.decoded_bytes()).saturating_add(grown)
            } else if column.is_encoded() {
                piece_bytes.saturating_add(column.decoded_bytes()).saturating_add(bits)
            } else {
                piece_bytes
            };
            bytes.saturating_add(worst).saturating_add(allocation_block(size_of::<Col>() + 2 * size_of::<usize>()))
        })
    }

    /// Adds `n` columns holding `value` in every row: new columns, nothing copied.
    pub(crate) fn add_columns(&mut self, n: usize, value: &Value) {
        self.clear_reservation();
        for p in &mut self.parts {
            let len = p.len();
            p.cols.extend((0..n).map(|_| Arc::new(Col::dense(vec![value.clone(); len]))));
        }
        self.ncols = self.ncols.saturating_add(n);
    }

    /// Builds `n` columns holding `value` in every row, calling `step` before each row (for
    /// progress and Cancel), without changing the table: [`Table::install_columns`] adds them.
    pub(crate) fn build_columns<E>(
        &self,
        n: usize,
        value: &Value,
        step: &mut dyn FnMut() -> Result<(), E>,
    ) -> Result<Vec<Vec<Arc<Col>>>, E> {
        let mut built = Vec::new();
        for p in &self.parts {
            let len = p.len();
            step()?;
            // The metadata is charged once, before the parts are reserved for, and after the first
            // look at Cancel: a cancel before the first row charges nothing.
            if built.capacity() == 0 {
                crate::rows_copy::allocate(self.column_build_metadata_bytes(n));
                built.reserve_exact(self.parts.len());
            }
            let bytes = column_buffer_bytes(len).saturating_add(len.saturating_mul(value.heap_bytes(&allocation_block)));
            crate::rows_copy::allocate(n.saturating_mul(bytes));
            let mut cols: Vec<Vec<Value>> = (0..n).map(|_| Vec::with_capacity(len)).collect();
            for row in 0..len {
                if row > 0 {
                    step()?;
                }
                for c in &mut cols {
                    c.push(value.clone());
                }
            }
            built.push(cols.into_iter().map(|c| Arc::new(Col::dense(c))).collect());
        }
        Ok(built)
    }

    /// Adds the columns [`Table::build_columns`] built for these parts.
    pub(crate) fn install_columns(&mut self, built: Vec<Vec<Arc<Col>>>) {
        let n = built.first().map_or(0, Vec::len);
        for (p, cols) in self.parts.iter_mut().zip(built) {
            p.cols.reserve_exact(n);
            p.cols.extend(cols);
        }
        self.ncols = self.ncols.saturating_add(n);
    }

    /// The same rows' values (their columns shared, not copied) with `geometry`, one per row in
    /// order, and ids numbered from 1. Returns the input when there is no geometry for each row.
    pub(crate) fn with_geometry(&self, geometry: Vec<Option<Geometry>>) -> Result<Table, Vec<Option<Geometry>>> {
        if geometry.len() != self.len() {
            return Err(geometry);
        }
        let mut geometry = geometry.into_iter();
        let mut id = 0u64;
        let parts = self
            .parts
            .iter()
            .map(|p| {
                let n = p.len();
                let ids = (0..n)
                    .map(|_| {
                        id = id.saturating_add(1);
                        id
                    })
                    .collect();
                Part {
                    ids: Arc::new(ids),
                    geoms: Arc::new(Shapes::of(geometry.by_ref().take(n).map(|g| g.map(Shape::flat)))),
                    cols: p.cols.clone(),
                }
            })
            .collect();
        Ok(Table { starts: self.starts.clone(), uniform: self.uniform, ncols: self.ncols, parts, ..Table::default() })
    }

    /// The rows `rows` lists as new rows, with their own ids when `keep_ids` and ids numbered from 1
    /// otherwise, or None unless they are in ascending order, each once and each a row of this
    /// table. A part whose rows are all listed is shared, its geometry and columns not copied (and
    /// its ids, when kept); the listed rows of the other parts are copied into new parts, their
    /// columns encoded as a reader's are, so a copy takes no more than its rows did. `step` is told
    /// how many listed rows each part of this table gave, and stops the copy with its error.
    ///
    /// Every buffer the copy fills (the part list, ids, geometry, columns and their text) is
    /// reserved fallibly, a refusal stopping it with [`CopyStop::Memory`]. Only the small headers
    /// (an `Arc` around a part's buffer or column, the box around a dictionary or packed column)
    /// are allocated as usual; the encoder keeps a column as values if its own room is refused.
    pub(crate) fn subset<E>(
        &self,
        rows: &[usize],
        keep_ids: bool,
        step: &mut dyn FnMut(usize) -> Result<(), E>,
    ) -> Option<Result<Table, CopyStop<E>>> {
        if !rows.windows(2).all(|w| w.first() < w.get(1)) || rows.last().is_some_and(|&r| r >= self.len()) {
            return None;
        }
        Some(self.try_subset(Some(rows), keep_ids, step))
    }

    /// Every row, with ids numbered from 1: [`Table::subset`] of all of them, without a list.
    pub(crate) fn renumbered<E>(&self, step: &mut dyn FnMut(usize) -> Result<(), E>) -> Result<Table, CopyStop<E>> {
        self.try_subset(None, false, step)
    }

    /// `rows`: `None` for all of them.
    fn try_subset<E>(
        &self,
        rows: Option<&[usize]>,
        keep_ids: bool,
        step: &mut dyn FnMut(usize) -> Result<(), E>,
    ) -> Result<Table, CopyStop<E>> {
        let mut out = Table { ncols: self.ncols, ..Table::default() };
        let mut copied = Copied::new(self.ncols)?;
        let mut id = 0u64;
        let mut next_id = || {
            id = id.saturating_add(1);
            id
        };
        let mut at = 0usize;
        for (part, bounds) in self.parts.iter().zip(self.starts.windows(2)) {
            let (start, end) = (bounds.first().copied().unwrap_or(0), bounds.get(1).copied().unwrap_or(0));
            let part_rows: Vec<usize>;
            let listed = match rows {
                Some(rows) => {
                    let from = at;
                    while rows.get(at).is_some_and(|&r| r < end) {
                        at += 1;
                    }
                    rows.get(from..at).unwrap_or(&[])
                }
                None => {
                    let mut all = reserved(end.saturating_sub(start))?;
                    all.extend(start..end);
                    part_rows = all;
                    &part_rows
                }
            };
            if listed.is_empty() {
                continue;
            }
            step(listed.len()).map_err(CopyStop::Step)?;
            if listed.len() == part.len() && part.cols.len() == self.ncols {
                copied.flush(&mut out.parts)?;
                let ids = if keep_ids {
                    Arc::clone(&part.ids)
                } else {
                    let mut ids = reserved(part.len())?;
                    ids.extend((0..part.len()).map(|_| next_id()));
                    Arc::new(ids)
                };
                out.parts.try_reserve(1)?;
                let mut cols = reserved(part.cols.len())?;
                cols.extend(part.cols.iter().cloned());
                out.parts.push(Part { ids, geoms: Arc::clone(&part.geoms), cols });
                continue;
            }
            // As many rows at a time as the part being gathered has room for.
            let mut rest = listed;
            while !rest.is_empty() {
                let (now, later) = rest.split_at(rest.len().min(PART.saturating_sub(copied.ids.len()).max(1)));
                copied.reserve(now.len())?;
                for &r in now {
                    let i = r.saturating_sub(start);
                    copied.ids.push(if keep_ids { part.ids.get(i).copied().unwrap_or_default() } else { next_id() });
                    copied.geoms.try_extend_from(&part.geoms, i..i.saturating_add(1))?;
                    for (k, col) in copied.cols.iter_mut().enumerate() {
                        col.push(part.cols.get(k).map(|c| c.try_cloned(i)).transpose()?.flatten().unwrap_or(Value::Null));
                    }
                }
                if copied.ids.len() >= PART {
                    copied.flush(&mut out.parts)?;
                }
                rest = later;
            }
        }
        copied.flush(&mut out.parts)?;
        out.starts.try_reserve_exact(out.parts.len().saturating_add(1))?;
        out.restart();
        Ok(out)
    }

    /// Adds one column holding `values` in row order; `values` must have one per row.
    pub(crate) fn push_column(&mut self, values: Vec<Value>) -> Result<(), Vec<Value>> {
        if values.len() != self.len() {
            return Err(values);
        }
        let mut it = values.into_iter();
        for p in &mut self.parts {
            let n = p.len();
            p.cols.push(Arc::new(Col::from_values(it.by_ref().take(n).collect())));
        }
        self.ncols = self.ncols.saturating_add(1);
        Ok(())
    }

    pub(crate) fn remove_column(&mut self, field: usize) -> bool {
        if field >= self.ncols {
            return false;
        }
        for p in &mut self.parts {
            if field < p.cols.len() {
                p.cols.remove(field);
            }
        }
        self.ncols -= 1;
        true
    }

    /// Replaces column `field` with `values`, one per row, returning the old values when `keep`.
    pub(crate) fn replace_column(
        &mut self,
        field: usize,
        values: Vec<Value>,
        keep: bool,
        copy: &mut dyn FnMut(usize),
    ) -> Result<Vec<Value>, Vec<Value>> {
        if values.len() != self.len() || field >= self.ncols {
            return Err(values);
        }
        if keep {
            crate::rows_copy::allocate(allocation_block(values.len().saturating_mul(size_of::<Value>())));
        }
        let mut old = Vec::with_capacity(if keep { values.len() } else { 0 });
        let mut it = values.into_iter();
        for p in &mut self.parts {
            let n = p.len();
            let new = Arc::new(Col::from_values(it.by_ref().take(n).collect::<Vec<_>>()));
            if let Some(c) = p.cols.get_mut(field) {
                let was = std::mem::replace(c, new);
                if !keep {
                    continue;
                }
                // Releasing old Undo steps can make this column unique before it is read;
                // decoding an encoded column into `Vec<Value>` also clones its dictionary text.
                if Arc::strong_count(&was) > 1 || was.is_encoded() {
                    copy(was.heap_payload_bytes(&allocation_block));
                }
                match Arc::try_unwrap(was) {
                    Ok(v) => old.extend(v.into_vec()),
                    Err(shared) => old.extend((0..shared.len()).filter_map(|i| shared.cloned(i))),
                }
            }
        }
        Ok(old)
    }

    /// Removes row `row`, moving the rows after it up.
    pub(crate) fn remove_row(&mut self, row: usize, copy: &mut dyn FnMut(usize)) -> Option<Feature> {
        let (p, i) = self.locate(row)?;
        let part = self.parts.get_mut(p)?;
        let f = part.feature(i)?;
        if part.len() == 1 {
            self.parts.remove(p);
        } else {
            make_mut(&mut part.ids, copy).remove(i);
            make_shapes_mut(&mut part.geoms, copy).remove(i);
            for c in &mut part.cols {
                make_dense_mut(c, copy).remove(i);
            }
        }
        // Merge at most one pair next to the edit, and only if it fits. Moving rows to
        // fill every gap would shift the rest of the layer on each scattered delete.
        let left = p.saturating_sub(1);
        if !self.merge_neighbors(left) && left != p {
            self.merge_neighbors(p);
        }
        self.restart();
        Some(f)
    }

    fn merge_neighbors(&mut self, at: usize) -> bool {
        let Some((left, [right, ..])) = self.parts.get_mut(at..).and_then(<[Part]>::split_first_mut) else { return false };
        left.len() + right.len() <= PART && left.fill_from(right)
    }

    /// Keeps the rows `keep` selects. Partly kept parts are rebuilt; the rows of each part move
    /// into the previous output part while both are owned and the rows fit, and wholly kept shared
    /// parts stay shared.
    pub(crate) fn retain(&mut self, keep: &[bool], copy: &mut dyn FnMut(usize)) {
        self.keep(keep, true, copy);
    }

    /// Removes the rows `keep` doesn't select, for an edit: only the parts that lose rows are
    /// rebuilt, and each is joined with a neighbor where the two fit in one part, as
    /// [`Table::remove_row`] joins them. The other parts stay as they are, their columns encoded.
    pub(crate) fn remove_unkept(&mut self, keep: &[bool], copy: &mut dyn FnMut(usize)) {
        self.keep(keep, false, copy);
    }

    /// Keeps the rows `keep` selects, filling every output part from the next (`fill`), or only
    /// joining a part that lost rows with a neighbor when both fit in one.
    fn keep(&mut self, keep: &[bool], fill: bool, copy: &mut dyn FnMut(usize)) {
        let parts = std::mem::take(&mut self.parts);
        let mut out: Vec<Part> = Vec::with_capacity(parts.len());
        // Whether each output part was rebuilt or took rows from the next.
        let mut changed: Vec<bool> = Vec::with_capacity(parts.len());
        let mut row = 0usize;
        let mut last_lost = false;
        for p in parts {
            let n = p.len();
            let k = keep.get(row..row.saturating_add(n)).unwrap_or(&[]);
            row = row.saturating_add(n);
            let count = k.iter().filter(|&&kept| kept).count();
            let lost = !k.is_empty() && count < n;
            let mut p = if k.is_empty() || count == n {
                p
            } else if count > 0 {
                let (part_ids, part_geoms, part_cols) = p.kept(k, count, copy);
                Part::of(part_ids, part_geoms, part_cols)
            } else {
                // Its neighbors meet: a short one may take the other's rows.
                last_lost = true;
                continue;
            };
            let mut joined = false;
            if let Some(left) = out.last_mut()
                && (fill || ((lost || last_lost) && left.len().saturating_add(p.len()) <= PART))
                && left.fill_from(&mut p)
            {
                joined = true;
                if let Some(c) = changed.last_mut() {
                    *c = true;
                }
            }
            if p.len() > 0 {
                out.push(p);
                changed.push(lost || joined);
                last_lost = lost;
            } else {
                last_lost |= lost;
            }
        }
        // A short output part can still hold almost a full part's capacity after
        // giving its prefix away. Trim the spare capacity in the owned buffers: of every short
        // part when filling, otherwise of those rebuilt or joined, leaving the others as they are.
        for (p, _) in out.iter_mut().zip(changed).filter(|(p, changed)| p.len() < PART / 2 && (fill || *changed)) {
            trim_buffer(&mut p.ids);
            // As `trim_buffer`: a smaller buffer refused, it keeps its spare room.
            if let Some(geoms) = Arc::get_mut(&mut p.geoms) {
                let _ = geoms.try_fit();
            }
            for c in &mut p.cols {
                trim_col_buffer(c);
            }
        }
        self.parts = out;
        self.restart();
    }

    pub(crate) fn truncate(&mut self, len: usize, copy: &mut dyn FnMut(usize)) {
        if len >= self.len() {
            return;
        }
        if let Some((p, i)) = self.locate(len) {
            self.parts.truncate(if i == 0 { p } else { p.saturating_add(1) });
            if let Some(part) = self.parts.get_mut(p) {
                make_mut(&mut part.ids, copy).truncate(i);
                make_shapes_mut(&mut part.geoms, copy).truncate(i);
                for c in &mut part.cols {
                    make_dense_mut(c, copy).truncate(i);
                }
            }
        }
        self.restart();
    }

    /// Gives `f` every row's id and geometry, built with its heights and measures, as features
    /// without values, a run of parts at a time, a run holding about `budget` bytes of geometry as
    /// stored (one part at least), with the position of the run's first row; puts back the
    /// geometry and ids it leaves, row by row, its heights and measures with a geometry of as many
    /// vertices ([`Shape::of_feature`]). A part's geometry another owner holds stays with it, and
    /// `copy` is told what is made in its place, for every such part before the first run is
    /// built, as a copy of them all would be (Undo history let go to make room is let go then).
    /// Each part's new geometry is kept aside until every run is done, then put in its place, so
    /// an error from `f` (a refusal or a Cancel) leaves the table as it was. What is held meanwhile is the
    /// geometry as stored, the geometry made from it, and one run of rows built.
    pub(crate) fn try_geometry_runs<E>(
        &mut self,
        copy: &mut dyn FnMut(usize),
        budget: usize,
        mut f: impl FnMut(&mut [Feature], usize) -> Result<(), E>,
    ) -> Result<(), E> {
        for p in &self.parts {
            if Arc::strong_count(&p.geoms) > 1 {
                copy(p.geoms.heap_bytes(&allocation_block));
            }
        }
        // Each part's new geometry, and its ids where `f` gave others.
        let mut made: Vec<(Shapes, Option<Vec<u64>>)> = Vec::with_capacity(self.parts.len());
        let (mut first, mut row) = (0usize, 0usize);
        while first < self.parts.len() {
            let (mut end, mut bytes) = (first, 0usize);
            while let Some(p) = self.parts.get(end) {
                if end > first && bytes >= budget {
                    break;
                }
                bytes = bytes.saturating_add(p.geoms.heap_bytes(&allocation_block));
                end += 1;
            }
            let run = self.parts.get(first..end).unwrap_or(&[]);
            let mut rows = Vec::with_capacity(run.iter().map(Part::len).fold(0, usize::saturating_add));
            for p in run {
                rows.extend(p.ids.iter().zip(p.geoms.iter()).map(|(id, shape)| {
                    let (geometry, zm) = Shape::into_feature(shape);
                    Feature { id: *id, geometry, attrs: Vec::new(), zm }
                }));
            }
            f(&mut rows, row)?;
            row = row.saturating_add(rows.len());
            let mut rows = rows.into_iter();
            for p in run {
                let n = p.len();
                let mut ids = Vec::with_capacity(n);
                let mut geoms = Shapes::default();
                for f in rows.by_ref().take(n) {
                    ids.push(f.id);
                    geoms.push(Shape::of_feature(f.geometry, f.zm));
                }
                geoms.fit();
                let ids = (ids.as_slice() != p.ids.as_slice()).then_some(ids);
                made.push((geoms, ids));
            }
            first = end;
        }
        for (p, (geoms, ids)) in self.parts.iter_mut().zip(made) {
            p.geoms = Arc::new(geoms);
            if let Some(ids) = ids {
                p.ids = Arc::new(ids);
            }
        }
        Ok(())
    }

    /// Calls `f` on field `field`'s value in each row, in order, to change it in place, copying
    /// the parts of the column another owner holds first. Every part is decoded to call `f` on its
    /// values, so each is typed or encoded again afterwards, changed or not, within `scratch`
    /// bytes (if given).
    pub(crate) fn each_value_mut<E>(
        &mut self,
        field: usize,
        copy: &mut dyn FnMut(usize),
        scratch: Option<usize>,
        mut f: impl FnMut(usize, &mut Value) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut row = 0usize;
        for p in &mut self.parts {
            let Some(c) = p.cols.get_mut(field) else { return Ok(()) };
            for v in make_dense_mut(c, copy).iter_mut() {
                f(row, v)?;
                row += 1;
            }
            // The values changed (a reader's text read as numbers, whole numbers as integers) are
            // stored as a reader's are, typed or encoded where that keeps less.
            Arc::make_mut(c).encode(scratch);
        }
        Ok(())
    }

    /// Types or encodes again field `field`'s chunks that this table alone holds and keeps as
    /// values, as a reader stores them: after writes that left them as values (a new field's
    /// Nulls, or text written over packed text), so the column keeps no more than a read one
    /// would. A chunk an Undo step or another copy shares is left as it is, so nothing is copied.
    pub(crate) fn pack_column(&mut self, field: usize) {
        for p in &mut self.parts {
            if let Some(col) = p.cols.get_mut(field).and_then(Arc::get_mut) {
                col.encode(None);
            }
        }
    }

    /// The rows as features, moving them out of parts nothing else holds.
    pub(crate) fn into_rows(self) -> Vec<Feature> {
        let mut out = Vec::with_capacity(self.len());
        for p in self.parts {
            let ids = Arc::unwrap_or_clone(p.ids);
            let mut cols: Vec<std::vec::IntoIter<Value>> =
                p.cols.into_iter().map(|c| Arc::unwrap_or_clone(c).into_vec().into_iter()).collect();
            // Rows kept whole are moved out of a part nothing else holds, copied out of a shared one.
            let (mut moved, mut copied);
            let shapes: &mut dyn Iterator<Item = Option<Shape>> = match Arc::try_unwrap(p.geoms) {
                Ok(owned) => {
                    moved = owned.into_shapes();
                    &mut moved
                }
                Err(shared) => {
                    copied = (0..shared.len()).map(move |i| shared.shape(i));
                    &mut copied
                }
            };
            for (id, shape) in ids.into_iter().zip(shapes) {
                let (geometry, zm) = Shape::into_feature(shape);
                out.push(Feature { id, geometry, attrs: cols.iter_mut().map(|c| c.next().unwrap_or(Value::Null)).collect(), zm });
            }
        }
        out
    }
}

// Both buffers passed the length and ownership checks, and the destination has room.
fn move_prefix<T: Clone>(left: &mut Arc<Vec<T>>, right: &mut Arc<Vec<T>>, take: usize) {
    Arc::make_mut(left).extend(Arc::make_mut(right).drain(..take));
}

fn trim_buffer<T>(buffer: &mut Arc<Vec<T>>) {
    if let Some(values) = Arc::get_mut(buffer)
        && values.len() < values.capacity() / 2
        && let Ok(mut smaller) = reserved(values.len())
    {
        smaller.append(values);
        *values = smaller;
    }
}

/// [`trim_buffer`] for a column; an encoded column was built to its size and is left as it is.
fn trim_col_buffer(buffer: &mut Arc<Col>) {
    if let Some(col) = Arc::get_mut(buffer)
        && !col.is_encoded()
    {
        let values = &mut col.dense;
        if values.len() < values.capacity() / 2
            && let Ok(mut smaller) = reserved(values.len())
        {
            smaller.append(values);
            *values = smaller;
        }
    }
}

fn reserved<T>(n: usize) -> Result<Vec<T>, TryReserveError> {
    let mut v = Vec::new();
    v.try_reserve_exact(n)?;
    Ok(v)
}

/// Makes room for one more row in a part's vector when it is full: double, as a vector grows, but
/// never past a part's [`PART`] rows, so a part topped up row by row holds no room it can't use.
fn grow<T>(v: &mut Vec<T>) -> &mut Vec<T> {
    if v.len() == v.capacity() {
        let want = grown_capacity(v.len());
        v.reserve_exact(want.saturating_sub(v.len()).max(1));
    }
    v
}

fn grown_capacity(len: usize) -> usize {
    len.saturating_mul(2).clamp(4, PART)
}

#[cfg(test)]
thread_local! {
    /// Refuses [`Table::try_reserve_geometry`] on this thread, as the system refusing the memory
    /// would.
    static REFUSE_GEOMETRY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// `Arc::make_mut`, telling `copy` the size of what it copies first when another owner shares it.
fn make_mut<'a, T: Clone + CellBytes>(v: &'a mut Arc<Vec<T>>, copy: &mut dyn FnMut(usize)) -> &'a mut Vec<T> {
    if Arc::strong_count(v) > 1 {
        copy(measured(v, &allocation_block));
    }
    Arc::make_mut(v)
}

/// The most rows of a part [`Table::write_part`] lays in their places one at a time, each moving
/// the rows after it along, before it builds the part again instead.
const SPLICED_ROWS: usize = 2;

/// [`make_mut`] for a part's geometry.
fn make_shapes_mut<'a>(v: &'a mut Arc<Shapes>, copy: &mut dyn FnMut(usize)) -> &'a mut Shapes {
    if Arc::strong_count(v) > 1 {
        copy(v.heap_bytes(&allocation_block));
    }
    Arc::make_mut(v)
}

fn make_col_mut<'a>(v: &'a mut Arc<Col>, copy: &mut dyn FnMut(usize)) -> &'a mut Col {
    if Arc::strong_count(v) > 1 {
        copy(v.measured(&allocation_block));
    }
    Arc::make_mut(v)
}

/// [`make_mut`] for a column that a structural edit changes (rows added, removed or moved): a
/// dictionary-encoded column is decoded first, so the edit is the dense `Vec<Value>` code, and the
/// part stays dense until the layer is read again. Decoding allocates the dense column, told to
/// `copy` when another owner shares the encoded one.
fn make_dense_mut<'a>(v: &'a mut Arc<Col>, copy: &mut dyn FnMut(usize)) -> &'a mut Vec<Value> {
    if v.is_encoded() {
        let bytes = v.decoded_bytes();
        if Arc::strong_count(v) > 1 {
            // Decoded straight from the shared column: no copy of the encoded one is made, so the
            // decoded bytes are all it allocates.
            copy(bytes);
            // Exactly as long as charged: a collect from `filter_map` would grow by doubling.
            let mut decoded = Vec::with_capacity(v.len());
            decoded.extend((0..v.len()).filter_map(|i| v.cloned(i)));
            *v = Arc::new(Col::dense(decoded));
        } else {
            crate::rows_copy::allocate(bytes);
        }
        return Arc::make_mut(v).make_dense();
    }
    make_col_mut(v, copy).make_dense()
}

/// [`kept_values`] for a column: an owned one is decoded if it is encoded and filtered in place;
/// a shared one copies only the kept values.
fn kept_col(col: Arc<Col>, keep: &[bool], count: usize, copy: &mut dyn FnMut(usize)) -> Vec<Value> {
    match Arc::try_unwrap(col) {
        Ok(owned) => {
            if owned.is_encoded() {
                crate::rows_copy::allocate(owned.decoded_bytes());
            }
            kept_values(Arc::new(owned.into_vec()), keep, count, copy)
        }
        Err(shared) => {
            let is_kept = |i: usize| keep.get(i).copied().unwrap_or(true);
            let kept = || (0..shared.len()).filter(|&i| is_kept(i));
            let bytes = allocation_block(count.saturating_mul(size_of::<Value>()));
            // Measured where the text is kept: packed text is copied only for the output.
            copy(kept().fold(bytes, |n, i| n.saturating_add(shared.heap_bytes_at(i, &allocation_block))));
            let mut out = Vec::with_capacity(count);
            out.extend(kept().filter_map(|i| shared.cloned(i)));
            out
        }
    }
}

fn kept_values<T: Clone + CellBytes>(values: Arc<Vec<T>>, keep: &[bool], count: usize, copy: &mut dyn FnMut(usize)) -> Vec<T> {
    let is_kept = |i: usize| keep.get(i).copied().unwrap_or(true);
    if Arc::strong_count(&values) > 1 {
        let bytes = values
            .iter()
            .enumerate()
            .filter(|(i, _)| is_kept(*i))
            .fold(allocation_block(count.saturating_mul(size_of::<T>())), |n, (_, v)| n.saturating_add(v.heap_bytes(&allocation_block)));
        copy(bytes);
    }
    match Arc::try_unwrap(values) {
        Ok(mut values) => {
            let mut indices = 0..;
            values.retain(|_| indices.next().is_some_and(is_kept));
            values
        }
        Err(shared) => {
            let mut out = Vec::with_capacity(count);
            out.extend(shared.iter().enumerate().filter(|(i, _)| is_kept(*i)).map(|(_, v)| v.clone()));
            out
        }
    }
}

pub(crate) fn measured<T: CellBytes>(v: &Vec<T>, block: &impl Fn(usize) -> usize) -> usize {
    v.iter().fold(block(vec_bytes(v)), |n, cell| n.saturating_add(cell.heap_bytes(block)))
}

pub(crate) trait CellBytes {
    fn heap_bytes(&self, block: &impl Fn(usize) -> usize) -> usize;
}

impl CellBytes for u64 {
    fn heap_bytes(&self, _block: &impl Fn(usize) -> usize) -> usize {
        0
    }
}

impl CellBytes for Value {
    fn heap_bytes(&self, block: &impl Fn(usize) -> usize) -> usize {
        match self {
            Value::Text(s) => block(s.capacity()),
            _ => 0,
        }
    }
}

impl CellBytes for Option<Geometry> {
    fn heap_bytes(&self, block: &impl Fn(usize) -> usize) -> usize {
        self.as_ref().map_or(0, |geometry| geometry.heap_bytes(block))
    }
}

impl CellBytes for Geometry {
    fn heap_bytes(&self, block: &impl Fn(usize) -> usize) -> usize {
        let ring = |r: &Vec<Coord>| block(vec_bytes(r));
        let parts = |p: &Vec<Vec<Coord>>| p.iter().fold(block(vec_bytes(p)), |n, r| n.saturating_add(ring(r)));
        match self {
            Geometry::Point(_) => 0,
            Geometry::MultiPoint(p) => ring(p),
            Geometry::Line(p) => parts(p),
            Geometry::Polygon(p) => p.iter().fold(block(vec_bytes(p)), |n, r| n.saturating_add(parts(r))),
        }
    }
}

/// The rows of a [`Table`] in order, each a position in its part.
#[derive(Clone)]
pub(crate) struct Rows<'a> {
    parts: &'a [Part],
    /// The next row from the front: its part and place in it.
    front: (usize, usize),
    /// One past the next row from the back.
    back: (usize, usize),
    left: usize,
}

impl<'a> Rows<'a> {
    pub(crate) fn new(t: &'a Table) -> Rows<'a> {
        let last = t.parts.len().saturating_sub(1);
        let back = (last, t.parts.last().map_or(0, Part::len));
        Rows { parts: &t.parts, front: (0, 0), back, left: t.len() }
    }
}

impl<'a> Iterator for Rows<'a> {
    type Item = (&'a Part, usize);

    #[inline]
    fn next(&mut self) -> Option<(&'a Part, usize)> {
        if self.left == 0 {
            return None;
        }
        let (p, i) = self.front;
        let part = self.parts.get(p)?;
        self.left -= 1;
        self.front = if i + 1 >= part.len() { (p + 1, 0) } else { (p, i + 1) };
        Some((part, i))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.left, Some(self.left))
    }
}

impl DoubleEndedIterator for Rows<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        if self.left == 0 {
            return None;
        }
        let (mut p, mut i) = self.back;
        if i == 0 {
            p = p.checked_sub(1)?;
            i = self.parts.get(p)?.len();
        }
        i -= 1;
        self.back = (p, i);
        self.left -= 1;
        Some((self.parts.get(p)?, i))
    }
}

impl ExactSizeIterator for Rows<'_> {}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(n: usize) -> Vec<Feature> {
        (0..n).map(|i| Feature::new(i as u64 + 1, None, vec![Value::Int(i as i64), Value::Text(format!("r{i}"))])).collect()
    }

    /// A row of `n` vertices along y = `at`, with heights and measures as asked.
    fn line_with(n: usize, at: f64, z: bool, m: bool) -> Option<Shape> {
        let line = Geometry::Line(vec![(0..n).map(|i| Coord::new(i as f64, at)).collect()]);
        if !z && !m {
            return Some(Shape::flat(line));
        }
        let values = |on: bool| on.then(|| (0..n).map(|i| i as f64 + at).collect());
        Some(Shape::with_zm(line, crate::Zm::new(values(z), values(m)).unwrap()).unwrap())
    }

    /// A reader's full part is fitted only where the largest smaller buffer fitting makes fits in
    /// what is left: with a budget that admits every push but not that copy, the read goes through
    /// within it, the part keeping its spare room; with room to spare, the part is fitted.
    #[test]
    fn a_full_part_is_fitted_only_within_the_budget() {
        let line = |i: usize| line_with(3, i as f64, false, false);
        let too_large = || crate::DataError::Format("too large".into());
        // With room to spare, what each push needs, and what fitting the full part holds beside it.
        let mut roomy = ReadBuilder::new(&[]);
        let mut most = 0;
        for i in 0..PART - 1 {
            let (needed, _) = roomy.needed(&roomy.growth(), line(i).as_ref(), &Vec::new());
            most = most.max(needed);
            roomy.push(i as u64 + 1, line(i), Vec::new(), usize::MAX, too_large).unwrap();
        }
        let last = PART - 1;
        let growth = roomy.growth();
        let (needed, payload) = roomy.needed(&growth, line(last).as_ref(), &Vec::new());
        most = most.max(needed);
        let held_at_fit = roomy.held + growth.added + payload;
        let mut full = (*roomy.table.parts.last().unwrap().geoms).clone();
        full.push(line(last));
        let peak = full.fit_peak_bytes(&allocation_block);
        assert!(peak > 0, "the full part has room to give back");
        let left = held_at_fit + peak - 1;
        assert!(most <= left, "every push fits the budget: {most} > {left}");
        let mut tight = ReadBuilder::new(&[]);
        for i in 0..PART {
            tight.push(i as u64 + 1, line(i), Vec::new(), left, too_large).unwrap();
        }
        assert!(tight.held_bytes() <= left, "{} > {left}", tight.held_bytes());
        let kept = &tight.table.parts.first().unwrap().geoms;
        assert_eq!(kept.fit_peak_bytes(&allocation_block), peak, "the spare room is kept");
        assert_eq!(tight.held_bytes(), held_at_fit, "and counted as it is");
        roomy.push(PART as u64, line(last), Vec::new(), usize::MAX, too_large).unwrap();
        assert_eq!(roomy.table.parts.first().unwrap().geoms.fit_peak_bytes(&allocation_block), 0, "fitted");
        assert!(roomy.held_bytes() < held_at_fit);
    }

    /// Rows of every layout a read meets, `ids` in order: none, lines with heights from row
    /// `heights_from` on (padded before), a line with measures, polygons with holes, points, and
    /// rows `whole` of so many vertices they are kept whole.
    fn mixed_read_rows(ids: std::ops::Range<usize>, heights_from: usize, whole: &[usize]) -> Vec<Feature> {
        let ring = |x: f64, d: f64| vec![Coord::new(x, 0.0), Coord::new(x + d, 0.0), Coord::new(x + d, d), Coord::new(x, 0.0)];
        ids.map(|i| {
            let at = i as f64;
            let shape = if whole.contains(&i) {
                line_with(1 << 16, at, i >= heights_from, false)
            } else {
                match i % 6 {
                    0 => None,
                    1 => line_with(3, at, i >= heights_from, false),
                    2 => line_with(4, at, false, false),
                    3 => Some(Shape::flat(Geometry::Polygon(vec![vec![ring(at, 4.0), ring(at + 1.0, 1.0)], vec![ring(at + 9.0, 1.0)]]))),
                    4 => line_with(2, at, false, true),
                    _ => Some(Shape::flat(Geometry::Point(Coord::new(at, at)))),
                }
            };
            Feature::with_shape(i as u64 + 1, shape, vec![Value::Int(i as i64)])
        })
        .collect()
    }

    /// Whether every geometry buffer of every part holds exactly its rows, with no spare room.
    fn exactly_held(t: &Table) -> bool {
        t.parts().iter().all(|p| p.geoms.fit_peak_bytes(&|bytes| bytes.saturating_add(1)) == 0)
    }

    /// A read batch reserves each part's geometry buffers at just what its rows take, so none is
    /// left with spare room to fit, whatever scratch it has, and the table holds no more than
    /// [`Table::held_bytes_for_rows`] admitted it on.
    #[test]
    fn a_read_batch_reserves_its_geometry_exactly() {
        let rows = || mixed_read_rows(0..PART + 50, 40, &[7, PART + 3]);
        let mut first = None;
        for scratch in [Some(0), None] {
            let mut t = Table::default();
            t.try_extend_read(rows(), 1, scratch).unwrap();
            assert!(exactly_held(&t), "{scratch:?}");
            assert!(t.bytes() <= Table::held_bytes_for_rows(&rows()), "{} over {}", t.bytes(), Table::held_bytes_for_rows(&rows()));
            let got = table_rows(&t);
            assert_eq!(got, rows());
            assert_eq!(*first.get_or_insert_with(|| got.clone()), got);
        }
    }

    /// A part filled over two batches, the second bringing the first heights, holds its rows as
    /// exactly as one filled by one batch, and as the rows read in one batch.
    #[test]
    fn a_part_filled_over_two_batches_reserves_its_geometry_exactly() {
        let all = || mixed_read_rows(0..PART + 50, PART / 2 + 10, &[7, PART - 2]);
        let mut t = Table::default();
        let mut rows = all();
        let later = rows.split_off(PART / 2 + 3);
        t.try_extend_read(rows, 1, Some(0)).unwrap();
        t.try_extend_read(later, 1, Some(0)).unwrap();
        assert!(exactly_held(&t));
        assert!(t.bytes() <= Table::held_bytes_for_rows(&all()), "{} over {}", t.bytes(), Table::held_bytes_for_rows(&all()));
        let mut whole = Table::default();
        whole.try_extend_read(all(), 1, Some(0)).unwrap();
        assert_eq!(table_rows(&t), table_rows(&whole));
        assert_eq!(table_rows(&t), all());
    }

    /// A batch is charged for what its rows do to the unfinished part they go in: the first
    /// heights there pad every vertex it has, and the largest buffer that grows is moved.
    #[test]
    fn a_read_batch_is_charged_for_the_part_it_fills() {
        let batch = |ids: std::ops::Range<usize>, n: usize, z: bool| {
            ids.map(|i| Feature::with_shape(i as u64 + 1, line_with(n, i as f64, z, false), Vec::new())).collect::<Vec<_>>()
        };
        let geometry = |t: &Table| t.parts().iter().map(|p| p.geoms.heap_bytes(&|n| n)).sum::<usize>();
        let vertices = 100 * 500;
        for (rows, moved) in [
            // The flat rows' vertices are moved to a larger buffer, and heights are made for them all.
            (batch(100..101, 2, true), vertices * size_of::<Coord>()),
            // Without heights, only the vertices are.
            (batch(100..101, 2, false), vertices * size_of::<Coord>()),
            // Past the end of the part, new parts begin again: no heights are padded there.
            (batch(100..PART, 2, true).into_iter().chain(batch(PART..PART + 9, 3, false)).collect(), vertices * size_of::<Coord>()),
        ] {
            let mut t = Table::default();
            t.try_extend_read(batch(0..100, 500, false), 0, Some(0)).unwrap();
            let (before, charged) = (geometry(&t), t.read_geometry_bytes(&rows));
            t.try_extend_read(rows, 0, Some(0)).unwrap();
            assert_eq!(charged, geometry(&t) - before + moved);
        }
    }

    /// The push that fills a part foretells the most fitting its vertices holds beside it.
    #[test]
    fn the_fit_a_full_part_makes_is_foretold() {
        let mut features = crate::Features::default();
        for i in 0..PART - 1 {
            features.try_push_row(Feature::with_shape(i as u64 + 1, line_with(3, i as f64, false, false), Vec::new())).unwrap();
        }
        let row = Feature::with_shape(PART as u64, line_with(3, 0.5, true, false), Vec::new());
        let mut full = (*features.table.parts().last().unwrap().geoms).clone();
        full.push(line_with(3, 0.5, true, false));
        let predicted = features.next_push_spare_bytes(0, row.geometry.as_ref(), row.zm());
        assert_eq!(predicted, full.fit_peak_bytes(&allocation_block));
        assert!(predicted > 0);
        features.try_push_row(row).unwrap();
        assert_eq!(features.tail_spare_bytes(), 0);
    }

    /// Heights (and measures) are charged as `put_values` makes their list, in row order: a row
    /// of no vertices given them before any vertex makes none, after one makes one.
    #[test]
    fn heights_are_charged_as_their_list_is_made() {
        let empty = || {
            let shape = Shape::with_zm(Geometry::Line(Vec::new()), crate::Zm::new(Some(Vec::new()), Some(Vec::new())).unwrap()).unwrap();
            Feature::with_shape(1, Some(shape), Vec::new())
        };
        let flat = |id: u64| Feature::with_shape(id, line_with(1_000, id as f64, false, false), Vec::new());
        let first: Vec<Feature> = std::iter::once(empty()).chain((2..12).map(flat)).collect();
        let last: Vec<Feature> = (2..12).map(flat).chain(std::iter::once(empty())).collect();
        let (estimate_first, estimate_last) = (Table::held_bytes_for_rows(&first), Table::held_bytes_for_rows(&last));
        let (held_first, held_last) = (Table::from_rows(first).bytes(), Table::from_rows(last).bytes());
        assert!(held_last >= held_first + 10_000 * 16, "after the vertices, the lists are made");
        assert!(estimate_first >= held_first && estimate_first < held_first + 10_000 * 8, "{estimate_first} vs {held_first}");
        assert!(estimate_last >= held_last, "{estimate_last} < {held_last}");
    }

    /// Rows kept whole are moved out of a part nothing else holds, and copied out of a shared one,
    /// whose other owner keeps its rows.
    #[test]
    fn rows_kept_whole_are_moved_out_of_an_owned_part() {
        let vertices_at = |t: &Table| match t.part_of(0).map(|(p, i)| p.geoms.vertices(i)) {
            Some(Err(Some(shape))) => match shape.geometry() {
                Geometry::Line(parts) => parts.first().map(|p| p.as_ptr()),
                _ => None,
            },
            _ => None,
        };
        let row = || Feature::with_shape(1, line_with(1 << 16, 0.0, true, false), vec![Value::Int(1)]);
        let owned = Table::from_rows(vec![row()]);
        let at = vertices_at(&owned).unwrap();
        let rows = owned.into_rows();
        assert_eq!(rows, vec![row()]);
        let moved = match rows.first().and_then(|f| f.geometry.as_ref()) {
            Some(Geometry::Line(parts)) => parts.first().map(|p| p.as_ptr()),
            _ => None,
        };
        assert_eq!(moved, Some(at), "moved, not copied");
        let shared = Table::from_rows(vec![row()]);
        let other = shared.clone();
        assert_eq!(shared.into_rows(), vec![row()]);
        assert_eq!(other.into_rows(), vec![row()], "the other owner keeps its rows");
    }

    /// A compaction that can't make room for the geometry it moves is skipped, with both parts as
    /// they were, whichever allocation is refused; one that can moves the rows, those kept whole
    /// and their heights and measures with them, as they were.
    #[test]
    fn a_refused_compaction_leaves_both_parts_as_they_were() {
        let left_rows = || {
            (0..PART - 3).map(|i| {
                let shape = match i {
                    0 => line_with(3, 0.0, false, false),
                    5 => line_with(4, 5.0, true, false),
                    _ => None,
                };
                (i as u64 + 1, shape, vec![Value::Int(i as i64)])
            })
        };
        let right_rows = || {
            [
                line_with(1 << 16, 1.0, true, true),
                None,
                line_with(2, 2.0, false, true),
                line_with(1, 3.0, true, false),
                line_with(5, 4.0, false, false),
            ]
            .into_iter()
            .enumerate()
            .map(|(i, shape)| (PART as u64 + i as u64, shape, vec![Value::Int(-(i as i64))]))
        };
        let rows = |p: &Part| (0..p.len()).map(|i| p.feature(i)).collect::<Vec<_>>();
        let (want_left, want_right) = {
            let all: Vec<_> = left_rows().chain(right_rows()).map(|(id, shape, attrs)| Feature::with_shape(id, shape, attrs)).collect();
            (all[..PART].to_vec(), all[PART..].to_vec())
        };
        let mut refused = 0;
        for left in 0.. {
            assert!(left < 100, "a compaction never went through");
            let mut l = Part::of_entries(left_rows(), 1);
            let mut r = Part::of_entries(right_rows(), 1);
            let (before_l, before_r) = (format!("{:?}", l.geoms), format!("{:?}", r.geoms));
            let (rows_l, rows_r) = (rows(&l), rows(&r));
            crate::shapes::TRIES_LEFT.with(|n| n.set(left));
            let moved = l.fill_from(&mut r);
            crate::shapes::TRIES_LEFT.with(|n| n.set(usize::MAX));
            if !moved {
                refused += 1;
                assert_eq!((rows(&l), rows(&r)), (rows_l, rows_r), "refused after {left}");
                assert_eq!((format!("{:?}", l.geoms), format!("{:?}", r.geoms)), (before_l, before_r), "refused after {left}");
                continue;
            }
            let got = |p: &Part| rows(p).into_iter().map(Option::unwrap).collect::<Vec<_>>();
            assert_eq!(got(&l), want_left);
            assert_eq!(got(&r), want_right);
            assert_eq!((l.ids.len(), r.ids.len()), (PART, 2));
            break;
        }
        assert!(refused > 0);
    }

    /// A row kept whole keeps its heights in its own entry, not in its part's list: the part's
    /// other rows aren't charged for heights, and the estimate stays at or above what the
    /// installed table holds.
    #[test]
    fn a_row_kept_whole_takes_no_list_of_heights() {
        let mut rows = vec![Feature::with_shape(1, line_with(1 << 16, 0.0, true, false), vec![])];
        rows.extend((2..12).map(|id| Feature::with_shape(id, line_with(1_000, id as f64, false, false), vec![])));
        let estimate = Table::held_bytes_for_rows(&rows);
        let held = Table::from_rows(rows).bytes();
        assert!(estimate >= held, "{estimate} < {held}");
        // Charging the flat rows for heights would add 8 bytes for each of their 10,000 vertices.
        assert!(estimate < held + 10_000 * 8, "{estimate} vs {held}");
    }

    /// The spare room after a push is foretold before it, the geometry's buffers included: rows
    /// laid flat with and without heights and measures, and one kept whole.
    #[test]
    fn the_spare_room_a_push_leaves_is_foretold() {
        let mut features = crate::Features::default();
        let shapes = [
            line_with(3, 0.0, false, false),
            None,
            line_with(40, 1.0, true, false),
            line_with(2, 2.0, false, true),
            line_with(1 << 16, 3.0, true, true),
        ];
        for (i, shape) in shapes.into_iter().cycle().take(23).enumerate() {
            let row = Feature::with_shape(i as u64 + 1, shape, vec![Value::Int(i as i64)]);
            let predicted = features.next_push_spare_bytes(1, row.geometry.as_ref(), row.zm());
            features.try_push_row(row).unwrap();
            assert_eq!(features.tail_spare_bytes(), predicted, "row {i}");
        }
    }

    /// Heights in one part are charged to that part's vertices only: a part without them keeps
    /// none, so its rows aren't charged for them, and the estimate stays at or above what the
    /// installed table holds.
    #[test]
    fn heights_are_charged_to_their_own_part() {
        let tall = crate::Shape::with_zm(Geometry::Point(Coord::new(1.0, 2.0)), crate::Zm::new(Some(vec![3.0]), None).unwrap()).unwrap();
        let mut rows = vec![Feature::with_shape(1, Some(tall), vec![])];
        rows.extend((2..=PART as u64).map(|id| Feature::new(id, None, vec![])));
        let line: Vec<Coord> = (0..60_000).map(|i| Coord::new(f64::from(i), 0.0)).collect();
        rows.push(Feature::new(PART as u64 + 1, Some(Geometry::Line(vec![line])), vec![]));
        let estimate = Table::held_bytes_for_rows(&rows);
        let held = Table::from_rows(rows).bytes();
        assert!(estimate >= held, "{estimate} < {held}");
        // Charging the line's part for heights too would add 8 bytes for each of its vertices.
        assert!(estimate < held + 60_000 * 8, "{estimate} vs {held}");
    }

    #[test]
    fn rows_differing_finds_rows_by_id_bit_by_bit() {
        let n = PART * 2 + 5;
        let row = |id: usize, a: Value, b: Value| Feature::new(id as u64, None, vec![a, b]);
        let mut source: Vec<Feature> = (0..n).map(|i| row(i, Value::Int(i as i64), Value::Float(f64::NAN))).collect();
        source[1].attrs = vec![Value::Int(1), Value::Float(0.0)];
        let before = Table::from_rows(source.clone());
        // Only the columns a join reads are kept, with no geometry.
        let seen = before.values_only(&[0, 1]);
        assert!(seen.parts().iter().all(|p| p.geoms.iter().all(|shape| shape.is_none())));
        assert!(Arc::ptr_eq(&seen.parts()[2].ids, &before.parts()[2].ids));
        assert!(Arc::ptr_eq(&seen.parts()[2].cols[1], &before.parts()[2].cols[1]));
        let both = [(0, 0), (1, 1)];
        assert_eq!(before.rows_differing(&seen, &both), Vec::<usize>::new());

        // NaN is itself and -0.0 isn't 0.0; a number of another type differs.
        source[1].attrs[1] = Value::Float(-0.0);
        source[PART + 3].attrs[0] = Value::Float((PART + 3) as f64);
        assert_eq!(Table::from_rows(source.clone()).rows_differing(&seen, &both), [1, PART + 3]);
        // Rows are found by id wherever they moved to, a removed one isn't listed and a new one is.
        source.reverse();
        source.remove(0);
        source.push(row(n + 7, Value::Int(0), Value::Null));
        assert_eq!(Table::from_rows(source.clone()).rows_differing(&seen, &both), [n - 5 - PART, n - 3, n - 1]);
        // A column compared with another one.
        assert_eq!(seen.rows_differing(&seen, &[(0, 1)]).len(), n);
    }

    #[test]
    fn rows_cross_parts_both_ways() {
        let t = Table::from_rows(rows(PART * 2 + 5));
        assert_eq!(t.parts().len(), 3);
        assert!(t.uniform);
        let ids: Vec<u64> = Rows::new(&t).filter_map(|(p, i)| p.ids.get(i).copied()).collect();
        assert_eq!(ids, (1..=(PART as u64 * 2 + 5)).collect::<Vec<_>>());
        let back: Vec<u64> = Rows::new(&t).rev().filter_map(|(p, i)| p.ids.get(i).copied()).collect();
        assert_eq!(back.first(), Some(&(PART as u64 * 2 + 5)));
        assert_eq!(back.len(), PART * 2 + 5);
        let mut both = Rows::new(&t);
        assert_eq!(both.len(), PART * 2 + 5);
        both.next();
        both.next_back();
        assert_eq!(both.len(), PART * 2 + 3);
    }

    #[test]
    fn deletes_repack_changed_parts_and_keep_the_rest_shared() {
        let mut t = Table::from_rows(rows(PART * 3));
        let before = t.clone();
        // Drop every other row of the first two parts.
        let keep: Vec<bool> = (0..PART * 3).map(|r| r >= PART * 2 || r % 2 == 0).collect();
        let mut copied = 0;
        t.retain(&keep, &mut |b| copied += b);
        assert_eq!(t.len(), PART * 2);
        assert_eq!(t.parts().len(), 2);
        assert!(t.uniform);
        assert!(copied > 0);
        assert!(Arc::ptr_eq(&t.parts()[1].cols[0], &before.parts()[2].cols[0]));
        assert_eq!(t.locate(PART), Some((1, 0)));
        assert_eq!(t.part_of(1).and_then(|(p, i)| p.ids.get(i).copied()), Some(3));
    }

    #[test]
    fn a_subset_shares_whole_parts_and_encodes_the_rows_it_copies() {
        // A low-cardinality column, so the copied rows can be encoded as a reader's are.
        let source: Vec<Feature> = rows(PART * 3 + 10)
            .into_iter()
            .map(|mut f| {
                f.attrs.push(Value::Text(format!("class {}", f.id % 3)));
                f
            })
            .collect();
        let t = Table::from_rows(source.clone());
        // Half the first part, all of the second, then the third's last row and the tail.
        let listed: Vec<usize> = (0..PART).step_by(2).chain(PART..PART * 2).chain(PART * 3 - 1..PART * 3 + 10).collect();
        let s = t.subset(&listed, false, &mut |_| Ok::<(), ()>(())).unwrap().unwrap();
        // Rows out of order, repeated or past the last are refused.
        for bad in [&[2, 1][..], &[1, 1], &[PART * 3 + 10]] {
            assert!(t.subset(bad, false, &mut |_| Ok::<(), ()>(())).is_none(), "{bad:?}");
        }
        assert_eq!(s.len(), listed.len());
        // Half a part copied, a part shared, one row copied, the short tail shared.
        assert_eq!(s.parts().iter().map(Part::len).collect::<Vec<_>>(), [PART / 2, PART, 1, 10]);
        // A whole part is shared, geometry and columns, and given new ids.
        for (whole, from) in [(&s.parts()[1], &t.parts()[1]), (&s.parts()[3], &t.parts()[3])] {
            assert!(Arc::ptr_eq(&whole.geoms, &from.geoms));
            assert!(whole.cols.iter().zip(&from.cols).all(|(a, b)| Arc::ptr_eq(a, b)));
            assert!(!Arc::ptr_eq(&whole.ids, &from.ids));
        }
        // The copied rows keep the low-cardinality column encoded.
        assert!(s.parts()[0].cols[2].is_encoded());
        let ids: Vec<u64> = Rows::new(&s).filter_map(|(p, i)| p.ids.get(i).copied()).collect();
        assert_eq!(ids, (1..=listed.len() as u64).collect::<Vec<_>>());
        for (row, &from) in listed.iter().enumerate() {
            let (p, i) = s.part_of(row).unwrap();
            assert_eq!(p.feature(i).unwrap().attrs, source[from].attrs, "row {row}");
        }
    }

    #[test]
    fn removing_whole_parts_does_not_charge_for_copies() {
        let original = Table::from_rows(rows(PART * 2));
        let mut truncated = original.clone();
        let mut deleted = original.clone();
        let mut bytes = 0;
        truncated.truncate(PART, &mut |n| bytes += n);
        let keep: Vec<bool> = (0..PART * 2).map(|row| row < PART).collect();
        deleted.retain(&keep, &mut |n| bytes += n);
        assert_eq!(bytes, 0);
        for table in [&truncated, &deleted] {
            assert_eq!(table.len(), PART);
            assert!(Arc::ptr_eq(&table.parts()[0].cols[0], &original.parts()[0].cols[0]));
        }
    }

    #[test]
    fn changed_parts_move_owned_values_into_the_packed_output() {
        // A flag in each part's first row, which the edit removes, keeps the text column as
        // values (not packed), whose text the kept rows move.
        let mut rows = rows(PART * 3);
        for f in rows.iter_mut().step_by(PART) {
            f.attrs[1] = Value::Bool(true);
        }
        let mut t = Table::from_rows(rows);
        let pointers: Vec<_> = t
            .parts()
            .iter()
            .filter_map(|part| {
                let Value::Text(text) = part.cols.get(1)?.get(1)? else { return None };
                Some(text.as_ptr())
            })
            .collect();
        let keep: Vec<bool> = (0..t.len()).map(|row| row % PART != 0).collect();
        t.retain(&keep, &mut |_| panic!("unshared storage must move"));
        assert_eq!(t.len(), 3 * (PART - 1));
        assert!(t.uniform);
        for (part, pointer) in pointers.into_iter().enumerate() {
            let (p, i) = t.part_of(part * (PART - 1)).unwrap();
            let Value::Text(text) = p.cols[1].get(i).expect("value") else { panic!("expected text") };
            assert_eq!(text.as_ptr(), pointer);
        }
    }

    #[test]
    fn reserved_batch_reuses_new_parts() {
        let mut t = Arc::new(Table::default());
        Arc::get_mut(&mut t).unwrap().add_columns(2, &Value::Null);
        Table::try_reserve_rows(&mut t, PART + 2).unwrap();
        Table::try_reserve_rows(&mut t, PART * 2 + 3).unwrap();
        let buffers = |p: &Part| {
            (
                p.ids.as_ptr(),
                p.ids.capacity(),
                p.geoms.kinds_ptr(),
                p.geoms.capacity(),
                p.cols.iter().map(|c| (c.as_ptr(), c.capacity())).collect::<Vec<_>>(),
            )
        };
        let reserved: Vec<_> = t.spare.iter().map(buffers).collect();
        assert_eq!(t.len(), 0);
        assert!(t.parts().is_empty());
        let t = Arc::get_mut(&mut t).unwrap();
        t.extend(rows(PART * 2 + 3), &mut |_| panic!("no rows are shared"));
        // The full parts keep their reserved ids and geometry, their columns encoded as they fill;
        // the last part keeps every reserved buffer.
        let rows_of = |b: &(*const u64, usize, *const u8, usize, Vec<(*const Value, usize)>)| (b.0, b.1, b.2, b.3);
        let filled: Vec<_> = t.parts().iter().map(buffers).collect();
        assert_eq!(filled.iter().map(rows_of).collect::<Vec<_>>(), reserved.iter().map(rows_of).collect::<Vec<_>>());
        assert!(t.parts()[..2].iter().all(|p| p.cols.iter().all(|c| c.is_encoded())));
        assert_eq!(filled.last(), reserved.last());
        assert!(t.spare.is_empty());
        assert!(t.uniform);
        assert_eq!(t.parts().iter().map(Part::len).collect::<Vec<_>>(), [PART, PART, 3]);
        assert_eq!(t.parts()[2].ids.last(), Some(&((PART * 2 + 3) as u64)));
        assert_eq!(t.parts()[2].cols[0].first(), Some(&Value::Int((PART * 2) as i64)));
    }

    #[test]
    fn widening_a_push_replaces_the_reservation() {
        let mut t = Arc::new(Table::default());
        Table::try_reserve_rows(&mut t, 2).unwrap();
        let t = Arc::get_mut(&mut t).unwrap();
        t.push(Feature::new(1, None, vec![Value::Int(7)]), &mut |_| {});
        t.push(Feature::new(2, None, vec![]), &mut |_| {});
        assert!(t.spare.is_empty());
        assert_eq!(t.parts()[0].cols[0].to_vec(), vec![Value::Int(7), Value::Null]);
    }

    #[test]
    fn reader_reserves_destination_columns() {
        let mut t = Table::default();
        assert!(t.try_extend_read(rows(1), usize::MAX, None).is_err());
        assert_eq!(t.len(), 0);
        let mut t = Table::default();
        t.try_extend_read(rows(PART - 1), 2, None).unwrap();
        t.try_extend_read(
            vec![Feature::new(5_000, None, vec![Value::Null, Value::Null, Value::Int(3)]), Feature::new(5_001, None, vec![])],
            3,
            None,
        )
        .unwrap();
        assert_eq!(t.len(), PART + 1);
        assert_eq!(t.parts()[0].cols[2].cloned(0), Some(Value::Null));
        assert_eq!(t.parts()[0].cols[2].cloned(PART - 1), Some(Value::Int(3)));
        assert_eq!(t.parts()[1].cols[2].to_vec(), vec![Value::Null]);
    }

    /// A table a reader grows a chunk at a time measures as it does whole, each full part
    /// measured once, and again from the start when a chunk widens it.
    #[test]
    fn a_table_grown_at_its_end_is_measured_as_a_whole() {
        let row = |i: usize, width: usize| {
            let attrs = (0..width).map(|k| if k == 0 { Value::Int(i as i64) } else { Value::Text(format!("t{}", i % 3)) });
            Feature::new(i as u64 + 1, Some(Geometry::Point(crate::Coord::new(i as f64, 0.0))), attrs.collect())
        };
        let (mut t, mut counted, mut next) = (Table::default(), Counted::default(), 0);
        for (n, width) in [(PART / 2, 2), (PART, 2), (PART + 7, 3), (3, 3)] {
            t.try_extend_read((next..next + n).map(|i| row(i, width)).collect(), width, None).unwrap();
            next += n;
            assert_eq!(t.bytes_counted(&mut counted), t.bytes());
        }
        assert_eq!(t.parts().iter().map(Part::len).collect::<Vec<_>>(), [PART, PART, PART / 2 + 10]);
    }

    #[test]
    fn changing_shared_text_charges_the_same_bytes_as_undo() {
        let mut t = Table::from_rows(vec![Feature::new(1, None, vec![Value::Text("a".into())])]);
        let snapshot = t.clone();
        let col = &snapshot.parts()[0].cols[0];
        let expected = crate::Piece::of(col).measure(allocation_block);
        let mut bytes = 0;
        t.set_value(0, 0, Value::Null, &mut |n| bytes += n);
        assert_eq!(bytes, expected);
        assert_eq!(col.to_vec(), vec![Value::Text("a".into())]);
    }

    #[test]
    fn column_replacement_charges_for_shared_text_and_preserves_the_snapshot() {
        let mut t = Table::from_rows(vec![Feature::new(1, None, vec![Value::Text("a".into())])]);
        let before = t.clone();
        let mut bytes = 0;
        let old = t.replace_column(0, vec![Value::Null], true, &mut |n| bytes += n).unwrap();
        assert_eq!(bytes, allocation_block(1));
        assert_eq!(old, vec![Value::Text("a".into())]);
        assert_eq!(before.parts()[0].cols[0].to_vec(), old);
        let snapshot = t.clone();
        t.replace_column(0, vec![Value::Int(2)], false, &mut |_| panic!("set does not copy the old column")).unwrap();
        assert_eq!(snapshot.parts()[0].cols[0].to_vec(), vec![Value::Null]);
    }

    #[test]
    fn a_short_part_in_the_middle_is_found_by_search() {
        let mut t = Table::from_rows(rows(PART * 2 + 3));
        t.remove_row(10, &mut |_| {});
        assert!(!t.uniform);
        assert_eq!(t.locate(PART - 1), Some((1, 0)));
        assert_eq!(t.locate(PART * 2 + 1), Some((2, 2)));
        assert_eq!(t.locate(PART * 2 + 2), None);
    }

    #[test]
    fn scattered_single_deletes_repack_neighbors() {
        let mut t = Table::from_rows(rows(4 * PART));
        for row in (0..t.len()).step_by(2).rev() {
            assert!(t.remove_row(row, &mut |_| panic!("unshared storage must move")).is_some());
        }
        assert_eq!(t.parts().len(), 2);
        assert!(t.uniform);
        let expected = rows(4 * PART).into_iter().skip(1).step_by(2);
        assert!(Rows::new(&t).filter_map(|(p, i)| p.feature(i)).eq(expected));
    }

    #[test]
    fn filtered_delete_packs_across_untouched_owned_parts() {
        let mut t = Table::from_rows(rows(4 * PART));
        let keep: Vec<_> = (0..t.len()).map(|row| row / PART % 2 == 1 || row % 2 == 1).collect();
        t.retain(&keep, &mut |_| panic!("unshared storage must move"));
        assert_eq!(t.parts().len(), 3);
        assert!(t.uniform);
        let expected = rows(4 * PART).into_iter().zip(keep).filter_map(|(row, keep)| keep.then_some(row));
        assert!(Rows::new(&t).filter_map(|(p, i)| p.feature(i)).eq(expected));
    }

    /// Removing rows for an edit rebuilds only the parts that lose rows: the others keep their
    /// storage, their numbers still typed, and a part left short joins a neighbor it fits with.
    #[test]
    fn an_edit_leaves_the_parts_that_lose_no_rows() {
        let layer = || {
            let mut t = Table::default();
            let rows = (0..5 * PART)
                .map(|i| Feature::new(i as u64 + 1, Some(Geometry::Point(Coord::new(i as f64, 0.0))), vec![Value::Int(i as i64)]));
            t.try_extend_read(rows.collect(), 1, None).unwrap();
            assert!(t.parts().iter().all(|p| p.cols.iter().all(|c| c.is_encoded())));
            t
        };
        let ids = |t: &Table| Rows::new(t).filter_map(|(p, i)| p.feature(i)).map(|f| f.id).collect::<Vec<_>>();
        // One row, and a few near it: the parts after keep their storage.
        for gone in [vec![PART + 7], vec![PART + 7, PART + 8, PART + 900]] {
            let mut t = layer();
            let stored = |t: &Table| t.parts().iter().map(|p| (Arc::as_ptr(&p.geoms), Arc::as_ptr(&p.cols[0]))).collect::<Vec<_>>();
            let before = stored(&t);
            let keep: Vec<bool> = (0..t.len()).map(|r| !gone.contains(&r)).collect();
            t.remove_unkept(&keep, &mut |_| panic!("unshared storage must move"));
            let after = stored(&t);
            assert_eq!(after.len(), 5);
            for p in [0, 2, 3, 4] {
                assert_eq!(after[p], before[p], "part {p}");
                assert!(t.parts()[p].cols[0].is_encoded(), "part {p}");
            }
            assert_eq!(t.parts()[1].len(), PART - gone.len());
            assert_eq!(ids(&t), (0..5 * PART).filter(|r| !gone.contains(r)).map(|r| r as u64 + 1).collect::<Vec<_>>());
        }
        // Most of two neighbors gone: what is left of them is one part.
        let mut t = layer();
        let keep: Vec<bool> = (0..t.len()).map(|r| !(PART + 10..3 * PART - 10).contains(&r)).collect();
        t.remove_unkept(&keep, &mut |_| panic!("unshared storage must move"));
        assert_eq!(t.parts().iter().map(Part::len).collect::<Vec<_>>(), [PART, 20, PART, PART]);
        assert_eq!(ids(&t), (0..5 * PART).filter(|&r| keep[r]).map(|r| r as u64 + 1).collect::<Vec<_>>());

        // A part wholly gone between two short ones: they meet, and join.
        let mut t = layer();
        let keep: Vec<bool> =
            (0..t.len()).map(|r| !(PART + 10..2 * PART).contains(&r) && !(3 * PART + 10..4 * PART).contains(&r)).collect();
        t.remove_unkept(&keep, &mut |_| panic!("unshared storage must move"));
        assert_eq!(t.parts().iter().map(Part::len).collect::<Vec<_>>(), [PART, 10, PART, 10, PART]);
        let left = ids(&t);
        let keep: Vec<bool> = (0..t.len()).map(|r| !(PART + 10..2 * PART + 10).contains(&r)).collect();
        t.remove_unkept(&keep, &mut |_| panic!("unshared storage must move"));
        assert_eq!(t.parts().iter().map(Part::len).collect::<Vec<_>>(), [PART, 20, PART]);
        assert_eq!(ids(&t), left.iter().enumerate().filter(|(r, _)| keep[*r]).map(|(_, id)| *id).collect::<Vec<_>>());
        // A short part the edit doesn't touch keeps its spare room: only those rebuilt or joined
        // are trimmed.
        let mut t = layer();
        for i in 0..10 {
            t.push(Feature::new(i + 1, Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Int(0)]), &mut |_| {});
        }
        let room = |t: &Table| t.parts().last().map(|p| (p.geoms.kinds_ptr(), p.geoms.fit_peak_bytes(&|b| b + 1), p.ids.capacity()));
        let before = room(&t);
        assert!(before.is_some_and(|(_, spare, _)| spare > 0), "{before:?}");
        let keep: Vec<bool> = (0..t.len()).map(|r| r != PART + 7).collect();
        t.remove_unkept(&keep, &mut |_| panic!("unshared storage must move"));
        assert_eq!(room(&t), before);
    }

    #[test]
    fn repacking_leaves_a_shared_short_neighbor_alone() {
        let mut single = Table::from_rows(rows(PART + 2));
        single.remove_row(0, &mut |_| {});
        let snapshot = single.clone();
        let mut filtered = single.clone();
        single.remove_row(0, &mut |_| {});
        let keep: Vec<_> = (0..filtered.len()).map(|row| row != 0).collect();
        filtered.retain(&keep, &mut |_| {});

        let shared = &snapshot.parts()[1];
        for table in [single, filtered] {
            assert_eq!(table.parts().len(), 2);
            let neighbor = &table.parts()[1];
            assert!(Arc::ptr_eq(&neighbor.ids, &shared.ids));
            assert!(Arc::ptr_eq(&neighbor.geoms, &shared.geoms));
            assert!(neighbor.cols.iter().zip(&shared.cols).all(|(col, shared)| Arc::ptr_eq(col, shared)));
        }
    }

    #[test]
    fn repacking_releases_a_short_remainders_spare_capacity() {
        let mut t = Table::from_rows(rows(2 * PART));
        let keep: Vec<_> = (0..t.len()).map(|row| row == 0 || row >= PART).collect();
        t.retain(&keep, &mut |_| panic!("unshared storage must move"));
        assert!(t.uniform);
        let tail = t.parts().last().unwrap();
        assert_eq!(tail.len(), 1);
        assert!(tail.ids.capacity() < PART / 2);
    }

    #[test]
    fn repacking_skips_a_part_with_a_short_column_before_moving_rows() {
        let mut left = Part::of_rows(rows(1).into_iter(), 2);
        let mut right = Part::of_rows(rows(2).into_iter(), 2);
        right.cols[1] = Arc::new(Col::dense(Vec::new()));

        assert!(!left.fill_from(&mut right));
        assert_eq!(left.ids.as_slice(), &[1]);
        assert_eq!(right.ids.as_slice(), &[1, 2]);
    }

    #[test]
    fn low_cardinality_columns_dictionary_encode_and_save_memory() {
        let n = PART;
        let rows: Vec<Feature> = (0..n)
            .map(|i| {
                Feature::new(
                    i as u64 + 1,
                    None,
                    vec![
                        Value::Int((i % 5) as i64),
                        Value::Text(format!("2020-01-{:02} - 2020-06-30", i % 22)),
                        Value::Int((i % 300) as i64),
                        Value::Int(i as i64),
                    ],
                )
            })
            .collect();
        let mut t = Table::from_rows(rows);
        let p = &t.parts()[0];
        assert!(matches!(p.cols[0].dict.as_deref(), Some(Dict::U8 { dict, idx, .. }) if dict.len() == 5 && idx.len() == n));
        assert!(matches!(p.cols[1].dict.as_deref(), Some(Dict::U8 { dict, idx, .. }) if dict.len() == 22 && idx.len() == n));
        assert!(matches!(p.cols[2].dict.as_deref(), Some(Dict::U16 { dict, idx, .. }) if dict.len() == 300 && idx.len() == n));
        // Distinct numbers: no dictionary is smaller than the numbers themselves.
        assert!(p.cols[3].dict.is_none() && p.cols[3].is_typed() && p.cols[3].len() == n);

        // Encoded text column must be much smaller than dense Value + per-row String heap.
        let dense_text_bytes = n * (size_of::<Value>() + 23);
        assert!(p.cols[1].bytes() * 10 < dense_text_bytes, "dict8 text bytes: {}", p.cols[1].bytes());

        // Edits to a dictionary column return the old value and keep values accurate.
        let old = t.set_value(17, 1, Value::Text("custom".into()), &mut |_| {});
        assert_eq!(old, Some(Value::Text("2020-01-17 - 2020-06-30".into())));
        assert_eq!(t.part_of(17).and_then(|(p, i)| p.cols[1].get(i)), Some(&Value::Text("custom".into())));
        // Setting a distinct value when Dict8 is full widens it to Dict16, keeping every row.
        let mut col = Col::from_values((0..PART).map(|i| Value::Int((i % 256) as i64)).collect());
        assert!(matches!(col.dict.as_deref(), Some(Dict::U8 { .. })));
        assert_eq!(col.set(0, Value::Int(999)), Some(Value::Int(0)));
        assert!(matches!(col.dict.as_deref(), Some(Dict::U16 { dict, .. }) if dict.len() == DICT8_MAX + 1));
        assert_eq!(col.get(0), Some(&Value::Int(999)));
        assert!((1..PART).all(|i| col.get(i) == Some(&Value::Int((i % 256) as i64))));
    }

    #[test]
    fn dictionary_encoding_preserves_float_sign_and_nan() {
        let mut vals = Vec::with_capacity(DICT_MIN_ROWS * 2);
        for i in 0..DICT_MIN_ROWS * 2 {
            vals.push(match i % 3 {
                0 => Value::Float(0.0),
                1 => Value::Float(-0.0),
                _ => Value::Float(f64::NAN),
            });
        }
        let col = Col::from_values(vals);
        assert!(matches!(col.dict.as_deref(), Some(Dict::U8 { dict, .. }) if dict.len() == 3));
        match col.get(0) {
            Some(Value::Float(f)) => assert!(f.is_sign_positive() && *f == 0.0),
            other => panic!("unexpected {other:?}"),
        }
        match col.get(1) {
            Some(Value::Float(f)) => assert!(f.is_sign_negative() && *f == 0.0),
            other => panic!("unexpected {other:?}"),
        }
        match col.get(2) {
            Some(Value::Float(f)) => assert!(f.is_nan()),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn structural_edits_decode_an_encoded_part_and_keep_its_rows() {
        let text = |i: usize| Value::Text(format!("cat_{}", i % 4));
        let table = |n: usize| Table::from_rows((0..n).map(|i| Feature::new(i as u64 + 1, None, vec![text(i)])).collect());
        let values = |t: &Table| (0..t.len()).map(|r| t.part_of(r).and_then(|(p, i)| p.cols[0].get(i).cloned())).collect::<Vec<_>>();
        let expected = |rows: &mut dyn Iterator<Item = usize>| rows.map(|i| Some(text(i))).collect::<Vec<_>>();

        // Removing a row from an owned part decodes it; a snapshot keeps its encoded column.
        let mut t = table(DICT_MIN_ROWS * 2);
        let snapshot = t.clone();
        assert!(t.parts()[0].cols[0].is_encoded());
        t.remove_row(0, &mut |_| {});
        assert!(!t.parts()[0].cols[0].is_encoded());
        assert!(snapshot.parts()[0].cols[0].is_encoded());
        assert_eq!(values(&t), expected(&mut (1..DICT_MIN_ROWS * 2)));
        assert_eq!(values(&snapshot), expected(&mut (0..DICT_MIN_ROWS * 2)));

        // Reserving and appending on a reader's encoded tail (no room left in it) decodes it.
        let fields = [crate::Field::new("kind", crate::FieldType::Text)];
        let mut builder = ReadBuilder::new(&fields);
        for i in 0..DICT_MIN_ROWS {
            builder.push_next(None, vec![text(i)], usize::MAX, || crate::DataError::Format("too large".into())).unwrap();
        }
        let mut t = builder.finish().table;
        assert!(t.parts()[0].cols[0].is_encoded());
        Table::try_reserve_rows(&mut t, 1).unwrap();
        Arc::get_mut(&mut t).unwrap().push(Feature::new(999, None, vec![text(DICT_MIN_ROWS)]), &mut |_| {});
        assert!(!t.parts()[0].cols[0].is_encoded());
        assert_eq!(values(&t), expected(&mut (0..=DICT_MIN_ROWS)));

        // Filtering and repacking two encoded parts gives the kept rows, dense.
        let mut packed = table(PART * 2);
        let keep: Vec<bool> = (0..PART * 2).map(|i| i != 0).collect();
        packed.retain(&keep, &mut |_| panic!("unshared storage must move"));
        assert!(packed.parts().iter().all(|p| !p.cols[0].is_encoded()));
        assert_eq!(values(&packed), expected(&mut (1..PART * 2)));
    }

    /// Rows a tool pushes one at a time are held as rows built whole are: each part they fill is
    /// encoded, so a wide output keeps what a layer read from a file keeps, and its values read back.
    #[test]
    fn pushed_rows_are_packed_as_rows_built_whole() {
        let row = |i: usize| {
            Feature::new(
                i as u64 + 1,
                None,
                vec![
                    Value::Int(i as i64),
                    Value::Text(format!("{i:06} MAIN ST")),
                    Value::Text(["A", "B", "C"][i % 3].into()),
                    Value::Float(i as f64 / 3.0),
                    if i.is_multiple_of(9) { Value::Null } else { Value::Text(format!("owner {i}")) },
                ],
            )
        };
        let n = PART * 2 + 7;
        let whole = Table::from_rows((0..n).map(row).collect());
        let mut pushed = Table::default();
        for i in 0..n {
            pushed.push(row(i), &mut |_| panic!("no rows are shared"));
        }
        let full = |t: &Table| t.parts().iter().take(2).fold(0usize, |b, p| b.saturating_add(p.bytes()));
        assert!(pushed.parts().iter().take(2).all(|p| p.cols.iter().all(|c| c.is_encoded())));
        assert_eq!(full(&pushed), full(&whole));
        // The short last part is still growing: it stays as values, so the next push is cheap.
        assert!(pushed.parts()[2].cols.iter().all(|c| !c.is_encoded()));
        assert_eq!(table_rows(&pushed), (0..n).map(row).collect::<Vec<_>>());
        // An edit to a packed row reads back.
        pushed.set_value(5, 1, Value::Text("changed".into()), &mut |_| {});
        assert_eq!(pushed.part_of(5).and_then(|(p, i)| p.cols[1].cloned(i)), Some(Value::Text("changed".into())));
    }

    /// `try_push_row` grows each part fallibly, packs full parts as `push` does, widens columns
    /// when a later row is wider, detaches a shared snapshot without copying its buffers, and
    /// predicts the unfinished part's spare capacity accurately, after a clone too.
    #[test]
    fn try_push_row_grows_fallibly_packs_full_parts_and_tracks_tail_spare() {
        let row = |i: usize| Feature::new(i as u64 + 1, None, vec![Value::Int(i as i64), Value::Text(["A", "B", "C"][i % 3].into())]);
        let n = PART + 5;
        let mut features = crate::Features::default();
        for i in 0..n {
            let predicted = features.next_push_spare_bytes(2, None, None);
            features.try_push_row(row(i)).unwrap();
            assert_eq!(features.tail_spare_bytes(), predicted, "row {i}");
        }
        assert_eq!(features.len(), n);
        assert!(features.table.parts()[0].cols.iter().all(|c| c.is_encoded()));
        assert!(features.table.parts()[1].cols.iter().all(|c| !c.is_encoded()));
        assert_eq!(table_rows(&features.table), (0..n).map(row).collect::<Vec<_>>());

        // Widening a shared table detaches the index and pads earlier rows with Null.
        let snapshot = features.clone();
        let wide = Feature::new((n + 1) as u64, None, vec![Value::Int(99), Value::Text("D".into()), Value::Bool(true)]);
        features.try_push_row(wide.clone()).unwrap();
        assert_eq!(snapshot.len(), n);
        assert_eq!(snapshot.width(), 2);
        assert_eq!(features.len(), n + 1);
        assert_eq!(features.width(), 3);
        assert_eq!(features.row(0).map(|r| r.value(2)), Some(ValueRef::Null));
        assert_eq!(features.row(n).map(|r| r.to_feature()), Some(wide));

        // So does a clone sharing the table: the next row starts a part of its own, of one row.
        let shared = features.clone();
        let predicted = features.next_push_spare_bytes(3, None, None);
        let after = Feature::new((n + 2) as u64, None, vec![Value::Int(1), Value::Text("E".into()), Value::Bool(false)]);
        features.try_push_row(after).unwrap();
        assert_eq!(features.tail_spare_bytes(), predicted, "after a clone");
        assert_eq!((shared.len(), features.len()), (n + 1, n + 2));

        // A wider row: an empty table's reservation is dropped, a short last part's new columns of
        // Null regrow it, and a last part a reservation grew keeps its longer buffers.
        let wider = |id: u64, k: usize| Feature::new(id, None, (0..k).map(|i| Value::Int(i as i64)).collect());
        let check = |features: &mut crate::Features, row: Feature, what: &str| {
            let predicted = features.next_push_spare_bytes(row.attrs.len(), row.geometry.as_ref(), row.zm());
            features.try_push_row(row).unwrap();
            assert_eq!(features.tail_spare_bytes(), predicted, "{what}");
        };
        let mut reserved = crate::Features::default();
        reserved.try_reserve_rows(2).unwrap();
        check(&mut reserved, wider(1, 3), "an empty table reserved, widened");
        let mut short = crate::Features::default();
        for i in 0..5 {
            check(&mut short, wider(i + 1, 2), "narrow");
        }
        check(&mut short, wider(6, 3), "a short last part, widened");
        let mut grown = crate::Features::default();
        for i in 0..5 {
            grown.try_push_row(wider(i + 1, 2)).unwrap();
        }
        grown.try_reserve_rows(100).unwrap();
        check(&mut grown, wider(6, 2), "a last part a reservation grew");
        check(&mut grown, wider(7, 3), "a last part a reservation grew, widened");
    }

    #[test]
    fn a_reader_encodes_its_parts() {
        let fields = [crate::Field::new("kind", crate::FieldType::Text)];
        let mut builder = ReadBuilder::new(&fields);
        let long = "x".repeat(1000);
        for _ in 0..PART {
            builder.push_next(None, vec![Value::Text(long.clone())], usize::MAX, || crate::DataError::Format("too large".into())).unwrap();
        }
        builder.push_next(None, vec![Value::Text(long.clone())], usize::MAX, || crate::DataError::Format("too large".into())).unwrap();
        let features = builder.finish();
        let full = &features.table.parts()[0].cols[0];
        assert!(full.is_encoded() && full.bytes() < PART * long.len() / 10, "{} bytes", full.bytes());
        assert_eq!(full.get(PART - 1), Some(&Value::Text(long.clone())));
        // The one-row tail is below the encoding threshold and stays dense.
        assert!(!features.table.parts()[1].cols[0].is_encoded());
    }

    /// Rows built in pieces of whole parts, each by a builder of its own, then joined, are held
    /// and counted as when they are pushed into one builder; a piece left short (rows a reader
    /// couldn't read) is finished as a full part is, and the rows after it start a part.
    #[test]
    fn rows_built_in_pieces_and_joined_are_held_as_pushed() {
        let fields = [crate::Field::new("kind", crate::FieldType::Text), crate::Field::new("n", crate::FieldType::Integer)];
        let text = |i: usize| Value::Text(format!("cat_{i}"));
        let row =
            |i: usize| (Some(Shape::flat(Geometry::Point(crate::Coord::new(i as f64, 0.0)))), vec![text(i % 50), Value::Int(i as i64)]);
        let too_large = || crate::DataError::Format("too large".into());
        let rows = PART * 5 + 17;
        let mut one = ReadBuilder::new(&fields);
        for i in 0..rows {
            let (g, attrs) = row(i);
            one.push(i as u64 + 1, g, attrs, usize::MAX, too_large).unwrap();
        }
        let mut joined = ReadBuilder::new(&fields);
        for piece in (0..rows).collect::<Vec<_>>().chunks(PART * 2) {
            let mut built = ReadBuilder::new(&fields);
            for &i in piece {
                let (g, attrs) = row(i);
                let (cost, encode) = built.push_cost(&g, &attrs);
                assert!(built.clone_cost_refused(i as u64 + 1, g.clone(), attrs.clone(), cost - 1), "a push past its cost is refused");
                // As a reader on a thread of its own, with room to encode a part it fills.
                built.push(i as u64 + 1, g, attrs, cost + encode, too_large).unwrap();
            }
            joined.append(built, usize::MAX, too_large).unwrap();
        }
        assert_eq!(joined.held_bytes(), one.held_bytes());
        let (one, joined) = (one.finish(), joined.finish());
        assert!(joined.table.uniform);
        assert_eq!(
            joined.table.parts().iter().map(Part::len).collect::<Vec<_>>(),
            one.table.parts().iter().map(Part::len).collect::<Vec<_>>()
        );
        assert!(joined == one);
        for (a, b) in joined.table.parts().iter().zip(one.table.parts()) {
            assert_eq!(
                a.cols.iter().map(|c| c.is_encoded()).collect::<Vec<_>>(),
                b.cols.iter().map(|c| c.is_encoded()).collect::<Vec<_>>()
            );
        }

        // A short piece: the rows after it start a part, and it is encoded.
        let mut joined = ReadBuilder::new(&fields);
        for piece in [0..PART - 100, PART..PART * 2] {
            let mut built = ReadBuilder::new(&fields);
            for i in piece {
                let (g, attrs) = row(i);
                built.push(i as u64 + 1, g, attrs, usize::MAX, too_large).unwrap();
            }
            joined.append(built, usize::MAX, too_large).unwrap();
        }
        let joined = joined.finish();
        assert_eq!(joined.table.parts().iter().map(Part::len).collect::<Vec<_>>(), [PART - 100, PART]);
        assert!(!joined.table.uniform);
        assert!(joined.table.parts()[0].cols[0].is_encoded());
        assert_eq!(joined.rows().nth(PART - 100).map(|r| r.id()), Some(PART as u64 + 1));

        // Past what is left, joining refuses and changes nothing.
        let mut built = ReadBuilder::new(&fields);
        let (g, attrs) = row(0);
        built.push(1, g, attrs, usize::MAX, too_large).unwrap();
        let mut into = ReadBuilder::new(&fields);
        let held = into.held_bytes();
        assert!(into.append(built, held, too_large).is_err());
        assert_eq!(into.held_bytes(), held);

        // A short dense text tail stays dense when `left` leaves room for the incoming parts but
        // not for encoding the tail beside them.
        let text_fields = [crate::Field::new("kind", crate::FieldType::Text)];
        let mut first = ReadBuilder::new(&text_fields);
        for i in 0..PART - 100 {
            let s = format!("unique_value_{i:06}_{}", "x".repeat(120));
            first.push(i as u64 + 1, None, vec![Value::Text(s)], usize::MAX, too_large).unwrap();
        }
        let mut second = ReadBuilder::new(&text_fields);
        for i in 0..PART {
            let s = format!("next_value_{i:06}_{}", "y".repeat(120));
            second.push((PART + i) as u64 + 1, None, vec![Value::Text(s)], usize::MAX, too_large).unwrap();
        }
        let tight = first.held_bytes() + second.held_bytes() + ReadBuilder::append_index_bound(1, 1);
        first.append(second, tight, too_large).unwrap();
        assert!(
            !first.table.parts()[0].cols[0].is_encoded(),
            "short tail must stay dense when encoding does not fit beside incoming parts"
        );

        // A filling row's own text payload is included in `push_cost`'s encode bound so encoding
        // still fits when the last row carries large distinct text.
        let mut big_last = ReadBuilder::new(&text_fields);
        for i in 0..PART - 1 {
            let s = format!("row_{i:05}");
            big_last.push(i as u64 + 1, None, vec![Value::Text(s)], usize::MAX, too_large).unwrap();
        }
        let last_attrs = vec![Value::Text("z".repeat(128 << 10))];
        let (cost, encode) = big_last.push_cost(&None, &last_attrs);
        assert!(encode > big_last.encode_bound(0));
        big_last.push(PART as u64, None, last_attrs, cost + encode, too_large).unwrap();
        assert!(big_last.table.parts()[0].cols[0].is_encoded());
    }

    /// A row refused for want of memory leaves the table as it was: a row after it with fewer
    /// values is stored at the table's width, in every path a push takes.
    #[test]
    fn a_refused_push_leaves_the_width_as_it_was() {
        let point = || Some(Shape::flat(Geometry::Point(Coord::new(1.0, 2.0))));
        let width = |t: &Table| t.parts().iter().map(|p| p.cols.len()).collect::<Vec<_>>();
        // An empty table of no columns, a table with rows, and one an Undo step shares.
        let mut filled = Table::default();
        filled.push(Feature::new(1, None, vec![]), &mut |_| {});
        for (what, base) in [("empty", Table::default()), ("with rows", filled)] {
            for shared in [false, true] {
                let mut table = Arc::new(base.clone());
                let step = shared.then(|| table.clone());
                REFUSE_GEOMETRY.with(|r| r.set(true));
                let refused = Table::try_push_entry(&mut table, 7, point(), vec![Value::Int(1)], &mut |_| {});
                REFUSE_GEOMETRY.with(|r| r.set(false));
                assert!(refused.is_err(), "{what}, shared {shared}");
                assert_eq!((table.ncols, table.len(), width(&table)), (base.ncols, base.len(), width(&base)), "{what}, shared {shared}");
                Table::try_push_entry(&mut table, 8, point(), vec![], &mut |_| {}).unwrap();
                assert_eq!(table.ncols, 0, "{what}, shared {shared}");
                assert!(table.parts().iter().all(|p| p.cols.len() == table.ncols), "{what}, shared {shared}: {:?}", width(&table));
                assert_eq!(table.len(), base.len() + 1);
                drop(step);
            }
        }
    }

    /// A reader counts a row with a geometry at what its part grows by, its row slots once, and
    /// needs room beside that for the geometry as it came while it is copied in, but not for a row
    /// kept whole, whose vectors move in.
    #[test]
    fn a_geometry_row_is_counted_as_its_part_grows_with_its_copy_beside_it() {
        let line = |n: usize| Some(Shape::flat(Geometry::Line(vec![(0..n).map(|i| Coord::new(i as f64, 0.0)).collect()])));
        let too_large = || crate::DataError::Format("too large".into());
        let part_bytes = |b: &ReadBuilder| {
            b.table
                .parts
                .last()
                .map_or(0, |p| allocation_block(p.ids.capacity() * size_of::<u64>()).saturating_add(p.geoms.heap_bytes(&allocation_block)))
        };
        let mut b = ReadBuilder::new(&[]);
        b.push(1, line(2), vec![], usize::MAX, too_large).unwrap();
        // Rows past the first part's first slots, and one of 65,536 vertices, kept whole.
        for (i, n) in [3, 5, 2, 9, 4, 7, 1 << 16, 6, 8].into_iter().enumerate() {
            let geometry = line(n);
            let (held, bytes) = (b.held_bytes(), part_bytes(&b));
            let (cost, _) = b.push_cost(&geometry, &vec![]);
            assert!(!b.clone_cost_refused(i as u64 + 2, geometry.clone(), vec![], cost), "row {i} fits its cost");
            assert!(b.clone_cost_refused(i as u64 + 2, geometry.clone(), vec![], cost - 1), "row {i} past its cost is refused");
            let shape = geometry.as_ref().map_or(0, |g| CellBytes::heap_bytes(g, &allocation_block));
            b.push(i as u64 + 2, geometry, vec![], cost, too_large).unwrap();
            assert_eq!(b.held_bytes() - held, part_bytes(&b) - bytes, "row {i} is counted at what its part grew by");
            let beside = cost - b.held_bytes();
            if n < 1 << 16 {
                assert!(beside >= shape, "row {i}'s geometry is counted while it is copied");
            } else {
                assert!(beside < shape, "a row kept whole is not counted again beside its vectors");
            }
        }
        assert!(matches!(b.table.parts[0].geoms.geometry(7), Some(Cow::Borrowed(_))), "kept whole");
    }

    impl ReadBuilder {
        /// Whether pushing the row into a copy of this builder within `left` is refused.
        fn clone_cost_refused(&self, id: u64, geometry: Option<Shape>, attrs: Vec<Value>, left: usize) -> bool {
            let mut copy = ReadBuilder {
                table: self.table.clone(),
                held: self.held,
                last_headroom: self.last_headroom,
                tail_payload: self.tail_payload,
            };
            copy.push(id, geometry, attrs, left, || crate::DataError::Format("too large".into())).is_err()
        }
    }

    /// A part of `n` rows whose one column holds `value(i)` in row `i`.
    fn column_of(n: usize, value: impl Fn(usize) -> Value) -> Table {
        Table::from_rows((0..n).map(|i| Feature::new(i as u64 + 1, None, vec![value(i)])).collect())
    }

    fn column_values(t: &Table) -> Vec<Value> {
        t.parts().iter().flat_map(|p| p.cols[0].to_vec()).collect()
    }

    #[test]
    fn number_chunks_are_typed_and_keep_a_third_of_their_values() {
        let ints = column_of(PART, |i| Value::Int(i as i64 * 7 - 3));
        let floats = column_of(PART, |i| Value::Float(i as f64 / 3.0));
        for (t, kept) in [(&ints, PART * 8), (&floats, PART * 8)] {
            let col = &t.parts()[0].cols[0];
            assert!(col.is_typed() && col.is_encoded());
            assert_eq!(col.bytes(), kept, "no bits when every row is set");
            assert!(col.bytes() * 3 <= values_bytes(&col.to_vec()), "a third of the values");
            assert_eq!(col.capacity(), 0, "a reservation decodes it first");
        }
        assert_eq!(column_values(&ints), (0..PART).map(|i| Value::Int(i as i64 * 7 - 3)).collect::<Vec<_>>());
        assert_eq!(column_values(&floats), (0..PART).map(|i| Value::Float(i as f64 / 3.0)).collect::<Vec<_>>());
        // Read through the view without making a value.
        assert_eq!(ints.parts()[0].cols[0].value(5), Some(ValueRef::Int(32)));
        assert_eq!(ints.parts()[0].cols[0].value(PART), None);

        // Floats keep their bits: signed zero, NaN and infinities.
        let odd = [-0.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY, f64::MIN_POSITIVE];
        let t = column_of(PART, |i| Value::Float(odd.get(i).copied().unwrap_or(i as f64)));
        let col = &t.parts()[0].cols[0];
        assert!(col.is_typed());
        assert!(odd.iter().enumerate().all(|(i, o)| matches!(col.value(i), Some(ValueRef::Float(f)) if f.to_bits() == o.to_bits())));
    }

    #[test]
    fn empty_rows_of_a_typed_chunk_read_null_through_its_bits() {
        let t = column_of(PART, |i| if i.is_multiple_of(3) { Value::Null } else { Value::Int(i as i64) });
        let col = &t.parts()[0].cols[0];
        assert!(col.is_typed());
        assert_eq!(col.bytes(), PART * 8 + PART / 8, "the numbers and a bit a row");
        assert!((0..PART).all(|i| col.value(i) == Some(if i.is_multiple_of(3) { ValueRef::Null } else { ValueRef::Int(i as i64) })));
        // An empty row isn't 0: a set 0 and an empty row stay apart.
        let mut t = t;
        assert_eq!(t.set_value(1, 0, Value::Int(0), &mut |_| {}), Some(Value::Int(1)));
        assert_eq!(t.set_value(2, 0, Value::Null, &mut |_| {}), Some(Value::Int(2)));
        assert_eq!(t.set_value(3, 0, Value::Int(9), &mut |_| {}), Some(Value::Null));
        let col = &t.parts()[0].cols[0];
        assert!(col.is_typed());
        assert_eq!(col.value(0), Some(ValueRef::Null));
        assert_eq!(col.value(1), Some(ValueRef::Int(0)));
        assert_eq!(col.value(2), Some(ValueRef::Null));
        assert_eq!(col.value(3), Some(ValueRef::Int(9)));

        // A chunk with every row set holds no bits until a row is emptied.
        let mut t = column_of(PART, |i| Value::Float(i as f64));
        assert_eq!(t.parts()[0].cols[0].bytes(), PART * 8);
        assert_eq!(t.set_value(PART - 1, 0, Value::Null, &mut |_| {}), Some(Value::Float((PART - 1) as f64)));
        let col = &t.parts()[0].cols[0];
        assert!(col.is_typed() && col.bytes() == PART * 8 + PART / 8);
        assert_eq!(col.value(PART - 1), Some(ValueRef::Null));
        assert_eq!(col.value(PART - 2), Some(ValueRef::Float((PART - 2) as f64)));

        // All empty: nothing to type, so the dictionary takes it.
        let empty = column_of(PART, |_| Value::Null);
        assert!(!empty.parts()[0].cols[0].is_typed());
    }

    #[test]
    fn a_chunk_with_a_value_of_another_type_keeps_its_values() {
        // Text among the numbers of one chunk: that chunk stays as values, the next is typed.
        let t = column_of(PART * 2, |i| if i == 10 { Value::Text("n/a".into()) } else { Value::Int(i as i64) });
        assert!(!t.parts()[0].cols[0].is_typed() && t.parts()[1].cols[0].is_typed());
        assert_eq!(t.parts()[0].cols[0].get(10), Some(&Value::Text("n/a".into())));
        // Integers and floats in one chunk aren't converted to one another.
        let mixed = column_of(PART, |i| if i.is_multiple_of(2) { Value::Int(i as i64) } else { Value::Float(i as f64) });
        assert!(!mixed.parts()[0].cols[0].is_typed());
        assert_eq!(mixed.parts()[0].cols[0].get(1), Some(&Value::Float(1.0)));
        assert_eq!(mixed.parts()[0].cols[0].get(2), Some(&Value::Int(2)));
    }

    #[test]
    fn a_write_of_another_type_promotes_its_chunk_alone() {
        let mut t = column_of(PART * 3, |i| Value::Int(i as i64));
        let snapshot = t.clone();
        let mut copied = 0;
        assert_eq!(t.set_value(PART + 5, 0, Value::Text("five".into()), &mut |n| copied += n), Some(Value::Int((PART + 5) as i64)));
        // The written chunk is copied once from the snapshot (its numbers) and then kept as values.
        assert_eq!(copied, snapshot.parts()[1].cols[0].measured(&allocation_block));
        let typed: Vec<bool> = t.parts().iter().map(|p| p.cols[0].is_typed()).collect();
        assert_eq!(typed, [true, false, true]);
        assert!(Arc::ptr_eq(&t.parts()[0].cols[0], &snapshot.parts()[0].cols[0]), "the other chunks stay shared");
        assert!(Arc::ptr_eq(&t.parts()[2].cols[0], &snapshot.parts()[2].cols[0]));
        let mut expected: Vec<Value> = (0..PART * 3).map(|i| Value::Int(i as i64)).collect();
        expected[PART + 5] = Value::Text("five".into());
        assert_eq!(column_values(&t), expected);
        // The snapshot an Undo step holds is unchanged and still typed.
        assert!(snapshot.parts().iter().all(|p| p.cols[0].is_typed()));
        assert_eq!(column_values(&snapshot), (0..PART * 3).map(|i| Value::Int(i as i64)).collect::<Vec<_>>());
        // A float written to an integer chunk is another type too: kept as written, not converted.
        assert_eq!(t.set_value(3, 0, Value::Float(2.5), &mut |_| {}), Some(Value::Int(3)));
        assert!(!t.parts()[0].cols[0].is_typed());
        assert_eq!(t.parts()[0].cols[0].get(3), Some(&Value::Float(2.5)));
    }

    #[test]
    fn structural_edits_and_appends_keep_typed_rows() {
        let value = |i: usize| if i.is_multiple_of(7) { Value::Null } else { Value::Float(i as f64) };
        let mut t = column_of(PART * 2, value);
        assert!(t.parts().iter().all(|p| p.cols[0].is_typed()));
        t.remove_row(1, &mut |_| {});
        let left: Vec<usize> = (0..PART * 2).filter(|&i| i != 1).collect();
        assert_eq!(column_values(&t), left.iter().map(|&i| value(i)).collect::<Vec<_>>());
        let keep: Vec<bool> = (0..t.len()).map(|i| i.is_multiple_of(2)).collect();
        t.retain(&keep, &mut |_| {});
        assert_eq!(column_values(&t), left.iter().step_by(2).map(|&i| value(i)).collect::<Vec<_>>());
        // Read batches type their parts too; appending to a typed tail decodes it first, and the
        // part a later batch completes is typed again.
        let ints = |range: std::ops::Range<usize>| -> Vec<Feature> {
            range.map(|i| Feature::new(i as u64 + 1, None, vec![Value::Int(i as i64)])).collect()
        };
        let mut read = Table::default();
        read.try_extend_read(ints(0..PART + 100), 1, None).unwrap();
        assert!(read.parts().iter().all(|p| p.cols[0].is_typed()));
        read.try_extend_read(vec![Feature::new(1, None, vec![Value::Null])], 1, None).unwrap();
        assert!(!read.parts()[1].cols[0].is_typed());
        read.try_extend_read(ints(PART + 101..PART * 2), 1, None).unwrap();
        assert!(read.parts()[1].cols[0].is_typed());
        let mut expected: Vec<Value> = (0..PART * 2).map(|i| Value::Int(i as i64)).collect();
        expected[PART + 100] = Value::Null;
        assert_eq!(column_values(&read), expected);
        // With no room to type them, a batch's numbers are kept as they are.
        let mut tight = Table::default();
        tight.try_extend_read(ints(0..PART), 1, Some(0)).unwrap();
        assert!(!tight.parts()[0].cols[0].is_typed());
    }

    #[test]
    fn values_changed_in_place_are_typed_again() {
        // A reader's whole floats read as integers (a dBASE Numeric field), and text read as numbers.
        let mut t = column_of(PART, |i| Value::Float(i as f64));
        t.each_value_mut(0, &mut |_| {}, None, |_, v| {
            if let Value::Float(f) = *v {
                *v = Value::Int(f as i64);
            }
            Ok::<(), ()>(())
        })
        .unwrap();
        assert!(t.parts()[0].cols[0].is_typed());
        assert_eq!(column_values(&t), (0..PART).map(|i| Value::Int(i as i64)).collect::<Vec<_>>());
    }

    /// Row `i` of the text tests: empty every 5th, Null every 7th, non-ASCII on the others.
    fn text_at(i: usize) -> Value {
        if i.is_multiple_of(7) {
            Value::Null
        } else if i.is_multiple_of(5) {
            Value::Text(String::new())
        } else {
            Value::Text(format!("Ŝtraße {i} 東"))
        }
    }

    #[test]
    fn text_chunks_are_packed_and_read_back() {
        let t = column_of(PART * 2, text_at);
        let first_text: usize = (0..PART).map(|i| if let Value::Text(s) = text_at(i) { s.len() } else { 0 }).sum();
        for (p, part) in t.parts().iter().enumerate() {
            let col = &part.cols[0];
            assert!(col.is_typed(), "part {p} is packed");
            // The text, an end a row and a bit a row in one box: no `Value` and no allocation a row.
            let text: usize = (0..PART).map(|i| if let Value::Text(s) = text_at(p * PART + i) { s.len() } else { 0 }).sum();
            assert_eq!(col.bytes(), size_of::<Packed>() + text + PART * 4 + PART / 8);
            assert_eq!((0..PART).map(|i| col.kept_bytes(i)).sum::<usize>(), col.bytes(), "each row's share adds up");
        }
        // Empty text and Null stay apart, through the bits.
        let col = &t.parts()[0].cols[0];
        assert_eq!(col.value(0), Some(ValueRef::Null));
        assert_eq!(col.value(5), Some(ValueRef::Text("")));
        assert_eq!(col.value(1), Some(ValueRef::Text("Ŝtraße 1 東")));
        assert_eq!(col.value(PART), None);
        assert_eq!(column_values(&t), (0..PART * 2).map(text_at).collect::<Vec<_>>());
        // Decoding it allocates a value a row and a copy of each text: what a structural edit
        // charges as its rebuild.
        let copies: usize =
            (0..PART).filter_map(|i| if let Value::Text(s) = text_at(i) { Some(allocation_block(s.len())) } else { None }).sum();
        assert_eq!(col.decoded_bytes(), column_buffer_bytes(PART) + copies);
        assert_eq!(col.rebuilt_bytes(), col.decoded_bytes());
        assert!(col.bytes() < first_text + PART * 8, "a third of the 24-byte values, whatever the text");

        // A chunk with every row set holds no bits; one of few distinct texts keeps a dictionary.
        let full = column_of(PART, |i| Value::Text(format!("{i:05}")));
        assert_eq!(full.parts()[0].cols[0].bytes(), size_of::<Packed>() + PART * 5 + PART * 4);
        let few = column_of(PART, |i| Value::Text(["MINNEAPOLIS", "ST PAUL"][i % 2].into()));
        assert!(few.parts()[0].cols[0].is_encoded() && !few.parts()[0].cols[0].is_typed());
    }

    #[test]
    fn a_text_chunk_with_a_value_of_another_type_keeps_its_values() {
        let t = column_of(PART * 2, |i| if i == 10 { Value::Int(10) } else { text_at(i) });
        assert!(!t.parts()[0].cols[0].is_typed() && t.parts()[1].cols[0].is_typed());
        assert_eq!(t.parts()[0].cols[0].get(10), Some(&Value::Int(10)));
        assert_eq!(t.parts()[0].cols[0].get(11), Some(&text_at(11)));
        let flags = column_of(PART, |i| if i == 3 { Value::Bool(true) } else { text_at(i) });
        assert!(!flags.parts()[0].cols[0].is_typed());
    }

    #[test]
    fn a_write_into_packed_text_promotes_its_chunk_alone() {
        let mut t = column_of(PART * 3, text_at);
        let snapshot = t.clone();
        // The text a row already holds, and a Null, are written in place: the chunk stays packed.
        assert_eq!(t.set_value(PART + 1, 0, text_at(PART + 1), &mut |_| {}), Some(text_at(PART + 1)));
        assert_eq!(t.set_value(PART + 2, 0, Value::Null, &mut |_| {}), Some(text_at(PART + 2)));
        assert!(t.parts()[1].cols[0].is_typed());
        assert_eq!(t.parts()[1].cols[0].value(2), Some(ValueRef::Null));
        // The Null row's text is still held, and still counted in the row's share.
        let col = &t.parts()[1].cols[0];
        assert_eq!((0..PART).map(|i| col.kept_bytes(i)).sum::<usize>(), col.bytes());
        // Other text keeps that chunk as values from then on, its rows unmoved.
        let mut copied = 0;
        assert_eq!(t.set_value(PART + 3, 0, Value::Text("ünïcode".into()), &mut |n| copied += n), Some(text_at(PART + 3)));
        assert_eq!(copied, 0, "the Null write made the chunk this table's own, so it is decoded in place");
        let typed: Vec<bool> = t.parts().iter().map(|p| p.cols[0].is_typed()).collect();
        assert_eq!(typed, [true, false, true]);
        assert!(Arc::ptr_eq(&t.parts()[0].cols[0], &snapshot.parts()[0].cols[0]), "the other chunks stay shared");
        assert!(Arc::ptr_eq(&t.parts()[2].cols[0], &snapshot.parts()[2].cols[0]));
        let mut expected: Vec<Value> = (0..PART * 3).map(text_at).collect();
        expected[PART + 2] = Value::Null;
        expected[PART + 3] = Value::Text("ünïcode".into());
        assert_eq!(column_values(&t), expected);
        // The snapshot an Undo step holds is unchanged and still packed.
        assert!(snapshot.parts().iter().all(|p| p.cols[0].is_typed()));
        assert_eq!(column_values(&snapshot), (0..PART * 3).map(text_at).collect::<Vec<_>>());
        // A write of other text into a shared packed chunk copies it once, then decodes it.
        let mut other = snapshot.clone();
        let mut copied = 0;
        assert_eq!(other.set_value(4, 0, Value::Text(String::new()), &mut |n| copied += n), Some(text_at(4)));
        assert_eq!(copied, snapshot.parts()[0].cols[0].measured(&allocation_block));
        assert_eq!(other.parts()[0].cols[0].cloned(4), Some(Value::Text(String::new())));
        // What a write to the column is charged covers that decode.
        let charged = snapshot.column_write_bytes(0, |p| p.measure(allocation_block));
        assert!(charged >= (0..3).map(|p| snapshot.parts()[p].cols[0].decoded_bytes()).sum::<usize>());
    }

    #[test]
    fn structural_edits_and_appends_keep_packed_text() {
        let mut t = column_of(PART * 2, text_at);
        t.remove_row(1, &mut |_| {});
        let left: Vec<usize> = (0..PART * 2).filter(|&i| i != 1).collect();
        assert_eq!(column_values(&t), left.iter().map(|&i| text_at(i)).collect::<Vec<_>>());
        let keep: Vec<bool> = (0..t.len()).map(|i| i.is_multiple_of(2)).collect();
        t.retain(&keep, &mut |_| {});
        assert_eq!(column_values(&t), left.iter().step_by(2).map(|&i| text_at(i)).collect::<Vec<_>>());
        // Read batches pack their parts, and the part a later batch completes is packed again.
        let texts =
            |range: std::ops::Range<usize>| -> Vec<Feature> { range.map(|i| Feature::new(i as u64 + 1, None, vec![text_at(i)])).collect() };
        let mut read = Table::default();
        read.try_extend_read(texts(0..PART + 100), 1, None).unwrap();
        assert!(read.parts().iter().all(|p| p.cols[0].is_typed()));
        read.try_extend_read(texts(PART + 100..PART * 2), 1, None).unwrap();
        assert!(read.parts()[1].cols[0].is_typed());
        assert_eq!(column_values(&read), (0..PART * 2).map(text_at).collect::<Vec<_>>());
        // A bounded read packs only what fits in what it has left.
        let mut tight = Table::default();
        tight.try_extend_read(texts(0..PART), 1, Some(PART * 4)).unwrap();
        assert!(!tight.parts()[0].cols[0].is_typed());
    }

    #[test]
    fn a_reader_types_its_number_parts() {
        let fields = [crate::Field::new("n", crate::FieldType::Integer)];
        let mut builder = ReadBuilder::new(&fields);
        for i in 0..PART + 70 {
            let v = if i == 3 { Value::Null } else { Value::Int(i as i64 * 1_000_003) };
            builder.push_next(None, vec![v], usize::MAX, || crate::DataError::Format("too large".into())).unwrap();
        }
        let features = builder.finish();
        let parts = features.table.parts();
        assert!(parts[0].cols[0].is_typed() && parts[1].cols[0].is_typed());
        assert_eq!(parts[0].cols[0].value(3), Some(ValueRef::Null));
        assert_eq!(features.value(PART + 69, 0), ValueRef::Int((PART as i64 + 69) * 1_000_003));
    }

    /// Packed storage that doesn't fit `budget` must not beat an affordable dictionary and leave
    /// the column dense.
    #[test]
    fn unaffordable_packed_text_does_not_reject_an_affordable_dictionary() {
        let make = || -> Vec<Value> {
            let mut values = Vec::with_capacity(PART);
            let mut big = String::new();
            big.reserve_exact(256 * 1024);
            for _ in 0..256 * 1024 {
                big.push('a');
            }
            values.push(Value::Text(big));
            for i in 0..999 {
                values.push(Value::Text(format!("{i:04}")));
            }
            values.resize_with(PART, || Value::Text(String::new()));
            values
        };
        let tight = Col::try_from_values(make(), Some(200 * 1024));
        assert!(tight.is_encoded() && !tight.is_typed(), "tight budget keeps the affordable dictionary");
        assert_eq!(tight.to_vec(), make());
        let packed = Col::try_from_values(make(), None);
        assert!(packed.is_typed(), "unbounded budget still prefers smaller packed text");
        assert_eq!(packed.to_vec(), make());
    }

    /// Row `i` of the yes/no tests: Null every 7th, yes every 3rd, no on the others.
    fn flag_at(i: usize) -> Value {
        if i.is_multiple_of(7) { Value::Null } else { Value::Bool(i.is_multiple_of(3)) }
    }

    /// The first and last instants a date-time can hold, in microseconds since 1970.
    fn first_and_last_micros() -> (i64, i64) {
        let day = 86_400_000_000;
        let first = i64::from(crate::Date::from_ymd(1, 1, 1).unwrap().days()) * day;
        let last = (i64::from(crate::Date::from_ymd(9999, 12, 31).unwrap().days()) + 1) * day - 1;
        (first, last)
    }

    /// Row `i` of the date tests: Null every 7th, the first and last days, and distinct days.
    fn day_at(i: usize) -> Value {
        match i {
            1 => Value::Date(crate::Date::from_ymd(1, 1, 1).unwrap()),
            2 => Value::Date(crate::Date::from_ymd(9999, 12, 31).unwrap()),
            _ if i.is_multiple_of(7) => Value::Null,
            _ => Value::Date(crate::Date::from_days(i as i64 * 3 - 6_000).unwrap()),
        }
    }

    /// Row `i` of the date-time tests: Null every 7th, the first and last instants, distinct
    /// instants to the microsecond; `zone(i)` gives each row's offset.
    fn moment_at(i: usize, zone: impl Fn(usize) -> Option<i16>) -> Value {
        let (first, last) = first_and_last_micros();
        let micros = match i {
            1 => first + 18 * 3_600_000_000,
            2 => last - 18 * 3_600_000_000,
            _ => 1_700_000_000_000_000 + i as i64 * 1_000_003,
        };
        if i.is_multiple_of(7) {
            return Value::Null;
        }
        let at = match zone(i) {
            Some(offset) => crate::DateTime::with_offset(micros, offset),
            None => crate::DateTime::local(micros),
        };
        Value::DateTime(at.unwrap())
    }

    fn table_rows(t: &Table) -> Vec<Feature> {
        (0..t.len()).filter_map(|i| t.part_of(i).and_then(|(p, j)| p.feature(j))).collect()
    }

    fn mixed_zone(i: usize) -> Option<i16> {
        [None, Some(0), Some(-1080), Some(1080), Some(345)][i % 5]
    }

    #[test]
    fn yes_no_chunks_keep_a_bit_a_row_and_null_apart_from_no() {
        let mut t = column_of(PART * 2, flag_at);
        for part in t.parts() {
            let col = &part.cols[0];
            assert!(col.is_typed());
            // A bit a row for the values and one for which rows are set, in one box.
            assert_eq!(col.bytes(), size_of::<Bits>() + PART / 8 + PART / 8);
            assert_eq!((0..PART).map(|i| col.kept_bytes(i)).sum::<usize>(), col.bytes(), "each row's share adds up");
            assert_eq!(col.rebuilt_bytes(), column_buffer_bytes(PART), "decoding allocates only the values");
        }
        assert_eq!(column_values(&t), (0..PART * 2).map(flag_at).collect::<Vec<_>>());
        let col = &t.parts()[0].cols[0];
        assert_eq!(
            (col.value(0), col.value(1), col.value(3)),
            (Some(ValueRef::Null), Some(ValueRef::Bool(false)), Some(ValueRef::Bool(true)))
        );
        assert_eq!(col.value(PART), None);
        // Null and no stay apart through the bits, both ways, and the chunk stays typed.
        assert_eq!(t.set_value(1, 0, Value::Null, &mut |_| {}), Some(Value::Bool(false)));
        assert_eq!(t.set_value(7, 0, Value::Bool(false), &mut |_| {}), Some(Value::Null));
        assert_eq!(t.set_value(8, 0, Value::Bool(true), &mut |_| {}), Some(Value::Bool(false)));
        let col = &t.parts()[0].cols[0];
        assert!(col.is_typed());
        assert_eq!(
            (col.value(1), col.value(7), col.value(8)),
            (Some(ValueRef::Null), Some(ValueRef::Bool(false)), Some(ValueRef::Bool(true)))
        );
        // Every row set: no bits until a row is emptied.
        let full = column_of(PART, |i| Value::Bool(i.is_multiple_of(2)));
        assert_eq!(full.parts()[0].cols[0].bytes(), size_of::<Bits>() + PART / 8);
        assert!(full.parts()[0].cols[0].bytes() * 100 < values_bytes(&full.parts()[0].cols[0].to_vec()));
        // A flag among numbers, or a number among flags, keeps that chunk's values.
        let other = column_of(PART * 2, |i| if i == 9 { Value::Int(9) } else { flag_at(i) });
        assert!(!other.parts()[0].cols[0].is_typed() && other.parts()[1].cols[0].is_typed());
        assert_eq!(other.parts()[0].cols[0].get(9), Some(&Value::Int(9)));
    }

    #[test]
    fn date_chunks_keep_their_days_and_date_times_their_zones() {
        let days = column_of(PART * 2, day_at);
        for part in days.parts() {
            let col = &part.cols[0];
            assert!(col.is_typed());
            assert_eq!(col.bytes(), PART * 4 + PART / 8, "4 bytes a row and a bit a row");
            assert_eq!((0..PART).map(|i| col.kept_bytes(i)).sum::<usize>(), col.bytes());
        }
        assert_eq!(column_values(&days), (0..PART * 2).map(day_at).collect::<Vec<_>>());
        let col = &days.parts()[0].cols[0];
        assert_eq!(col.value(1), Some(ValueRef::Date(crate::Date::from_ymd(1, 1, 1).unwrap())));
        assert_eq!(col.value(2), Some(ValueRef::Date(crate::Date::from_ymd(9999, 12, 31).unwrap())));
        assert_eq!(col.value(7), Some(ValueRef::Null));

        // One offset for the chunk: kept once, with the microseconds and the first and last instants.
        for zone in [None, Some(0), Some(-1080), Some(1080), Some(345)] {
            let same = column_of(PART, |i| moment_at(i, |_| zone));
            let col = &same.parts()[0].cols[0];
            assert!(col.is_typed());
            assert_eq!(col.bytes(), size_of::<Moments>() + PART * 8 + PART / 8);
            assert_eq!((0..PART).map(|i| col.kept_bytes(i)).sum::<usize>(), col.bytes());
            assert_eq!(column_values(&same), (0..PART).map(|i| moment_at(i, |_| zone)).collect::<Vec<_>>());
        }
        // Offsets that differ (and rows without one): 2 bytes a row more, each row's kept.
        let mixed = column_of(PART * 2, |i| moment_at(i, mixed_zone));
        let col = &mixed.parts()[0].cols[0];
        assert!(col.is_typed());
        assert_eq!(col.bytes(), size_of::<Moments>() + PART * 10 + PART / 8);
        assert_eq!((0..PART).map(|i| col.kept_bytes(i)).sum::<usize>(), col.bytes());
        assert_eq!(column_values(&mixed), (0..PART * 2).map(|i| moment_at(i, mixed_zone)).collect::<Vec<_>>());
        let (first, last) = first_and_last_micros();
        let Some(ValueRef::DateTime(at)) = col.value(1) else { panic!("row 1 is a date-time") };
        assert_eq!((at.micros(), at.offset()), (first + 18 * 3_600_000_000, Some(0)));
        let Some(ValueRef::DateTime(at)) = col.value(2) else { panic!("row 2 is a date-time") };
        assert_eq!((at.micros(), at.offset()), (last - 18 * 3_600_000_000, Some(-1080)));
        assert_eq!(col.rebuilt_bytes(), column_buffer_bytes(PART));

        // A date among date-times is another type: that chunk keeps its values.
        let other = column_of(PART * 2, |i| if i == 4 { day_at(4) } else { moment_at(i, mixed_zone) });
        assert!(!other.parts()[0].cols[0].is_typed() && other.parts()[1].cols[0].is_typed());
        assert_eq!(other.parts()[0].cols[0].get(4), Some(&day_at(4)));
    }

    #[test]
    fn writes_into_yes_no_and_date_chunks_stay_typed_or_promote_their_chunk_alone() {
        let zone = |_| Some(60);
        for (value, other, wrong) in [
            (&flag_at as &dyn Fn(usize) -> Value, Value::Bool(true), Value::Text("yes".into())),
            (&day_at, day_at(PART * 3 - 1), Value::DateTime(crate::DateTime::local(0).unwrap())),
            (&|i| moment_at(i, zone), moment_at(PART * 3 - 1, zone), moment_at(5, |_| Some(120))),
            (&|i| moment_at(i, mixed_zone), moment_at(5, |_| Some(-600)), day_at(5)),
        ] {
            let mut t = column_of(PART * 3, value);
            let snapshot = t.clone();
            // A value of the chunk's type, and a Null, are written in place.
            assert_eq!(t.set_value(PART + 5, 0, other.clone(), &mut |_| {}), Some(value(PART + 5)));
            assert_eq!(t.set_value(PART + 6, 0, Value::Null, &mut |_| {}), Some(value(PART + 6)));
            assert!(t.parts().iter().all(|p| p.cols[0].is_typed()));
            // Another type, or a date-time at another offset than the chunk keeps for all its rows,
            // keeps that chunk alone as values, copied once from the snapshot.
            let mut copied = 0;
            assert_eq!(t.set_value(2 * PART + 8, 0, wrong.clone(), &mut |n| copied += n), Some(value(2 * PART + 8)));
            assert_eq!(copied, snapshot.parts()[2].cols[0].measured(&allocation_block));
            let typed: Vec<bool> = t.parts().iter().map(|p| p.cols[0].is_typed()).collect();
            assert_eq!(typed, [true, true, false]);
            assert!(Arc::ptr_eq(&t.parts()[0].cols[0], &snapshot.parts()[0].cols[0]), "the other chunks stay shared");
            let mut expected: Vec<Value> = (0..PART * 3).map(value).collect();
            expected[PART + 5] = other;
            expected[PART + 6] = Value::Null;
            expected[2 * PART + 8] = wrong;
            assert_eq!(column_values(&t), expected);
            // The snapshot an Undo step holds is unchanged and still typed.
            assert!(snapshot.parts().iter().all(|p| p.cols[0].is_typed()));
            assert_eq!(column_values(&snapshot), (0..PART * 3).map(value).collect::<Vec<_>>());
            // What a write to the column is charged covers decoding each chunk.
            let charged = snapshot.column_write_bytes(0, |p| p.measure(allocation_block));
            assert!(charged >= (0..3).map(|p| snapshot.parts()[p].cols[0].decoded_bytes()).sum::<usize>());
        }
        // A Null into a chunk with every row set adds its bits, and the row reads Null.
        let mut full = column_of(PART, |i| Value::Date(crate::Date::from_days(i as i64).unwrap()));
        assert_eq!(full.set_value(9, 0, Value::Null, &mut |_| {}), Some(Value::Date(crate::Date::from_days(9).unwrap())));
        let col = &full.parts()[0].cols[0];
        assert!(col.is_typed() && col.bytes() == PART * 4 + PART / 8);
        assert_eq!((col.value(9), col.value(10)), (Some(ValueRef::Null), Some(ValueRef::Date(crate::Date::from_days(10).unwrap()))));
    }

    #[test]
    fn structural_edits_and_reads_keep_yes_no_and_date_rows() {
        let value = |i: usize| match i % 3 {
            0 => flag_at(i),
            1 => day_at(i),
            _ => moment_at(i, mixed_zone),
        };
        let row = |i: usize| Feature::new(i as u64 + 1, None, vec![flag_at(i), day_at(i), moment_at(i, mixed_zone), value(i)]);
        let mut t = Table::from_rows((0..PART * 2).map(row).collect());
        assert!(t.parts().iter().all(|p| p.cols[..3].iter().all(|c| c.is_typed()) && !p.cols[3].is_typed()));
        t.remove_row(1, &mut |_| {});
        let keep: Vec<bool> = (0..t.len()).map(|i| i.is_multiple_of(2)).collect();
        t.retain(&keep, &mut |_| {});
        let left: Vec<usize> = (0..PART * 2).filter(|&i| i != 1).step_by(2).collect();
        assert_eq!(table_rows(&t), left.iter().map(|&i| row(i)).collect::<Vec<_>>());
        // Read batches type their parts, and the part a later batch completes is typed again.
        let rows = |range: std::ops::Range<usize>| -> Vec<Feature> { range.map(row).collect() };
        let mut read = Table::default();
        read.try_extend_read(rows(0..PART + 100), 4, None).unwrap();
        assert!(read.parts().iter().all(|p| p.cols[..3].iter().all(|c| c.is_typed())));
        read.try_extend_read(rows(PART + 100..PART * 2), 4, None).unwrap();
        assert!(read.parts()[1].cols[..3].iter().all(|c| c.is_typed()));
        assert_eq!(table_rows(&read), rows(0..PART * 2));
        // With no room to type them, a batch's values are kept as they are.
        let mut tight = Table::default();
        tight.try_extend_read(rows(0..PART), 4, Some(0)).unwrap();
        assert!(tight.parts()[0].cols.iter().all(|c| !c.is_typed()));
    }
}
