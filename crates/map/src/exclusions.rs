//! What the user said is fine in a layer for a Needs attention kind, with why: features by their
//! fingerprint, or the whole layer. Saved with the layer (`exclusions`), changed only by commands
//! (`attention.exclude`, `attention.include`), each one Undo step: a layer's copies (an Undo step, a
//! snapshot) share one table until a command changes it.
//!
//! In memory each excluded feature is its fingerprint, the kind and an index into the layer's
//! table of reasons, 24 bytes ([`Excluded`]); no feature or row of the layer is copied. Saved, the
//! fingerprints of one kind and reason are packed together, 16 bytes each, as one base64 string.
//!
//! What a newer RustGIS may write (another kind, scope or fingerprint version), and an entry that
//! can't be read, is kept as it was, saved again unchanged and never matched
//! ([`Exclusions::unused`]): the project's reader says how many.

use base64::Engine;
use rustgis_data::subject::Fingerprint;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;

/// The longest reason, in characters.
pub const MAX_REASON: usize = 500;

/// A Needs attention kind that can be excluded. Its id is the kind's (`AttentionKind` in the engine).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    /// Check Geometry's invalid geometry.
    GeometryInvalid,
}

impl Kind {
    pub const ALL: &'static [Self] = &[Self::GeometryInvalid];

    pub fn id(self) -> &'static str {
        match self {
            Self::GeometryInvalid => "geometry-invalid",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|kind| kind.id() == id)
    }
}

/// What an exclusion covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scope {
    /// The features with these fingerprints.
    Feature,
    /// Every feature of the layer: the kind's row goes.
    Layer,
}

impl Scope {
    pub fn id(self) -> &'static str {
        match self {
            Self::Feature => "feature",
            Self::Layer => "layer",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        [Self::Feature, Self::Layer].into_iter().find(|scope| scope.id() == id)
    }
}

/// One excluded feature: its fingerprint (as two halves, so it packs into 24 bytes), the kind
/// and its reason's place in the layer's table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Excluded {
    hi: u64,
    lo: u64,
    reason: u32,
    kind: Kind,
}

impl Excluded {
    fn key(&self) -> (Kind, u64, u64) {
        (self.kind, self.hi, self.lo)
    }
}

fn halves(fingerprint: Fingerprint) -> (u64, u64) {
    ((fingerprint.0 >> 64) as u64, fingerprint.0 as u64)
}

fn joined(hi: u64, lo: u64) -> Fingerprint {
    Fingerprint((u128::from(hi) << 64) | u128::from(lo))
}

#[derive(Clone, Debug, Default)]
struct Table {
    /// Each reason once.
    reasons: Vec<String>,
    /// Sorted by kind and fingerprint, each once.
    features: Vec<Excluded>,
    /// The kinds excluded for the whole layer, each once, with its reason.
    layer: Vec<(Kind, u32)>,
    /// Entries this version can't use, as they were read.
    kept: Vec<Value>,
    /// Whether `kept` holds entries from a read that haven't been reported yet.
    unread: bool,
}

/// A layer's exclusions ([module docs](self)).
#[derive(Clone, Debug, Default)]
pub struct Exclusions {
    table: Arc<Table>,
}

/// A non-owning identity for an exclusions table: matches another table only while both share the
/// same live allocation, without retaining an obsolete table after the layer and Undo drop it.
#[derive(Clone, Debug, Default)]
pub struct TableKey(std::sync::Weak<Table>);

impl TableKey {
    /// Whether `exclusions` still holds the same live table allocation.
    pub fn matches(&self, exclusions: &Exclusions) -> bool {
        self.0.upgrade().is_some_and(|live| Arc::ptr_eq(&live, &exclusions.table))
    }
}

/// What a change did: how many exclusions it added, changed the reason of, or removed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Changed {
    pub added: usize,
    pub reworded: usize,
    pub removed: usize,
}

/// A group of a layer's exclusions that share a kind, scope and reason.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group<'a> {
    pub kind: Kind,
    pub scope: Scope,
    pub reason: &'a str,
    /// Features excluded (1 for the layer).
    pub count: usize,
}

impl Exclusions {
    /// What tells this table apart from others in memory, for counting a table its copies share
    /// once: the same for every copy until one changes.
    pub fn allocation(&self) -> usize {
        Arc::as_ptr(&self.table) as usize
    }

    /// Whether the two are the same table: a copy not changed since.
    pub fn shares(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.table, &other.table)
    }

    /// A non-owning identity for derived caches so obsolete tables are not kept alive.
    pub fn table_key(&self) -> TableKey {
        TableKey(Arc::downgrade(&self.table))
    }

    /// Nothing excluded and nothing kept: not saved.
    pub fn is_empty(&self) -> bool {
        self.table.features.is_empty() && self.table.layer.is_empty() && self.table.kept.is_empty()
    }

    /// The memory the table holds beyond the layer.
    pub fn held_bytes(&self) -> usize {
        let t = &*self.table;
        std::mem::size_of::<Table>()
            .saturating_add(t.features.capacity().saturating_mul(std::mem::size_of::<Excluded>()))
            .saturating_add(t.layer.capacity().saturating_mul(std::mem::size_of::<(Kind, u32)>()))
            .saturating_add(t.reasons.capacity().saturating_mul(std::mem::size_of::<String>()))
            .saturating_add(t.reasons.iter().fold(0usize, |acc, r| acc.saturating_add(r.capacity())))
            .saturating_add(t.kept.capacity().saturating_mul(std::mem::size_of::<Value>()))
            .saturating_add(t.kept.iter().fold(0usize, |acc, v| acc.saturating_add(value_bytes(v))))
    }

    /// The reason a feature with `fingerprint` is excluded from `kind`, if it is (by itself; see
    /// [`Exclusions::layer_reason`] for the whole layer).
    pub fn reason(&self, kind: Kind, fingerprint: Fingerprint) -> Option<&str> {
        let (hi, lo) = halves(fingerprint);
        let t = &*self.table;
        let i = t.features.binary_search_by_key(&(kind, hi, lo), Excluded::key).ok()?;
        let reason = t.features.get(i)?.reason;
        t.reasons.get(reason as usize).map(String::as_str)
    }

    /// Whether a feature with `fingerprint` is excluded from `kind` by itself.
    pub fn excludes(&self, kind: Kind, fingerprint: Fingerprint) -> bool {
        let (hi, lo) = halves(fingerprint);
        self.table.features.binary_search_by_key(&(kind, hi, lo), Excluded::key).is_ok()
    }

    /// Whether any feature is excluded from `kind` by itself.
    pub fn has_features(&self, kind: Kind) -> bool {
        self.features_of(kind).next().is_some()
    }

    /// How many features are excluded by themselves, of every kind, and how many kinds the whole
    /// layer is excluded from: without looking at each, for what is drawn every frame.
    pub fn sizes(&self) -> (usize, usize) {
        (self.table.features.len(), self.table.layer.len())
    }

    /// How many fingerprints are excluded from `kind` by themselves: shapes, as features with the
    /// same shape share one. Without looking at each, for what is drawn every frame.
    pub fn feature_count(&self, kind: Kind) -> usize {
        let t = &*self.table;
        t.features.partition_point(|e| e.kind <= kind).saturating_sub(t.features.partition_point(|e| e.kind < kind))
    }

    fn features_of(&self, kind: Kind) -> impl Iterator<Item = &Excluded> {
        let t = &*self.table;
        let start = t.features.partition_point(|e| e.kind < kind);
        t.features.get(start..).unwrap_or_default().iter().take_while(move |e| e.kind == kind)
    }

    /// The fingerprints excluded from `kind` by themselves, with `reason` if given, in order.
    pub fn fingerprints(&self, kind: Kind, reason: Option<&str>) -> Vec<Fingerprint> {
        let index = reason.map(|r| self.reason_index(r));
        if index == Some(None) {
            return Vec::new();
        }
        self.features_of(kind).filter(|e| index.is_none_or(|i| i == Some(e.reason))).map(|e| joined(e.hi, e.lo)).collect()
    }

    /// The reason the whole layer is excluded from `kind`, if it is.
    pub fn layer_reason(&self, kind: Kind) -> Option<&str> {
        let t = &*self.table;
        let (_, reason) = t.layer.iter().find(|(k, _)| *k == kind)?;
        t.reasons.get(*reason as usize).map(String::as_str)
    }

    fn reason_index(&self, reason: &str) -> Option<u32> {
        self.table.reasons.iter().position(|r| r == reason).and_then(|i| u32::try_from(i).ok())
    }

    /// The groups of exclusions: per kind, the whole layer first, then the features by reason, in
    /// the order the reasons were first given.
    pub fn groups(&self) -> Vec<Group<'_>> {
        let t = &*self.table;
        let mut groups = Vec::new();
        for kind in Kind::ALL.iter().copied() {
            if let Some(reason) = self.layer_reason(kind) {
                groups.push(Group { kind, scope: Scope::Layer, reason, count: 1 });
            }
            let mut counts = vec![0usize; t.reasons.len()];
            for e in self.features_of(kind) {
                if let Some(n) = counts.get_mut(e.reason as usize) {
                    *n += 1;
                }
            }
            for (reason, count) in t.reasons.iter().zip(counts) {
                if count > 0 {
                    groups.push(Group { kind, scope: Scope::Feature, reason, count });
                }
            }
        }
        groups
    }

    /// The entries this version can't use (from a newer RustGIS, or that couldn't be read), kept
    /// as they were, saved again unchanged and never matched.
    pub fn unused(&self) -> &[Value] {
        &self.table.kept
    }

    /// How many unusable entries came from a read and haven't been reported yet
    /// ([`Exclusions::clear_unread`]). Disarmed duplicates written by this version after an
    /// Include stay inactive without re-triggering a read-loss notice on every reopen.
    pub fn unread(&self) -> usize {
        if self.table.unread { self.table.kept.iter().filter(|e| !is_disarmed_duplicate(e)).count() } else { 0 }
    }

    /// Marks the unread unusable entries reported while keeping them for saving.
    pub fn clear_unread(&mut self) {
        if self.table.unread {
            Arc::make_mut(&mut self.table).unread = false;
        }
    }

    /// Excludes the features with `fingerprints` from `kind` for `reason` (trimmed, not empty, at
    /// most [`MAX_REASON`] characters). Those already excluded take the new reason.
    pub fn exclude_features(&mut self, kind: Kind, fingerprints: &[Fingerprint], reason: &str) -> Result<Changed, String> {
        let reason = checked_reason(reason)?;
        let mut wanted: Vec<(u64, u64)> = fingerprints.iter().map(|f| halves(*f)).collect();
        wanted.sort_unstable();
        wanted.dedup();
        // Each already excluded with this reason: nothing changes, and the table stays shared.
        if let Some(index) = self.reason_index(reason)
            && wanted.iter().all(|&(hi, lo)| {
                let features = &self.table.features;
                features
                    .binary_search_by_key(&(kind, hi, lo), Excluded::key)
                    .is_ok_and(|i| features.get(i).is_some_and(|e| e.reason == index))
            })
        {
            return Ok(Changed::default());
        }
        let mut changed = Changed::default();
        let t = Arc::make_mut(&mut self.table);
        let index = intern(t, reason)?;
        let mut added = Vec::new();
        for (hi, lo) in wanted {
            match t.features.binary_search_by_key(&(kind, hi, lo), Excluded::key) {
                Ok(i) => {
                    if let Some(e) = t.features.get_mut(i)
                        && e.reason != index
                    {
                        e.reason = index;
                        changed.reworded += 1;
                    }
                }
                Err(_) => added.push(Excluded { hi, lo, reason: index, kind }),
            }
        }
        changed.added = added.len();
        if !added.is_empty() {
            t.features.try_reserve(added.len()).map_err(|_| "not enough memory to keep the exclusions".to_string())?;
            t.features.extend(added);
            t.features.sort_unstable_by_key(Excluded::key);
        }
        compact(t);
        Ok(changed)
    }

    /// Excludes the whole layer from `kind` for `reason`.
    pub fn exclude_layer(&mut self, kind: Kind, reason: &str) -> Result<Changed, String> {
        let reason = checked_reason(reason)?;
        if self.layer_reason(kind) == Some(reason) {
            return Ok(Changed::default());
        }
        let t = Arc::make_mut(&mut self.table);
        let index = intern(t, reason)?;
        let mut changed = Changed::default();
        match t.layer.iter_mut().find(|(k, _)| *k == kind) {
            Some((_, r)) if *r == index => {}
            Some((_, r)) => {
                *r = index;
                changed.reworded = 1;
            }
            None => {
                t.layer.push((kind, index));
                changed.added = 1;
            }
        }
        compact(t);
        Ok(changed)
    }

    /// Takes back the exclusions of features from `kind`: those with `fingerprints`, or all those
    /// with `reason`, or both (only those of both).
    pub fn include_features(&mut self, kind: Kind, fingerprints: Option<&[Fingerprint]>, reason: Option<&str>) -> Changed {
        let index = match reason {
            Some(r) => match self.reason_index(r) {
                Some(i) => Some(i),
                None => return Changed::default(),
            },
            None => None,
        };
        let mut wanted: Option<Vec<(u64, u64)>> = fingerprints.map(|f| f.iter().map(|f| halves(*f)).collect());
        if let Some(w) = wanted.as_mut() {
            w.sort_unstable();
        }
        let goes = |e: &Excluded| {
            e.kind == kind && index.is_none_or(|i| e.reason == i) && wanted.as_ref().is_none_or(|w| w.binary_search(&(e.hi, e.lo)).is_ok())
        };
        let removed = self.table.features.iter().filter(|e| goes(e)).count();
        if removed > 0 {
            let t = Arc::make_mut(&mut self.table);
            t.features.retain(|e| !goes(e));
            t.features.shrink_to_fit();
            compact(t);
            if !t.kept.is_empty() {
                disarm_unshadowed_duplicates(t);
            }
        }
        Changed { removed, ..Changed::default() }
    }

    /// Takes back the whole layer's exclusion from `kind`.
    pub fn include_layer(&mut self, kind: Kind) -> Changed {
        if !self.table.layer.iter().any(|(k, _)| *k == kind) {
            return Changed::default();
        }
        let t = Arc::make_mut(&mut self.table);
        t.layer.retain(|(k, _)| *k != kind);
        compact(t);
        if !t.kept.is_empty() {
            disarm_unshadowed_duplicates(t);
        }
        Changed { removed: 1, ..Changed::default() }
    }
}

/// Heap storage owned by a preserved JSON value, counted iteratively so deep nesting never
/// overflows the stack.
fn value_bytes(root: &Value) -> usize {
    let mut total = 0usize;
    let mut stack = vec![root];
    while let Some(v) = stack.pop() {
        match v {
            Value::Null | Value::Bool(_) | Value::Number(_) => {}
            Value::String(s) => total = total.saturating_add(s.capacity()),
            Value::Array(items) => {
                total = total.saturating_add(items.capacity().saturating_mul(std::mem::size_of::<Value>()));
                stack.extend(items);
            }
            Value::Object(map) => {
                for (k, val) in map {
                    total = total
                        .saturating_add(k.capacity())
                        .saturating_add(std::mem::size_of::<String>())
                        .saturating_add(std::mem::size_of::<Value>());
                    stack.push(val);
                }
            }
        }
    }
    total
}

/// Whether `entry` was marked inactive by [`disarm_unshadowed_duplicates`] after an Include: the
/// marker on an entry this version could otherwise read. One it can't (another kind, a newer
/// fingerprint version) is still unread, marker or not.
fn is_disarmed_duplicate(entry: &Value) -> bool {
    entry.as_object().is_some_and(|obj| obj.get("ignored").and_then(Value::as_str) == Some("duplicate") && read_object(obj, true).is_some())
}

/// Marks any preserved entry that was only rejected as a duplicate and is no longer shadowed by
/// active exclusions, so saving after an Include never reactivates it on reopen. Original fields
/// stay intact; entries from newer versions or with unknown keys (`read_entry` is `None`) are
/// untouched.
fn disarm_unshadowed_duplicates(t: &mut Table) {
    for entry in &mut t.kept {
        let unshadowed = match read_entry(entry) {
            Some(Read::Layer(kind, _)) => !t.layer.iter().any(|(k, _)| *k == kind),
            Some(Read::Features(kind, _, bytes)) => {
                let mut read: Vec<(u64, u64)> = bytes
                    .as_chunks::<16>()
                    .0
                    .iter()
                    .map(|digest| {
                        let (hi, lo) = digest.split_at(8);
                        let half = |b: &[u8]| <[u8; 8]>::try_from(b).map_or(0, u64::from_be_bytes);
                        (half(hi), half(lo))
                    })
                    .collect();
                read.sort_unstable();
                let before = read.len();
                read.dedup();
                read.len() == before
                    && !read.iter().any(|&(hi, lo)| t.features.binary_search_by_key(&(kind, hi, lo), Excluded::key).is_ok())
            }
            None => false,
        };
        if unshadowed && let Some(obj) = entry.as_object_mut() {
            obj.insert("ignored".to_string(), Value::String("duplicate".to_string()));
        }
    }
}

/// `reason` trimmed, or why it can't be saved: it is given, at most [`MAX_REASON`] characters, and
/// one line.
pub fn checked_reason(reason: &str) -> Result<&str, String> {
    let reason = reason.trim();
    if reason.is_empty() {
        return Err("reason is required: say why these are fine, in a few words".into());
    }
    let n = reason.chars().count();
    if n > MAX_REASON {
        return Err(format!("reason is {n} characters; a reason is at most {MAX_REASON}"));
    }
    if reason.chars().any(char::is_control) {
        return Err("reason is one line of text, without control characters".into());
    }
    Ok(reason)
}

fn intern(t: &mut Table, reason: &str) -> Result<u32, String> {
    let i = match t.reasons.iter().position(|r| r == reason) {
        Some(i) => i,
        None => {
            t.reasons.push(reason.to_string());
            t.reasons.len() - 1
        }
    };
    u32::try_from(i).map_err(|_| "too many reasons in one layer".to_string())
}

/// [`intern`] through an index of the reasons, for reading a file that may hold many.
fn intern_indexed(t: &mut Table, index: &mut std::collections::HashMap<String, u32>, reason: &str) -> Result<u32, String> {
    if let Some(i) = index.get(reason) {
        return Ok(*i);
    }
    let i = u32::try_from(t.reasons.len()).map_err(|_| "too many reasons in one layer".to_string())?;
    t.reasons.push(reason.to_string());
    index.insert(reason.to_string(), i);
    Ok(i)
}

/// Drops the reasons nothing names any more, keeping the others' order.
fn compact(t: &mut Table) {
    let mut used = vec![false; t.reasons.len()];
    for r in t.features.iter().map(|e| e.reason).chain(t.layer.iter().map(|(_, r)| *r)) {
        if let Some(u) = used.get_mut(r as usize) {
            *u = true;
        }
    }
    if used.iter().all(|u| *u) {
        return;
    }
    let mut to = vec![0u32; t.reasons.len()];
    let mut next = 0u32;
    for (i, u) in used.iter().enumerate() {
        if let Some(slot) = to.get_mut(i) {
            *slot = next;
        }
        if *u {
            next += 1;
        }
    }
    let mut i = 0;
    t.reasons.retain(|_| {
        let keep = used.get(i).copied().unwrap_or(false);
        i += 1;
        keep
    });
    let map = |r: u32| to.get(r as usize).copied().unwrap_or(0);
    t.features.iter_mut().for_each(|e| e.reason = map(e.reason));
    t.layer.iter_mut().for_each(|(_, r)| *r = map(*r));
}

/// The version of fingerprints this RustGIS makes and matches ([`Fingerprint::VERSION`]).
const FP_VERSION: u8 = Fingerprint::VERSION;

/// A saved group, as the file holds it.
#[derive(Serialize)]
struct SavedGroup<'a> {
    kind: &'static str,
    scope: &'static str,
    reason: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    fp_version: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fingerprints: Option<String>,
}

impl Serialize for Exclusions {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        let t = &*self.table;
        let engine = base64::engine::general_purpose::STANDARD;
        let mut seq = serializer.serialize_seq(None)?;
        for kind in Kind::ALL.iter().copied() {
            if let Some((_, reason)) = t.layer.iter().find(|(k, _)| *k == kind)
                && let Some(reason) = t.reasons.get(*reason as usize)
            {
                seq.serialize_element(&SavedGroup {
                    kind: kind.id(),
                    scope: Scope::Layer.id(),
                    reason,
                    fp_version: None,
                    fingerprints: None,
                })?;
            }
            // One pass, a buffer per reason: a layer can have as many reasons as exclusions.
            let mut packed: Vec<Vec<u8>> = vec![Vec::new(); t.reasons.len()];
            for e in self.features_of(kind) {
                if let Some(bytes) = packed.get_mut(e.reason as usize) {
                    bytes.extend_from_slice(&e.hi.to_be_bytes());
                    bytes.extend_from_slice(&e.lo.to_be_bytes());
                }
            }
            for (reason, bytes) in t.reasons.iter().zip(packed) {
                if !bytes.is_empty() {
                    seq.serialize_element(&SavedGroup {
                        kind: kind.id(),
                        scope: Scope::Feature.id(),
                        reason,
                        fp_version: Some(FP_VERSION),
                        fingerprints: Some(engine.encode(&bytes)),
                    })?;
                }
            }
        }
        for kept in &t.kept {
            seq.serialize_element(kept)?;
        }
        seq.end()
    }
}

impl<'de> Deserialize<'de> for Exclusions {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Null, as some tools write a field they have nothing for, is none.
        let entries = Option::<Vec<Value>>::deserialize(deserializer)?.unwrap_or_default();
        let mut t = Table::default();
        let mut features = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut reasons = std::collections::HashMap::new();
        for entry in entries {
            match read_entry(&entry) {
                Some(Read::Layer(kind, reason)) => {
                    if t.layer.iter().any(|(k, _)| *k == kind) {
                        // A second reason for the whole layer: kept as it was, unused.
                        t.kept.push(entry);
                        continue;
                    }
                    match intern_indexed(&mut t, &mut reasons, reason) {
                        Ok(index) => t.layer.push((kind, index)),
                        Err(_) => t.kept.push(entry),
                    }
                }
                Some(Read::Features(kind, reason, bytes)) => {
                    let mut read: Vec<(u64, u64)> = bytes
                        .as_chunks::<16>()
                        .0
                        .iter()
                        .map(|digest| {
                            let (hi, lo) = digest.split_at(8);
                            let half = |b: &[u8]| <[u8; 8]>::try_from(b).map_or(0, u64::from_be_bytes);
                            (half(hi), half(lo))
                        })
                        .collect();
                    read.sort_unstable();
                    let before = read.len();
                    read.dedup();
                    // A fingerprint listed twice (a hand edit) would need one reason dropped: the
                    // group that repeats one is kept as it was, unused.
                    let repeats = read.len() != before || read.iter().any(|(hi, lo)| seen.contains(&(kind, *hi, *lo)));
                    match (repeats, intern_indexed(&mut t, &mut reasons, reason)) {
                        (false, Ok(index)) => {
                            seen.extend(read.iter().map(|(hi, lo)| (kind, *hi, *lo)));
                            features.extend(read.into_iter().map(|(hi, lo)| Excluded { hi, lo, reason: index, kind }));
                        }
                        _ => t.kept.push(entry),
                    }
                }
                None => t.kept.push(entry),
            }
        }
        features.sort_unstable_by_key(Excluded::key);
        t.features = features;
        t.unread = t.kept.iter().any(|e| !is_disarmed_duplicate(e));
        compact(&mut t);
        Ok(Self { table: Arc::new(t) })
    }
}

enum Read<'a> {
    Layer(Kind, &'a str),
    Features(Kind, &'a str, Vec<u8>),
}

/// An entry this version can use, or `None` to keep it as it was: another kind, scope or
/// fingerprint version, a key it doesn't know, or one it can't read.
fn read_entry(entry: &Value) -> Option<Read<'_>> {
    read_object(entry.as_object()?, false)
}

/// [`read_entry`] of an entry's object, with `ignored` taken as one of its keys when `ignored_ok`.
fn read_object(object: &serde_json::Map<String, Value>, ignored_ok: bool) -> Option<Read<'_>> {
    let known = |k: &str| matches!(k, "kind" | "scope" | "reason" | "fp_version" | "fingerprints") || (ignored_ok && k == "ignored");
    if object.keys().any(|k| !known(k)) {
        return None;
    }
    let kind = Kind::from_id(object.get("kind")?.as_str()?)?;
    let reason = object.get("reason")?.as_str()?;
    let reason = checked_reason(reason).ok()?;
    match Scope::from_id(object.get("scope")?.as_str()?)? {
        Scope::Layer => (object.get("fp_version").is_none() && object.get("fingerprints").is_none()).then_some(Read::Layer(kind, reason)),
        Scope::Feature => {
            if object.get("fp_version")?.as_u64()? != u64::from(FP_VERSION) {
                return None;
            }
            let bytes = base64::engine::general_purpose::STANDARD.decode(object.get("fingerprints")?.as_str()?).ok()?;
            (!bytes.is_empty() && bytes.len() % 16 == 0).then_some(Read::Features(kind, reason, bytes))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fp(n: u128) -> Fingerprint {
        Fingerprint(n)
    }

    #[test]
    fn an_excluded_feature_is_24_bytes() {
        assert_eq!(std::mem::size_of::<Excluded>(), 24);
    }

    #[test]
    fn exclude_include_and_reasons() {
        let mut e = Exclusions::default();
        assert!(e.is_empty());
        let kind = Kind::GeometryInvalid;
        let c = e.exclude_features(kind, &[fp(3), fp(1), fp(3)], " surveyed: fine ").unwrap();
        assert_eq!(c, Changed { added: 2, ..Changed::default() });
        assert_eq!(e.reason(kind, fp(1)), Some("surveyed: fine"));
        assert!(!e.excludes(kind, fp(2)));
        let c = e.exclude_features(kind, &[fp(1), fp(2)], "sliver, kept on purpose").unwrap();
        assert_eq!(c, Changed { added: 1, reworded: 1, removed: 0 });
        assert_eq!(e.groups().len(), 2);
        assert!(e.exclude_features(kind, &[fp(9)], "  ").is_err());
        assert!(e.exclude_features(kind, &[fp(9)], &"x".repeat(MAX_REASON + 1)).is_err());
        assert_eq!(e.include_features(kind, None, Some("sliver, kept on purpose")).removed, 2);
        assert_eq!(e.fingerprints(kind, None), vec![fp(3)]);
        // The reason no exclusion names any more is let go.
        assert_eq!(e.table.reasons, vec!["surveyed: fine".to_string()]);
        e.exclude_layer(kind, "all fine").unwrap();
        assert_eq!(e.layer_reason(kind), Some("all fine"));
        assert_eq!(e.include_layer(kind).removed, 1);
        assert_eq!(e.include_features(kind, Some(&[fp(3)]), None).removed, 1);
        assert!(e.is_empty());
    }

    #[test]
    fn null_reads_as_none() {
        let read: Exclusions = serde_json::from_value(Value::Null).unwrap();
        assert!(read.is_empty());
    }

    #[test]
    fn excluding_again_with_the_same_reason_changes_nothing() {
        let mut ex = Exclusions::default();
        let fps = [Fingerprint(1), Fingerprint(2)];
        ex.exclude_features(Kind::GeometryInvalid, &fps, "on site").unwrap();
        ex.exclude_layer(Kind::GeometryInvalid, "a sketch").unwrap();
        let copy = ex.clone();
        assert_eq!(ex.exclude_features(Kind::GeometryInvalid, &fps[..1], " on site ").unwrap(), Changed::default());
        assert_eq!(ex.exclude_layer(Kind::GeometryInvalid, "a sketch").unwrap(), Changed::default());
        assert!(ex.shares(&copy), "nothing copied for no change");
        assert_eq!(ex.exclude_features(Kind::GeometryInvalid, &fps, "elsewhere").unwrap().reworded, 2);
    }

    #[test]
    fn a_copy_shares_the_table_until_it_changes() {
        let mut e = Exclusions::default();
        e.exclude_features(Kind::GeometryInvalid, &[fp(1)], "fine").unwrap();
        let copy = e.clone();
        assert!(Arc::ptr_eq(&copy.table, &e.table));
        e.exclude_features(Kind::GeometryInvalid, &[fp(2)], "fine").unwrap();
        assert_eq!(copy.feature_count(Kind::GeometryInvalid), 1);
        assert_eq!(e.feature_count(Kind::GeometryInvalid), 2);
    }

    #[test]
    fn saved_grouped_and_read_back() {
        let mut e = Exclusions::default();
        let kind = Kind::GeometryInvalid;
        e.exclude_features(kind, &[fp(0xab), fp(u128::MAX)], "fine").unwrap();
        e.exclude_layer(kind, "whole layer checked by hand").unwrap();
        let saved = serde_json::to_value(&e).unwrap();
        assert_eq!(saved[0], json!({"kind": "geometry-invalid", "scope": "layer", "reason": "whole layer checked by hand"}));
        assert_eq!(saved[1]["fp_version"], 1);
        assert_eq!(saved[1]["fingerprints"].as_str().unwrap().len(), 44, "two 16-byte digests in base64");
        let read: Exclusions = serde_json::from_value(saved.clone()).unwrap();
        assert_eq!(read.groups(), e.groups());
        assert_eq!(read.fingerprints(kind, None), vec![fp(0xab), fp(u128::MAX)]);
        assert_eq!(serde_json::to_value(&read).unwrap(), saved);
    }

    #[test]
    fn what_this_version_cant_use_is_kept_as_it_was_and_never_matched() {
        let newer = json!([
            {"kind": "attribute-rule", "scope": "feature", "reason": "fine", "fp_version": 1, "fingerprints": "AAAAAAAAAAAAAAAAAAAAAA=="},
            {"kind": "geometry-invalid", "scope": "feature", "reason": "fine", "fp_version": 2, "fingerprints": "AAAAAAAAAAAAAAAAAAAAAA=="},
            {"kind": "geometry-invalid", "scope": "feature", "reason": "fine", "fp_version": 1, "fingerprints": "not base64!"},
            {"kind": "geometry-invalid", "scope": "region", "reason": "fine"},
            {"kind": "geometry-invalid", "scope": "layer", "reason": "fine", "until": "2027-01-01"},
            {"kind": "geometry-invalid", "scope": "layer", "reason": ""},
            7,
        ]);
        let read: Exclusions = serde_json::from_value(newer.clone()).unwrap();
        assert_eq!(read.unused().len(), 7);
        assert!(!read.excludes(Kind::GeometryInvalid, fp(0)));
        assert_eq!(read.layer_reason(Kind::GeometryInvalid), None);
        assert_eq!(serde_json::to_value(&read).unwrap(), newer);
    }

    #[test]
    fn a_group_repeating_a_fingerprint_is_kept_as_it_was() {
        let one = base64::engine::general_purpose::STANDARD.encode(1u128.to_be_bytes());
        let saved = json!([
            {"kind": "geometry-invalid", "scope": "feature", "reason": "first", "fp_version": 1, "fingerprints": one},
            {"kind": "geometry-invalid", "scope": "feature", "reason": "second", "fp_version": 1, "fingerprints": one},
        ]);
        let read: Exclusions = serde_json::from_value(saved.clone()).unwrap();
        assert_eq!(read.unused().len(), 1);
        assert_eq!(read.unread(), 1);
        assert_eq!(read.reason(Kind::GeometryInvalid, fp(1)), Some("first"));
        assert_eq!(serde_json::to_value(&read).unwrap(), saved);
    }

    #[test]
    fn rejected_duplicates_stay_inactive_after_include_save_and_reopen() {
        let one = base64::engine::general_purpose::STANDARD.encode(1u128.to_be_bytes());
        let saved = json!([
            {"kind": "geometry-invalid", "scope": "layer", "reason": "layer first"},
            {"kind": "geometry-invalid", "scope": "layer", "reason": "layer second"},
            {"kind": "geometry-invalid", "scope": "feature", "reason": "first", "fp_version": 1, "fingerprints": one},
            {"kind": "geometry-invalid", "scope": "feature", "reason": "second", "fp_version": 1, "fingerprints": one},
        ]);
        let mut read: Exclusions = serde_json::from_value(saved).unwrap();
        assert_eq!(read.layer_reason(Kind::GeometryInvalid), Some("layer first"));
        assert_eq!(read.reason(Kind::GeometryInvalid, fp(1)), Some("first"));
        assert_eq!(read.unused().len(), 2);

        assert_eq!(read.include_layer(Kind::GeometryInvalid).removed, 1);
        assert_eq!(read.include_features(Kind::GeometryInvalid, Some(&[fp(1)]), None).removed, 1);

        let resaved = serde_json::to_value(&read).unwrap();
        let reopened: Exclusions = serde_json::from_value(resaved).unwrap();
        assert_eq!(reopened.layer_reason(Kind::GeometryInvalid), None);
        assert_eq!(reopened.reason(Kind::GeometryInvalid, fp(1)), None);
        assert_eq!(reopened.unread(), 0, "disarmed duplicates emit no repeat dropped.exclusion notice on reopen");
        assert_eq!(reopened.unused().len(), 2);
        assert_eq!(reopened.unused()[0]["reason"], "layer second");
        assert_eq!(reopened.unused()[1]["reason"], "second");
    }

    /// The marker says nothing of an entry this version can't read: another kind or a newer
    /// fingerprint version carrying it is still unread, and said.
    #[test]
    fn the_duplicate_marker_on_an_entry_it_cant_read_is_still_unread() {
        let one = base64::engine::general_purpose::STANDARD.encode(1u128.to_be_bytes());
        let saved = json!([
            {"kind": "attribute-rule", "scope": "layer", "reason": "fine", "ignored": "duplicate"},
            {"kind": "geometry-invalid", "scope": "feature", "reason": "fine", "fp_version": 2, "fingerprints": one, "ignored": "duplicate"},
            {"kind": "geometry-invalid", "scope": "layer", "reason": "a sketch", "ignored": "duplicate"},
        ]);
        let read: Exclusions = serde_json::from_value(saved.clone()).unwrap();
        assert_eq!(read.unused().len(), 3);
        assert_eq!(read.unread(), 2, "only the readable one is a disarmed duplicate");
        assert_eq!(read.layer_reason(Kind::GeometryInvalid), None, "never applied");
        assert_eq!(serde_json::to_value(&read).unwrap(), saved);
    }

    #[test]
    fn table_key_tracks_identity_without_retaining_dropped_tables() {
        let mut ex = Exclusions::default();
        ex.exclude_features(Kind::GeometryInvalid, &[fp(1)], "fine").unwrap();
        let key = ex.table_key();
        assert!(key.matches(&ex));
        // Mutating while a weak TableKey exists detaches via Arc::make_mut and drops the old table.
        ex.exclude_features(Kind::GeometryInvalid, &[fp(2)], "fine").unwrap();
        assert!(!key.matches(&ex));
        assert_eq!(key.0.strong_count(), 0);
        let copy = ex.clone();
        let key_copy = copy.table_key();
        assert!(key_copy.matches(&ex));
        ex.exclude_features(Kind::GeometryInvalid, &[fp(3)], "fine").unwrap();
        assert!(!key_copy.matches(&ex));
        assert!(key_copy.matches(&copy));
        drop(copy);
        assert_eq!(key_copy.0.strong_count(), 0);
    }

    #[test]
    fn held_bytes_counts_preserved_json_payloads() {
        let big = "A".repeat(64 * 1024);
        let newer = json!([
            {"kind": "geometry-invalid", "scope": "feature", "reason": "fine", "fp_version": 2, "fingerprints": big},
        ]);
        let read: Exclusions = serde_json::from_value(newer).unwrap();
        assert!(read.held_bytes() >= 64 * 1024, "held_bytes should account for preserved JSON strings: {}", read.held_bytes());
    }

    #[test]
    fn clear_unread_stops_repeat_reporting_while_keeping_unused() {
        let newer = json!([{"kind": "attribute-rule", "scope": "layer", "reason": "fine"}]);
        let mut read: Exclusions = serde_json::from_value(newer.clone()).unwrap();
        assert_eq!(read.unread(), 1);
        read.clear_unread();
        assert_eq!(read.unread(), 0);
        assert_eq!(read.unused().len(), 1);
        assert_eq!(serde_json::to_value(&read).unwrap(), newer);
    }
}
