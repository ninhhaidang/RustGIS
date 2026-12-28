//! A GeoJSON FeatureCollection read whole from its file a feature at a time, for a file too large
//! to hold as text ([`super::max_bytes`]): the same reader as [`super::read_geojson`], fed from the
//! file. The first pass reads each feature's text from the file, keeps its place and builds the
//! schema (and the columns, while their types hold); a second pass, when one is needed, reads the
//! features again from their places. What is held is limited by the whole-read budget
//! ([`crate::source::read_budget`]) instead of the file's size: the root members, the places, the
//! schema, the columns, and the one feature being read.

use std::cell::Cell;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use std::rc::Rc;

use serde::de::{DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde_json::value::RawValue;
use serde_json::{Map, Value as Json};

use super::{CollectionScan, CollectionSummary, FeatureMembers, FeatureSink, GeoJsonBudget, GeoJsonRow, GeoJsonTakes, allocation_block};
use crate::{DataError, Dataset, ReadReport, Result};

/// Bytes read ahead from the file.
const BUFFER: usize = 1 << 20;

/// Reads the GeoJSON FeatureCollection at `path` whole, named `name`; for an import (`import`), a
/// feature's GeometryCollection of several types is read too, as [`super::read_geojson_for_import`]
/// does, by reading the file once more.
pub(crate) fn read(path: &Path, name: &str, import: bool) -> Result<(Dataset, ReadReport)> {
    // Held until the rows are returned, so a read starting meanwhile plans for what is left.
    let reserved = crate::source::read_budget::reserve();
    let limit = usize::try_from(reserved.bytes()).unwrap_or(usize::MAX);
    let budget = GeoJsonBudget { paste: None, max_limit: None, file: Some(limit) };
    let refusal = || DataError::Format(crate::source::whole_read_refusal_of(&path.to_string_lossy(), reserved.bytes(), reserved.cap()));
    // What all of it needs, judged from how far into the file it was refused (#4678 B7).
    let needed = Cell::new(None);
    let said = |e: DataError| match (needed.get(), &e) {
        _ if !is_budget_refusal(&e) => e,
        // What the reader's refusal says all of it needs, after the budget's own words.
        (_, DataError::Format(text)) if let Some(at) = text.find(crate::source::NEED_SAID) => {
            DataError::Format(format!("{}{}", refusal(), &text[at..]))
        }
        (Some(need), _) => crate::source::needing(refusal(), need),
        (None, _) => refusal(),
    };
    let (ds, report, skipped_collection) = read_within(path, name, budget, false, &needed).map_err(said)?;
    if !import || !skipped_collection {
        return Ok((ds, report));
    }
    // As a read from text: the collections read too when they fit, else the read without them.
    drop((ds, report));
    // Its refusal is never said, so what it needs isn't kept for the next read's.
    match read_within(path, name, budget, true, &Cell::new(None)) {
        Err(DataError::Cancelled) => Err(DataError::Cancelled),
        Err(_) => read_within(path, name, budget, false, &needed).map(|(ds, report, _)| (ds, report)).map_err(said),
        Ok((ds, report, _)) => Ok((ds, report)),
    }
}

/// Whether `e` is the reader's refusal for its memory limit, said instead as the whole-read
/// budget's, which says how to change it.
fn is_budget_refusal(e: &DataError) -> bool {
    let DataError::Format(text) = e else { return false };
    // Its own words, before what all of it needs ([`crate::source::needing`]).
    let text = text.split(crate::source::NEED_SAID).next().unwrap_or_default();
    text.ends_with("exceed the planned memory; use fewer fields or split the file")
        || text.ends_with("the reader's working data exceed the memory budget; use fewer fields or split the file")
        || (text.contains("more than the") && text.contains("MiB planned for a file read into memory"))
}

/// `needed` is set to what the whole file needs when the first pass is refused for the budget,
/// judged from how far into the file it got.
fn read_within(
    path: &Path,
    name: &str,
    budget: GeoJsonBudget,
    collections: bool,
    needed: &Cell<Option<crate::source::Need>>,
) -> Result<(Dataset, ReadReport, bool)> {
    let limit = budget.limit();
    let mut file = crate::provenance::open(path)?;
    let version = crate::provenance::FileVersion::of(&file.metadata()?);
    let len = version.len();
    crate::progress::begin(usize::try_from(len).unwrap_or(usize::MAX));
    let summary = CollectionSummary { takes: GeoJsonTakes { collections, ..Default::default() }, ..Default::default() };
    let mut scan = CollectionScan { limit, summary, ..CollectionScan::default() };
    // A CityJSON model named .json, which is read whole: refused by its size, as before, with the
    // way to open it. Told by its root "type" member, even when a later member passes the budget.
    let city = || {
        let refused = super::file_too_large(&path.to_string_lossy(), len, super::max_bytes());
        DataError::Format(format!("{refused} It is a CityJSON model: renamed .city.json, it opens as one, within the same limit."))
    };
    let mut city_json = false;
    let (rest, members) = {
        let cursor = Cursor::default();
        let input = Capped { inner: BufReader::with_capacity(BUFFER, &mut file), cursor: cursor.clone(), paced: 0 };
        let mut de = serde_json::Deserializer::from_reader(input);
        let mut failure = None;
        let read = Top { scan: &mut scan, failure: &mut failure, cursor: cursor.clone(), city_json: &mut city_json }.deserialize(&mut de);
        let read = read.and_then(|rest| de.end().map(|()| rest));
        match (read, failure) {
            (_, Some(error)) if city_json && is_budget_refusal(&error) => return Err(city()),
            (_, Some(error)) => {
                // Root members too large by themselves come after every feature, or before any:
                // how far the file was read says nothing of what the features need.
                if is_budget_refusal(&error) && scan.root_bytes <= limit {
                    let fixed = scan.root_bytes as u64;
                    let held = scan.held().saturating_sub(scan.root_bytes) as u64;
                    let read = cursor.read.get();
                    if crate::source::judged_total(held, fixed, read, len).is_some_and(|all| all > limit as u64) {
                        needed.set(Some(crate::source::Need::Judged { held, fixed, read, of: len }));
                    }
                }
                return Err(error);
            }
            (Err(_), None) if cursor.past.get() && city_json => return Err(city()),
            (Err(_), None) if cursor.past.get() => return Err(one_too_large(name)),
            (Err(_), None) if crate::progress::check().is_err() => return Err(DataError::Cancelled),
            (Err(e), None) => return Err(DataError::Format(format!("GeoJSON: {e}"))),
            (Ok(rest), None) => rest,
        }
    };
    match rest.get("type").and_then(Json::as_str) {
        Some("FeatureCollection") => {}
        Some("CityJSON") => return Err(city()),
        // Read whole as one value, which the file's size limit keeps within memory.
        Some(kind) => {
            return Err(DataError::Format(format!(
                "{}: a GeoJSON document of type \"{}\" (not a FeatureCollection) is read whole, so at most {} MiB on this computer; it is {} MiB. Save it as a FeatureCollection to open it",
                path.display(),
                super::clip(kind),
                super::max_bytes() >> 20,
                len.div_ceil(1 << 20)
            )));
        }
        None if len > super::max_bytes() => {
            return Err(DataError::Format(super::file_too_large(&path.to_string_lossy(), len, super::max_bytes())));
        }
        None => return Err(DataError::Format("GeoJSON: missing \"type\"".into())),
    }
    // Refused for the budget partway through the features: what all of them need, judged from
    // what the scan held before it was refused.
    if scan.refused.is_some() {
        let (held, fixed, read, of) = (scan.refused_held as u64, scan.refused_root as u64, scan.refused_after as u64, scan.seen as u64);
        if crate::source::judged_total(held, fixed, read, of).is_some_and(|all| all > limit as u64) {
            needed.set(Some(crate::source::Need::Judged { held, fixed, read, of }));
        }
    }
    version.check(&file, "GeoJSON")?;
    super::finish_collection(name, &rest, members, scan, budget, |ranges, room| {
        let total = ranges.iter().fold(0usize, |n, (start, end)| n.saturating_add(end.saturating_sub(*start)));
        crate::progress::begin(total);
        let features = ranges.len();
        SecondPass { file: BufReader::with_capacity(BUFFER, file), version, at: None, ranges: ranges.into_iter(), room, limit, features }
    })
}

/// The refusal of a feature or root member longer than the read's whole limit.
fn one_too_large(name: &str) -> DataError {
    DataError::Format(format!("{name}: the expanded GeoJSON features exceed the planned memory; use fewer fields or split the file"))
}

/// How far the first pass has read, and the byte past which it may not read now: one feature or
/// root member past what the read has left is refused partway, not held whole.
#[derive(Clone, Default)]
struct Cursor {
    read: Rc<Cell<u64>>,
    budget: Rc<Cell<Option<u64>>>,
    in_value: Rc<Cell<bool>>,
    past: Rc<Cell<bool>>,
}

impl Cursor {
    /// Lets the next value read take at most `room` bytes of text, not counting unbuffered
    /// leading white space and separators skipped before the value starts.
    fn allow(&self, room: usize) {
        self.budget.set(Some(room as u64));
        self.in_value.set(false);
    }

    fn clear(&self) {
        self.budget.set(None);
        self.in_value.set(false);
    }
}

/// Bytes read between looks at Cancel inside [`Capped::read`], including trailing white space.
const CANCEL_PACE: usize = 1 << 16;

/// The file as the first pass reads it. Serde takes a byte at a time and looks at most one ahead,
/// which it doesn't after a value's last byte, so the count after a feature is where it ends.
struct Capped<R> {
    inner: R,
    cursor: Cursor,
    paced: usize,
}

impl<R: Read> Read for Capped<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let read = self.cursor.read.get();
        let budget = self.cursor.budget.get();
        let in_value = self.cursor.in_value.get();
        let slice = match budget {
            Some(0) if in_value => {
                self.cursor.past.set(true);
                return Err(std::io::Error::other("a GeoJSON value past the memory left for the read"));
            }
            Some(left) if in_value => {
                let room = usize::try_from(left).unwrap_or(usize::MAX).min(buf.len());
                buf.get_mut(..room).unwrap_or_default()
            }
            // Before the value starts, inspect one byte at a time so unbuffered JSON white space
            // and separators skipped by serde_json don't spend the value's room.
            Some(_) => buf.get_mut(..1).unwrap_or_default(),
            None => buf,
        };
        let n = self.inner.read(slice)?;
        self.cursor.read.set(read.saturating_add(n as u64));
        self.paced = self.paced.saturating_add(n);
        if self.paced >= CANCEL_PACE {
            self.paced = 0;
            if crate::progress::check().is_err() {
                return Err(std::io::Error::other("cancelled"));
            }
        }
        if n > 0
            && let Some(left) = budget
        {
            if in_value {
                self.cursor.budget.set(Some(left.saturating_sub(n as u64)));
            } else if let Some(&byte) = slice.first()
                && !matches!(byte, b' ' | b'\t' | b'\r' | b'\n' | b',' | b':' | b']' | b'}')
            {
                self.cursor.in_value.set(true);
                if left == 0 {
                    self.cursor.past.set(true);
                    return Err(std::io::Error::other("a GeoJSON value past the memory left for the read"));
                }
                self.cursor.budget.set(Some(left - 1));
            }
        }
        Ok(n)
    }
}

/// The document's top level: its members, held as [`super::read_geojson`] holds them, but for
/// `"features"`, whose elements go to the scan as they are read.
struct Top<'a> {
    scan: &'a mut CollectionScan,
    failure: &'a mut Option<DataError>,
    cursor: Cursor,
    city_json: &'a mut bool,
}

impl<'de> DeserializeSeed<'de> for Top<'_> {
    type Value = (Map<String, Json>, FeatureMembers);

    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> std::result::Result<Self::Value, D::Error> {
        d.deserialize_map(self)
    }
}

impl Top<'_> {
    fn fail<E: serde::de::Error>(&mut self, error: DataError) -> E {
        *self.failure = Some(error);
        E::custom("GeoJSON read")
    }
}

impl<'de> Visitor<'de> for Top<'_> {
    type Value = (Map<String, Json>, FeatureMembers);

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a GeoJSON object")
    }

    fn visit_map<A: MapAccess<'de>>(mut self, mut map: A) -> std::result::Result<Self::Value, A::Error> {
        let mut rest = Map::new();
        let mut members = FeatureMembers::default();
        let mut root_bytes = 0usize;
        loop {
            if let Err(error) = crate::progress::check() {
                return Err(self.fail(error));
            }
            self.cursor.allow(self.scan.limit.saturating_sub(self.scan.held()));
            let Some(key) = map.next_key::<String>()? else { break };
            self.cursor.clear();
            let key_bytes = allocation_block(key.capacity());
            if key == "features" {
                self.scan.restart();
                // The members before, with the root's own storage, held while the features are read.
                let root = root_bytes.saturating_add(super::json_map_blocks(rest.len()));
                if let Err(error) = self.scan.root_workspace(root) {
                    return Err(self.fail(error));
                }
                // A value that isn't an array is decoded as it is read, within the room left: text
                // taking as much again as it is read ([`Features::visit_map`] gives an object's
                // members theirs, and an array's elements are each given theirs).
                // `self.scan.held()` already includes `root` via `root_workspace(root)` above.
                let room = self.scan.limit.saturating_sub(self.scan.held().saturating_add(key_bytes));
                self.cursor.allow((room / 2).max(16));
                let seed = Features { scan: &mut *self.scan, failure: &mut *self.failure, cursor: self.cursor.clone(), room };
                match map.next_value_seed(seed)? {
                    FeaturesMember::Array(count) => {
                        members.record(count);
                        if let Some(old) = rest.remove("features") {
                            root_bytes = root_bytes.saturating_sub(super::geojson_decoded_bytes(&old).saturating_add(key_bytes));
                            let _ = self.scan.root_workspace(root_bytes.saturating_add(super::json_map_blocks(rest.len())));
                        }
                    }
                    // Another value is a member like the others, and the collection has no features.
                    FeaturesMember::Other(value) => {
                        members.record(0);
                        let value_bytes = super::geojson_decoded_bytes(&value);
                        // Charge both old and new while both are live, then release the replaced one.
                        let map = super::json_map_blocks(rest.len().saturating_add(1));
                        if let Err(error) =
                            self.scan.root_workspace(root_bytes.saturating_add(key_bytes).saturating_add(value_bytes).saturating_add(map))
                        {
                            return Err(self.fail(error));
                        }
                        let replaced = rest.insert(key, value);
                        root_bytes = root_bytes
                            .saturating_sub(replaced.as_ref().map_or(0, |v| super::geojson_decoded_bytes(v).saturating_add(key_bytes)))
                            .saturating_add(key_bytes)
                            .saturating_add(value_bytes);
                        if let Err(error) = self.scan.root_workspace(root_bytes.saturating_add(super::json_map_blocks(rest.len()))) {
                            return Err(self.fail(error));
                        }
                    }
                }
                continue;
            }
            // Half the room: the parser's buffer grows by doubling while the value is read.
            self.cursor.allow(self.scan.limit.saturating_sub(self.scan.held().saturating_add(key_bytes)) / 2);
            let raw = map.next_value::<Box<RawValue>>()?;
            self.cursor.clear();
            let text = allocation_block(raw.get().len());
            let decode = super::json_decode_workspace(raw.get().as_bytes());
            // The root's own storage too, as it will be once the member is in, counted before.
            let map = super::json_map_blocks(rest.len().saturating_add(1));
            let planned = root_bytes.saturating_add(key_bytes).saturating_add(text).saturating_add(decode).saturating_add(map);
            if let Err(error) = self.scan.root_workspace(planned) {
                return Err(self.fail(error));
            }
            let value: Json = serde_json::from_str(raw.get()).map_err(serde::de::Error::custom)?;
            drop(raw);
            let value_bytes = super::geojson_decoded_bytes(&value);
            let is_type = key == "type";
            let is_city = is_type && value.as_str() == Some("CityJSON");
            let replaced = rest.insert(key, value);
            if is_type {
                *self.city_json = is_city;
            }
            root_bytes = root_bytes
                .saturating_sub(replaced.as_ref().map_or(0, |v| super::geojson_decoded_bytes(v).saturating_add(key_bytes)))
                .saturating_add(key_bytes)
                .saturating_add(value_bytes);
            if let Err(error) = self.scan.root_workspace(root_bytes.saturating_add(super::json_map_blocks(rest.len()))) {
                return Err(self.fail(error));
            }
        }
        // What follows the root (white space) isn't held: read whatever its length.
        self.cursor.clear();
        Ok((rest, members))
    }
}

/// A `"features"` member: an array, whose elements go to the scan as they are read, or another
/// value, kept as a member like the others.
struct Features<'a> {
    scan: &'a mut CollectionScan,
    failure: &'a mut Option<DataError>,
    cursor: Cursor,
    /// The bytes a value that isn't an array may take, decoded.
    room: usize,
}

enum FeaturesMember {
    /// The array's elements were read: how many.
    Array(u64),
    Other(Json),
}

impl<'de> DeserializeSeed<'de> for Features<'_> {
    type Value = FeaturesMember;

    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> std::result::Result<Self::Value, D::Error> {
        d.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Features<'_> {
    type Value = FeaturesMember;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("an array of features")
    }

    /// Hands each element to the scan as its text, with where it starts in the file; Cancel
    /// pressed ends the read with an error.
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<Self::Value, A::Error> {
        let mut count = 0u64;
        let mut paced_to = self.cursor.read.get();
        loop {
            // Half the room: the parser's buffer grows by doubling while the feature is read.
            self.cursor.allow(self.scan.limit.saturating_sub(self.scan.held()) / 2);
            let Some(raw) = seq.next_element::<Box<RawValue>>()? else { break };
            self.cursor.clear();
            // A bare number ends where the byte after it shows, which the parser has read too.
            let peeked = u64::from(raw.get().ends_with(|c: char| c.is_ascii_digit()));
            let end = self.cursor.read.get().saturating_sub(peeked);
            let start = end.saturating_sub(raw.get().len() as u64);
            if let Err(error) = self.scan.feature_at(raw.get(), usize::try_from(start).unwrap_or(usize::MAX)) {
                *self.failure = Some(error);
                return Err(serde::de::Error::custom("GeoJSON feature read"));
            }
            drop(raw);
            // Cancel is looked at after each feature, and its bytes counted for the progress.
            let step = crate::progress::step(usize::try_from(end.saturating_sub(paced_to)).unwrap_or(usize::MAX));
            paced_to = end;
            if let Err(error) = step {
                *self.failure = Some(error);
                return Err(serde::de::Error::custom("cancelled"));
            }
            count += 1;
        }
        self.cursor.clear();
        Ok(FeaturesMember::Array(count))
    }

    /// Each member's text read within the room left, and decoded only once its decoding is known
    /// to fit, as [`Top`] reads the root's members.
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<Self::Value, A::Error> {
        let mut members = Map::new();
        let mut bytes = 0usize;
        loop {
            self.cursor.allow(self.room.saturating_sub(bytes));
            let Some(key) = map.next_key::<String>()? else { break };
            bytes = bytes.saturating_add(allocation_block(key.capacity()));
            self.cursor.allow(self.room.saturating_sub(bytes));
            let raw = map.next_value::<Box<RawValue>>()?;
            self.cursor.clear();
            let decode = allocation_block(raw.get().len())
                .saturating_add(super::json_decode_workspace(raw.get().as_bytes()))
                .saturating_add(super::json_map_blocks(members.len().saturating_add(1)));
            if bytes.saturating_add(decode) > self.room {
                *self.failure = Some(one_too_large("GeoJSON"));
                return Err(serde::de::Error::custom("GeoJSON features member"));
            }
            let value: Json = serde_json::from_str(raw.get()).map_err(serde::de::Error::custom)?;
            drop(raw);
            bytes = bytes.saturating_add(super::geojson_decoded_bytes(&value));
            members.insert(key, value);
        }
        self.cursor.clear();
        Ok(FeaturesMember::Other(Json::Object(members)))
    }

    fn visit_bool<E>(self, v: bool) -> std::result::Result<Self::Value, E> {
        self.other(Json::Bool(v))
    }

    fn visit_i64<E>(self, v: i64) -> std::result::Result<Self::Value, E> {
        self.other(Json::from(v))
    }

    fn visit_u64<E>(self, v: u64) -> std::result::Result<Self::Value, E> {
        self.other(Json::from(v))
    }

    fn visit_f64<E>(self, v: f64) -> std::result::Result<Self::Value, E> {
        self.other(Json::from(v))
    }

    /// Its text was read within the room [`Top`] allowed it: half the room, as it is copied.
    fn visit_str<E>(self, v: &str) -> std::result::Result<Self::Value, E> {
        self.other(Json::String(v.to_string()))
    }

    fn visit_unit<E>(self) -> std::result::Result<Self::Value, E> {
        self.other(Json::Null)
    }
}

impl Features<'_> {
    fn other<E>(self, value: Json) -> std::result::Result<FeaturesMember, E> {
        self.cursor.clear();
        Ok(FeaturesMember::Other(value))
    }
}

/// The second pass: each feature read again from its place, once the schema is known.
struct SecondPass {
    file: BufReader<File>,
    version: crate::provenance::FileVersion,
    /// Where the file is read to, when known.
    at: Option<u64>,
    ranges: std::vec::IntoIter<(usize, usize)>,
    /// What the columns built so far leave of the budget and what they hold, set before each feature.
    room: Rc<Cell<(usize, usize)>>,
    /// The budget, and the features read again in all: for what a refusal says all of them need.
    limit: usize,
    features: usize,
}

impl SecondPass {
    fn next_row(&mut self, start: usize, end: usize) -> Result<(GeoJsonRow<'static>, usize)> {
        let len = end.saturating_sub(start);
        // Its text, within what the columns leave, refused before it is read, saying what all the
        // features need, judged from what the columns read before it held (#4678 B7).
        let (room, builder_held) = self.room.get();
        if allocation_block(len) > room {
            let read = self.features.saturating_sub(self.ranges.len()).saturating_sub(1) as u64;
            let of = self.features as u64;
            let total_held = self.limit.saturating_sub(room) as u64;
            let held = builder_held as u64;
            let fixed = total_held.saturating_sub(held);
            let asked = total_held.saturating_add(allocation_block(len) as u64);
            let err = one_too_large("GeoJSON");
            return Err(match crate::source::judged_total(held, fixed, read, of) {
                Some(all) if all > self.limit as u64 && all >= asked => {
                    crate::source::needing(err, crate::source::Need::Judged { held, fixed, read, of })
                }
                _ if asked > self.limit as u64 => crate::source::needing(err, crate::source::Need::AtLeast(asked)),
                _ => err,
            });
        }
        // Features sit a separator apart, so the next one is a little way on: skipped to within
        // what is read ahead. A seek would drop it, and each feature would cost a read of BUFFER.
        match self.at.and_then(|at| (start as u64).checked_sub(at)).and_then(|ahead| i64::try_from(ahead).ok()) {
            Some(0) => {}
            Some(ahead) => self.file.seek_relative(ahead)?,
            None => {
                self.file.seek(SeekFrom::Start(start as u64))?;
            }
        }
        let mut text = Vec::new();
        text.try_reserve_exact(len).map_err(|_| DataError::Format("GeoJSON: not enough memory for a feature's text".into()))?;
        text.resize(len, 0);
        self.file.read_exact(&mut text)?;
        self.at = Some(end as u64);
        crate::progress::step(len)?;
        let text =
            String::from_utf8(text).map_err(|e| DataError::Format(format!("GeoJSON: a feature could not be read a second time: {e}")))?;
        // Decoded by the reader, once it has checked the room the columns built so far leave.
        let held = allocation_block(text.capacity());
        Ok((GeoJsonRow::Text(text), held))
    }
}

impl Iterator for SecondPass {
    type Item = Result<(GeoJsonRow<'static>, usize)>;

    fn next(&mut self) -> Option<Self::Item> {
        let Some((start, end)) = self.ranges.next() else {
            // The file read is the one opened: checked once its last feature is read again.
            return self.version.check(self.file.get_ref(), "GeoJSON").err().map(Err);
        };
        Some(self.next_row(start, end))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// [`read`] within `limit` bytes, as a whole-read budget of that size gives it.
    fn read_limited(path: &Path, import: bool, limit: usize) -> Result<(Dataset, ReadReport)> {
        let budget = GeoJsonBudget { paste: None, max_limit: None, file: Some(limit) };
        let (ds, report, skipped_collection) = read_within(path, "sites", budget, false, &Cell::new(None))?;
        if !import || !skipped_collection {
            return Ok((ds, report));
        }
        read_within(path, "sites", budget, true, &Cell::new(None)).map(|(ds, report, _)| (ds, report))
    }

    fn file(text: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sites.geojson");
        std::fs::write(&path, text).unwrap();
        (dir, path)
    }

    const POINT: &str = r#"{"type":"Feature","properties":{"n":1,"s":"a"},"geometry":{"type":"Point","coordinates":[1,2]}}"#;

    /// Read from its file a feature at a time, a document gives what it gives read from text:
    /// the same rows, ids, field types and order, notices and loss codes, whatever comes after
    /// `features` and whether the columns are built in one pass or two.
    #[test]
    fn a_file_read_a_feature_at_a_time_reads_as_its_text() {
        let collection = r#"{"type":"GeometryCollection","geometries":[{"type":"Point","coordinates":[5,6]},{"type":"LineString","coordinates":[[1,2],[3,4]]}]}"#;
        let texts = [
            // Members after the features, a foreign one among them.
            format!(r#"{{"type":"FeatureCollection","features":[{POINT},{POINT}],"bbox":[1,2,1,2],"name":"sites","crs":null}}"#),
            // Types that widen after the first feature, and a property first seen late: two passes.
            r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"n":1,"z":null},"geometry":{"type":"Point","coordinates":[1,2]}},{"type":"Feature","properties":{"n":1.5,"z":"x","late":true},"geometry":{"type":"Point","coordinates":[3,4,9]}}]}"#.into(),
            // A system declared after the features.
            format!(r#"{{"type":"FeatureCollection","features":[{POINT}],"crs":{{"type":"name","properties":{{"name":"urn:ogc:def:crs:EPSG::3857"}}}}}}"#),
            // One the reader doesn't know, said.
            format!(r#"{{"type":"FeatureCollection","crs":{{"type":"link","properties":{{}}}},"features":[{POINT}]}}"#),
            // Repeated features members, one spelt with an escape.
            format!(r#"{{"type":"FeatureCollection","features":[{POINT},{POINT}],"featur\u0065s":[{POINT}]}}"#),
            // Features that aren't an array: none.
            r#"{"type":"FeatureCollection","features":{"a":1}}"#.into(),
            // Unreadable geometry, a value that isn't an object, a collection of two types.
            format!(
                r#"{{"type":"FeatureCollection","features":[{POINT},7,{{"type":"Feature","properties":{{"n":2}},"geometry":{{"type":"Point","coordinates":["x",2]}}}},{{"type":"Feature","properties":{{"n":3}},"geometry":{collection}}}]}}"#
            ),
            // Nesting past what the parser takes, in one feature's properties.
            format!(
                r#"{{"type":"FeatureCollection","features":[{POINT},{{"type":"Feature","properties":{{"deep":{}{}}},"geometry":null}}]}}"#,
                "[".repeat(200),
                "]".repeat(200)
            ),
            // Empty.
            r#"{"type":"FeatureCollection","features":[]}"#.into(),
        ];
        for text in &texts {
            let (_dir, path) = file(text);
            for import in [false, true] {
                let expected =
                    if import { super::super::read_geojson_for_import(text, "sites") } else { super::super::read_geojson(text, "sites") };
                let got = read_limited(&path, import, 64 << 20);
                match (expected, got) {
                    (Ok(expected), Ok(got)) => assert_eq!(got, expected, "{text}"),
                    (Err(expected), Err(got)) => assert_eq!(got.to_string(), expected.to_string(), "{text}"),
                    (expected, got) => panic!("{text}: {expected:?} read from text, {got:?} from the file"),
                }
            }
        }
    }

    /// Past the size read as text, a path is read from its file, and gives what its text gives.
    #[test]
    fn a_geojson_past_the_text_limit_is_read_from_its_file() {
        let features = vec![POINT; 50].join(",");
        let text = format!(r#"{{"type":"FeatureCollection","features":[{features}]}}"#);
        let (_dir, path) = file(&text);
        let expected = super::super::read_geojson_for_import(&text, "sites").unwrap();
        let capture = crate::provenance::Capture::start();
        let (ds, report) = super::super::with_max_bytes(64, || super::super::read_import(super::super::ReadInput::path(&path))).unwrap();
        assert_eq!(ds.features, expected.0.features);
        assert_eq!(ds.fields, expected.0.fields);
        assert_eq!(report.messages, expected.1.messages);
        assert_eq!(capture.inputs().len(), 1, "the file read is recorded");
        // A TopoJSON or CityJSON file is read whole: refused there, by its size.
        let topo = path.with_file_name("topo.json");
        std::fs::write(&topo, format!(r#"{{"type":"Topology","objects":{{}},"arcs":[],"pad":"{}"}}"#, " ".repeat(100))).unwrap();
        let refused = super::super::with_max_bytes(64, || super::super::read_path(&topo)).unwrap_err().to_string();
        assert_eq!(refused, super::super::file_too_large(&topo.to_string_lossy(), std::fs::metadata(&topo).unwrap().len(), 64));
        // So is a CityJSON model named .json, and JSON that isn't an object (it can't be a
        // FeatureCollection): by their size, not as GeoJSON.
        let pad = " ".repeat(100);
        for (name, text) in [
            ("model.json", format!(r#"{{"CityObjects":{{}},"vertices":[],"pad":"{pad}","type":"CityJSON","version":"2.0"}}"#)),
            ("list.json", format!(r#"[{POINT},"{pad}"]"#)),
            ("plain.json", format!(r#"{{"a":1,"pad":"{pad}"}}"#)),
        ] {
            let other = path.with_file_name(name);
            std::fs::write(&other, text).unwrap();
            let refused = super::super::with_max_bytes(64, || super::super::read_path(&other)).unwrap_err().to_string();
            let too_large = super::super::file_too_large(&other.to_string_lossy(), std::fs::metadata(&other).unwrap().len(), 64);
            assert!(refused.starts_with(&too_large), "{name}: {refused}");
            // A CityJSON model says how to open it as one.
            assert_eq!(refused.contains("renamed .city.json"), name == "model.json", "{name}: {refused}");
        }
        // One whose members pass the budget before its type is seen says so too.
        let big = path.with_file_name("big-model.json");
        let objects = "x".repeat(256 << 10);
        std::fs::write(&big, format!(r#"{{"type":"CityJSON","CityObjects":{{"a":"{objects}"}},"vertices":[]}}"#)).unwrap();
        let refused = read_limited(&big, false, 64 << 10).unwrap_err().to_string();
        assert!(refused.ends_with("renamed .city.json, it opens as one, within the same limit."), "{refused}");
        // A FeatureCollection mentioning "CityJSON" in another member keeps the GeoJSON refusal.
        let fc = path.with_file_name("mentions-city.geojson");
        std::fs::write(&fc, format!(r#"{{"type":"FeatureCollection","source":"CityJSON","note":"{objects}","features":[]}}"#)).unwrap();
        let refused = read_limited(&fc, false, 64 << 10).unwrap_err().to_string();
        assert!(refused.contains("exceed"), "{refused}");
        assert!(!refused.contains("renamed .city.json"), "{refused}");
    }

    /// What can't be read a feature at a time is refused, and says why: a document that isn't a
    /// FeatureCollection, a feature or member larger than the memory left for the read (never
    /// held whole), and a file cut short.
    #[test]
    fn what_cant_be_read_a_feature_at_a_time_is_refused() {
        let (_dir, path) = file(POINT);
        let refused = read_limited(&path, false, 64 << 20).unwrap_err().to_string();
        assert!(refused.contains(r#"of type "Feature" (not a FeatureCollection) is read whole"#), "{refused}");

        let long = "x".repeat(1 << 20);
        for text in [
            format!(r#"{{"type":"FeatureCollection","features":[{{"type":"Feature","properties":{{"s":"{long}"}},"geometry":null}}]}}"#),
            format!(r#"{{"type":"FeatureCollection","note":"{long}","features":[]}}"#),
            // A features member that isn't an array, decoded as it is read: an object, and text.
            format!(r#"{{"type":"FeatureCollection","features":{{"payload":"{long}"}}}}"#),
            format!(r#"{{"type":"FeatureCollection","features":"{long}"}}"#),
        ] {
            let (_dir, path) = file(&text);
            let refused = read_limited(&path, false, 256 << 10).unwrap_err().to_string();
            assert!(refused.contains("exceed"), "{refused}");
            assert!(read_limited(&path, false, 64 << 20).is_ok());
        }

        let whole = format!(r#"{{"type":"FeatureCollection","features":[{POINT},{POINT}]}}"#);
        let cut = &whole[..whole.len() - 30];
        let (_dir, path) = file(cut);
        let expected = super::super::read_geojson(cut, "sites").unwrap_err().to_string();
        assert_eq!(read_limited(&path, false, 64 << 20).unwrap_err().to_string(), expected);
    }

    /// Cancel is looked at after each feature read from the file.
    #[test]
    fn cancel_stops_the_read() {
        let features = vec![POINT; 2000].join(",");
        let (_dir, path) = file(&format!(r#"{{"type":"FeatureCollection","features":[{features}]}}"#));
        let probe = crate::progress::tests::Counted::cancelling_after(1);
        let _installed = crate::progress::install(Some(probe));
        let e = read_limited(&path, false, 64 << 20).err();
        assert!(matches!(e, Some(DataError::Cancelled)), "{e:?}");
    }

    /// What follows the document, and what comes before it, is read whatever its length: white
    /// space past the room the last member left, and before the document past its first piece.
    #[test]
    fn white_space_around_the_document_is_read_whatever_its_length() {
        let blank = "\n".repeat(256 << 10);
        let after = format!(r#"{{"type":"FeatureCollection","features":[{POINT}]}}{blank}"#);
        let (_dir, path) = file(&after);
        assert_eq!(read_limited(&path, false, 128 << 10).unwrap(), super::super::read_geojson(&after, "sites").unwrap());
        let before = format!("{}{{\"type\":\"FeatureCollection\",\"features\":[{POINT}]}}", " ".repeat(4096));
        let (_dir, path) = file(&before);
        let (ds, _) = super::super::with_max_bytes(64, || super::super::read_import(super::super::ReadInput::path(&path))).unwrap();
        assert_eq!(ds.features.len(), 1);
        // Unbuffered separator white space before a feature or root value isn't charged against the half-room allowance.
        let gap = " ".repeat(96 << 10);
        let spaced = format!(r#"{{"type":"FeatureCollection","note":{gap}"ok","features":[{gap}{POINT}]}}"#);
        let (_dir, path) = file(&spaced);
        assert_eq!(read_limited(&path, false, 128 << 10).unwrap(), super::super::read_geojson(&spaced, "sites").unwrap());
    }

    /// The whole-read budget's refusal says how to change it.
    #[test]
    fn the_budget_refusal_is_the_whole_read_budgets() {
        let features = vec![POINT; 2000].join(",");
        let (_dir, path) = file(&format!(r#"{{"type":"FeatureCollection","features":[{features}]}}"#));
        let refused = super::super::with_max_bytes(64, || {
            crate::source::read_budget::with_bytes_for_test(64 << 10, || super::super::read_path(&path))
        });
        let refused = refused.unwrap_err().to_string();
        assert!(refused.contains("the whole-read budget is 65536 bytes."), "{refused}");
    }

    /// Refused partway through its features, a file's read says what all of them need, judged
    /// from those it took (#4678 B7); one that fits says nothing of it.
    #[test]
    fn a_budget_refusal_partway_says_what_the_whole_file_needs() {
        let features = vec![POINT; 2000].join(",");
        let (_dir, path) = file(&format!(r#"{{"type":"FeatureCollection","features":[{features}]}}"#));
        let read = |budget: u64| {
            super::super::with_max_bytes(64, || crate::source::read_budget::with_bytes_for_test(budget, || super::super::read_path(&path)))
        };
        let fits = (1..=1024u64).map(|kib| kib << 12).find(|&budget| read(budget).is_ok()).unwrap();
        let refused = read(fits * 3 / 4).unwrap_err().to_string();
        assert!(refused.contains("the whole-read budget is") && refused.contains(" Read whole, it needs about "), "{refused}");
        assert!(refused.ends_with("% read."), "{refused}");
    }

    /// When trailing root metadata after all features exceeds the workspace budget, every feature
    /// was already scanned: the refusal must not report a partial-read percentage.
    #[test]
    fn root_workspace_refusal_after_all_features_omits_partial_estimate() {
        let trailing: String = (0..5000).map(|i| format!(r#","k{i}":0"#)).collect();
        let text = |features: &str| format!(r#"{{"type":"FeatureCollection","features":[{features}]{trailing}}}"#);
        let (_empty_dir, empty) = file(&text(""));
        let (mut lo, mut hi) = (1usize, 64 << 20);
        while hi - lo > 64 {
            let mid = lo + (hi - lo) / 2;
            if read_limited(&empty, false, mid).is_ok() { hi = mid } else { lo = mid }
        }
        let (_dir, path) = file(&text(&format!("{POINT},{POINT}")));
        let needed = Cell::new(None);
        let budget = GeoJsonBudget { paste: None, max_limit: None, file: Some(hi) };
        let err = read_within(&path, "sites", budget, false, &needed).unwrap_err();
        let refused = match needed.get() {
            Some(need) => crate::source::needing(err, need).to_string(),
            None => err.to_string(),
        };
        assert!(!refused.contains(" Read whole, it needs about "), "{refused}");
    }

    /// The same when one member after the features is past the budget by itself, which refuses the
    /// read at once, before the end of the file.
    #[test]
    fn a_root_member_past_the_budget_after_all_features_omits_partial_estimate() {
        let member = vec!["0"; 20_000].join(",");
        // Another member and more than is buffered at once after it, so the file isn't read to
        // its end.
        let gap = "\n".repeat(2 * BUFFER);
        let (_dir, path) =
            file(&format!(r#"{{"type":"FeatureCollection","features":[{POINT},{POINT}],"note":[{member}],"more":[{member}]}}{gap}"#));
        let needed = Cell::new(None);
        let budget = GeoJsonBudget { paste: None, max_limit: None, file: Some(128 << 10) };
        let refused = read_within(&path, "sites", budget, false, &needed).unwrap_err();
        assert!(is_budget_refusal(&refused), "{refused}");
        assert!(needed.get().is_none(), "{:?}", needed.get());
    }

    /// The root's members before `"features"`, with the map holding them, stay counted while the
    /// features are read: at the least budget the members fit in, no room is left for features.
    #[test]
    fn root_members_before_the_features_stay_counted() {
        let members: String = (0..5000).map(|i| format!(r#""k{i}":0,"#)).collect();
        let text = |features: &str| format!(r#"{{"type":"FeatureCollection",{members}"features":[{features}]}}"#);
        let (_empty_dir, empty) = file(&text(""));
        let (mut lo, mut hi) = (1usize, 64 << 20);
        while hi - lo > 64 {
            let mid = lo + (hi - lo) / 2;
            if read_limited(&empty, false, mid).is_ok() { hi = mid } else { lo = mid }
        }
        let points = vec![POINT; 200].join(",");
        let (_dir, path) = file(&text(&points));
        assert!(read_limited(&path, false, hi + 1024).is_err());
        assert!(read_limited(&path, false, 64 << 20).is_ok());
    }

    /// Repeated non-array `features` members release the replaced value's charge, and Cancel
    /// stops a read while consuming trailing white space.
    #[test]
    fn replaced_features_release_charge_and_trailing_space_checks_cancel() {
        let chunk = "x".repeat(32 << 10);
        let repeated = (0..6).map(|_| format!(r#""features":"{chunk}""#)).collect::<Vec<_>>().join(",");
        let text = format!(r#"{{"type":"FeatureCollection",{repeated},"features":[{POINT}]}}"#);
        let (_dir, path) = file(&text);
        let (ds, _) = read_limited(&path, false, 160 << 10).unwrap();
        assert_eq!(ds.features.len(), 1);

        // Text read with no value's stop set (white space after the root) looks at Cancel as it goes.
        let blank = vec![b'\n'; 4 * CANCEL_PACE];
        let mut input = Capped { inner: std::io::Cursor::new(blank), cursor: Cursor::default(), paced: 0 };
        let _stopped = crate::progress::also_stop_when(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)));
        let read = std::io::Read::read_to_end(&mut input, &mut Vec::new());
        assert!(read.is_err_and(|e| e.to_string() == "cancelled"));
    }
}
