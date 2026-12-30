//! Non-spatial attribute join (Join Field): joins attributes from a source table or layer
//! to a target table or layer based on matching key values, without any geometry or spatial operations.
//!
//! Conforms to RustGIS zero-panic architecture: bounded allocations, typed error handling,
//! preservation of target ordering, schema preservation, and deterministic collision handling.

use rustgis_data::{Dataset, Field, FieldType, Value, ValueRef, Zone};
use std::collections::HashMap;
use std::fmt::Write;

/// Strategy for handling duplicate matching keys in the source table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DuplicateStrategy {
    /// Use the first matching source record (default).
    First,
    /// Use the last matching source record.
    Last,
    /// Return an error if duplicate keys are encountered in the source table.
    Error,
}

impl DuplicateStrategy {
    pub const ALL: &'static [&'static str] = &["First", "Last", "Error"];

    /// Parses a string into a [`DuplicateStrategy`], case-insensitively.
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "first" => Ok(DuplicateStrategy::First),
            "last" => Ok(DuplicateStrategy::Last),
            "error" => Ok(DuplicateStrategy::Error),
            other => Err(format!("invalid duplicate key strategy '{other}': must be one of {}", Self::ALL.join(", "))),
        }
    }
}

/// Canonical, hashable representation of attribute values for exact key matching.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum JoinKey {
    Int(i64),
    Text(String),
    Bool(bool),
    FloatBits(u64),
    /// A date-time's instant, in microseconds since 1970 UTC, under [`KeyComparison::Instant`].
    Instant(i64),
    /// A clock time that clocks in its field's zone skip, and the moment it is taken as (which tells
    /// two zones apart), in microseconds since 1970. It equals only the same clock time in that
    /// zone, never the hour after it.
    Skipped(i64, i64),
}

impl JoinKey {
    /// Extracts a comparable [`JoinKey`] from a [`Value`].
    /// Returns `None` for null or non-finite floating-point numbers (NaN, infinity),
    /// ensuring that `NULL` never matches `NULL` and `NaN` never matches `NaN`.
    pub fn from_value<'a>(v: impl Into<ValueRef<'a>>) -> Option<Self> {
        let v = v.into();
        match v {
            ValueRef::Null => None,
            ValueRef::Int(i) => Some(JoinKey::Int(i)),
            ValueRef::Text(s) => Some(JoinKey::Text(s.to_owned())),
            ValueRef::Bool(b) => Some(JoinKey::Bool(b)),
            // Dates match as their ISO text, so a date key also matches the same text.
            ValueRef::Date(_) | ValueRef::DateTime(_) => Some(JoinKey::Text(v.to_string())),
            ValueRef::Float(f) => {
                if !f.is_finite() {
                    return None;
                }
                // Normalize whole-number floats to Int so that 10.0 and 10 match across numeric types
                if f.fract() == 0.0 && f >= (i64::MIN as f64) && f < (i64::MAX as f64) {
                    let as_int = f as i64;
                    if (as_int as f64) == f {
                        return Some(JoinKey::Int(as_int));
                    }
                }
                Some(JoinKey::FloatBits(f.to_bits()))
            }
        }
    }

    /// Extracts a [`JoinKey`] for the given comparison: under [`KeyComparison::NumberAsText`] a
    /// whole number is written out in full (`47157000100`, `-5`), so it equals the same digits as text.
    /// Under [`KeyComparison::Instant`], a date-time without a zone is in `zone`, its field's; one
    /// that clocks skip there is [`JoinKey::Skipped`].
    pub(crate) fn from_value_compared<'a>(v: impl Into<ValueRef<'a>>, comparison: KeyComparison, zone: Option<Zone>) -> Option<Self> {
        let v = v.into();
        match (comparison, Self::from_value(v)?) {
            (KeyComparison::NumberAsText, JoinKey::Int(i)) => Some(JoinKey::Text(i.to_string())),
            (KeyComparison::Instant, _) => v.same_moment_key(zone).map(|m| match m.skipped {
                Some(wall) => JoinKey::Skipped(wall, m.at),
                None => JoinKey::Instant(m.at),
            }),
            (_, key) => Some(key),
        }
    }

    /// User-friendly display representation of the key for error messages.
    pub fn display(&self) -> String {
        match self {
            JoinKey::Int(i) => i.to_string(),
            JoinKey::Text(s) => format!("\"{s}\""),
            JoinKey::Bool(b) => b.to_string(),
            JoinKey::FloatBits(bits) => f64::from_bits(*bits).to_string(),
            JoinKey::Instant(us) => rustgis_data::DateTime::with_offset(*us, 0).map_or_else(|| us.to_string(), |t| t.to_string()),
            JoinKey::Skipped(us, _) => rustgis_data::DateTime::local(*us).map_or_else(|| us.to_string(), |t| t.to_string()),
        }
    }
}

/// How the values of two compatible key fields are compared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KeyComparison {
    /// Same type, or both numeric: values compared as they are. A date or date-time key against
    /// a Text key compares as its ISO text.
    Exact,
    /// A Text key against an Integer key (an all-digit id typed as a number in one file and as
    /// text in the other): the numbers are written out in full and compared with the text exactly,
    /// so leading zeros stay meaningful (`"01001"` does not match `1001`). This follows the values,
    /// not the side they come from: a whole number on either side (also a whole `Float` that a
    /// SQLite-backed Integer column can hold) is compared as its text.
    NumberAsText,
    /// Two DateTime keys: compared by instant, so the same moment at different offsets matches.
    Instant,
}

/// How the values of the target and source key fields are compared, or why they can't be.
pub(crate) fn key_comparison(target_field: &Field, source_field: &Field) -> Result<KeyComparison, String> {
    let t_ty = target_field.ty;
    let s_ty = source_field.ty;
    let date_and_text = |a: FieldType, b: FieldType| a.is_temporal() && b == FieldType::Text;
    if t_ty == FieldType::DateTime && s_ty == FieldType::DateTime {
        Ok(KeyComparison::Instant)
    } else if t_ty == s_ty || (t_ty.is_numeric() && s_ty.is_numeric()) || date_and_text(t_ty, s_ty) || date_and_text(s_ty, t_ty) {
        Ok(KeyComparison::Exact)
    } else if matches!((t_ty, s_ty), (FieldType::Text, FieldType::Integer) | (FieldType::Integer, FieldType::Text)) {
        Ok(KeyComparison::NumberAsText)
    } else {
        Err(format!(
            "key field type mismatch: target field '{}' is {}, but source field '{}' is {}; \
             convert one key to the other's type with Add Field and Calculate Field",
            target_field.name,
            t_ty.label(),
            source_field.name,
            s_ty.label()
        ))
    }
}

/// Configuration options for a Join Field operation.
#[derive(Clone, Debug)]
pub struct JoinFieldOptions<'a> {
    pub target_field: &'a str,
    pub join_field: &'a str,
    /// Explicit source fields to transfer. If None, all source fields except the join key field are transferred.
    /// If Some, only the specified non-empty fields are transferred (transfers zero fields if empty).
    pub fields_to_transfer: Option<&'a [String]>,
    /// Optional prefix to prepend to transferred field names.
    pub prefix: &'a str,
    /// Strategy when duplicate matching keys occur in the source table.
    pub duplicate_strategy: DuplicateStrategy,
    /// Name for the output dataset.
    pub output_name: String,
}

/// Result metadata from a successful Join Field execution. Only `join_field` builds one, so
/// it is `non_exhaustive`: a new count can be added without breaking callers.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct JoinFieldReport {
    pub matched_records: usize,
    pub unmatched_records: usize,
    pub total_records: usize,
    pub transferred_fields: usize,
    pub duplicate_keys: usize,
    /// Unmatched target records whose key equals a source key once leading zeros are dropped
    /// (`"01001"` against `1001`): compared as written, they don't match.
    pub leading_zero_mismatches: usize,
    /// The first such pair as written, target key then source key (`"01001"`, `1001`); a text key
    /// longer than [`SAMPLE_KEY_CHARS`] is cut to its start and its length.
    pub leading_zero_example: Option<(String, String)>,
    /// Rows of the join table (after any selection).
    pub source_records: usize,
    /// The first [`KEY_LIST_CAP`] unmatched target keys, in record order ("" for a null key).
    pub unmatched_target_keys: Vec<String>,
    /// Join-table rows whose key matched no target record.
    pub unmatched_join: usize,
    /// The first [`KEY_LIST_CAP`] unmatched join-table keys, in row order ("" for a null key).
    pub unmatched_join_keys: Vec<String>,
    /// Unmatched text keys of the join table that match an unmatched target key once edge spaces,
    /// case and Unicode composition are ignored.
    pub near_misses: usize,
    /// Distinct join-table keys among those near misses (one key can pair with several target keys).
    pub near_miss_keys: usize,
    /// The first [`KEY_LIST_CAP`] of them.
    pub near_miss_pairs: Vec<NearMiss>,
    /// Unmatched target records (rows, not distinct keys) whose text key was not compared for near
    /// misses, because the lookup was already at [`LOOSE_KEYS_CAP`] keys or [`LOOSE_BYTES_CAP`] bytes.
    pub near_miss_unexamined: usize,
    /// Unmatched join-table rows whose text key was not compared for near misses, because
    /// [`LOOSE_KEYS_CAP`] distinct join-table keys had already been compared.
    pub near_miss_join_unexamined: usize,
}

/// How many keys (or pairs) a note names before it says how many more there are.
pub const KEY_LIST_CAP: usize = 10;

/// How many distinct unmatched target keys are held, in loose form, to look for near misses.
pub const LOOSE_KEYS_CAP: usize = 10_000;

/// The most bytes of loose keys held for that lookup, so long keys cannot grow it past the bound
/// that [`LOOSE_KEYS_CAP`] alone would give. Peak of the lookup: this plus about 64 bytes of map
/// overhead per key (`LOOSE_KEYS_CAP` of them), about 4.7 MiB whatever the size of the target.
pub const LOOSE_BYTES_CAP: usize = 4 << 20;

/// How many distinct target keys with the same loose form are kept, so a note can name them all.
pub const SAME_LOOSE_CAP: usize = 4;

/// A join-table key and a target key that differ only in edge spaces, case or Unicode composition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NearMiss {
    pub join_key: String,
    pub target_key: String,
    /// What differs, in words (`case`, `trailing space`, `accent written as two characters`).
    pub reason: String,
}

/// Whether a note must not show `c` as written: control characters (including line and paragraph
/// separators) and bidi controls, which would split the line or reorder the text around the key,
/// and invisible format characters (zero-width spaces and joiners, the word joiner, the byte order
/// mark, the soft hyphen), which would make a key print like another it doesn't match.
fn is_unsafe_in_note(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{2028}'
                | '\u{2029}'
                | '\u{200e}'
                | '\u{200f}'
                | '\u{061c}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2066}'..='\u{2069}'
                | '\u{00ad}'
                | '\u{180e}'
                | '\u{200b}'..='\u{200d}'
                | '\u{2060}'..='\u{2064}'
                | '\u{feff}'
        )
}

/// The most characters of a key a report keeps to show, so a pathological key (megabytes of
/// spaces, say) isn't copied whole into its samples and notes.
pub const SAMPLE_KEY_CHARS: usize = 200;

/// `key` as a report keeps it: whole up to [`SAMPLE_KEY_CHARS`], otherwise its start and how
/// long it is.
fn sample_key(key: &str) -> String {
    match key.char_indices().nth(SAMPLE_KEY_CHARS) {
        Some((cut, _)) => format!("{}… ({} characters)", key.get(..cut).unwrap_or_default(), key.chars().count()),
        None => key.to_string(),
    }
}

/// A key as a note shows it: quoted, or `(empty)` for a null or empty key. Quotes, backslashes,
/// control characters and bidi controls are escaped, so a note stays one line and shows the key
/// that was read.
fn quoted(key: &str) -> String {
    if key.is_empty() {
        return "(empty)".to_string();
    }
    let mut out = String::with_capacity(key.len() + 2);
    out.push('\'');
    for c in key.chars() {
        match c {
            '\'' => out.push_str("\\'"),
            '\\' => out.push_str("\\\\"),
            c if is_unsafe_in_note(c) => out.extend(c.escape_default()),
            c => out.push(c),
        }
    }
    out.push('\'');
    out
}

/// The quoted `keys`, then `… and N more` when `total` is more than they are.
fn key_list(keys: &[String], total: usize) -> String {
    let mut text = keys.iter().map(|k| quoted(k)).collect::<Vec<_>>().join(", ");
    if total > keys.len() {
        let _ = write!(text, ", … and {} more", total - keys.len());
    }
    text
}

impl JoinFieldReport {
    /// The unmatched target records and their first keys, or `None` when every record matched.
    pub fn unmatched_target_notice(&self) -> Option<String> {
        (self.unmatched_records > 0).then(|| {
            format!(
                "{} of {} target records have no match: {}",
                self.unmatched_records,
                self.total_records,
                key_list(&self.unmatched_target_keys, self.unmatched_records)
            )
        })
    }

    /// The join-table rows that matched no target record and their first keys, or `None` when all matched.
    pub fn unmatched_join_notice(&self) -> Option<String> {
        (self.unmatched_join > 0).then(|| {
            format!(
                "{} of {} join-table rows matched no target: {}",
                self.unmatched_join,
                self.source_records,
                key_list(&self.unmatched_join_keys, self.unmatched_join)
            )
        })
    }

    /// The unmatched keys that differ only in edge spaces, case or composition, or `None`.
    pub fn near_miss_notice(&self) -> Option<String> {
        // Without an unmatched join-table key there is nothing a near miss could pair with.
        if self.unmatched_join == 0 {
            return None;
        }
        let mut skipped = Vec::new();
        if self.near_miss_unexamined > 0 {
            skipped.push(format!("{} more unmatched target records", self.near_miss_unexamined));
        }
        if self.near_miss_join_unexamined > 0 {
            skipped.push(format!("{} unmatched join-table rows", self.near_miss_join_unexamined));
        }
        let unexamined = if skipped.is_empty() {
            String::new()
        } else {
            format!(
                " ({} were not checked: the lookup holds at most {LOOSE_KEYS_CAP} keys a side, {} MiB of target keys and {SAME_LOOSE_CAP} target keys per loose form)",
                skipped.join(" and "),
                LOOSE_BYTES_CAP >> 20
            )
        };
        if self.near_misses == 0 {
            return (!skipped.is_empty()).then(|| format!("Near-miss check was partial: none found among the keys compared{unexamined}"));
        }
        let mut pairs = self
            .near_miss_pairs
            .iter()
            .map(|p| format!("{} ~ {} ({})", quoted(&p.join_key), quoted(&p.target_key), p.reason))
            .collect::<Vec<_>>()
            .join(", ");
        if self.near_misses > self.near_miss_pairs.len() {
            let _ = write!(pairs, ", … and {} more", self.near_misses - self.near_miss_pairs.len());
        }
        let keys = if self.near_miss_keys == 1 { "key would" } else { "keys would" };
        Some(format!("{} {keys} match if compared loosely: {pairs}{unexamined}", self.near_miss_keys))
    }

    pub fn message(&self, target_name: &str) -> String {
        let mut msg = format!(
            "Join Field on '{target_name}': {}/{} records matched ({} unmatched, {} fields added)",
            self.matched_records, self.total_records, self.unmatched_records, self.transferred_fields
        );
        if self.duplicate_keys > 0 {
            let _ = write!(msg, " ({} duplicate source keys encountered)", self.duplicate_keys);
        }
        msg
    }

    /// A warning when records were left unmatched only by leading zeros, or `None`.
    pub fn leading_zero_notice(&self) -> Option<String> {
        let (target_key, source_key) = self.leading_zero_example.as_ref().filter(|_| self.leading_zero_mismatches > 0)?;
        Some(format!(
            "Warning: {} record(s) left unmatched because one key has leading zeros the other lacks \
             (first: target key {target_key}, source key {source_key}); keys are compared as written, \
             so give both the same digits, e.g. as text with the zeros kept",
            self.leading_zero_mismatches
        ))
    }
}

/// An all-digit text key with leading zeros, without them (`"01001"` → `"1001"`, `"00"` → `"0"`).
fn without_leading_zeros(s: &str) -> Option<&str> {
    if s.len() < 2 || !s.starts_with('0') || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let rest = s.trim_start_matches('0');
    Some(if rest.is_empty() { "0" } else { rest })
}

/// A key value as the user wrote it: text quoted, numbers bare ([`written_key`]).
fn written(v: ValueRef<'_>) -> String {
    JoinKey::from_value(v).as_ref().map(written_key).unwrap_or_default()
}

/// A key as the user wrote it: text quoted and cut by [`sample_key`] past [`SAMPLE_KEY_CHARS`],
/// other keys as [`JoinKey::display`] gives them.
fn written_key(key: &JoinKey) -> String {
    match key {
        JoinKey::Text(s) => format!("\"{}\"", sample_key(s)),
        other => other.display(),
    }
}

/// A key value as a note lists it: the text itself (cut by [`sample_key`] past
/// [`SAMPLE_KEY_CHARS`]), a number written out, "" for no key.
fn key_label(v: ValueRef<'_>) -> String {
    if let ValueRef::Text(text) = v {
        return sample_key(text);
    }
    match JoinKey::from_value(v) {
        Some(JoinKey::Text(s)) => sample_key(&s),
        Some(other) => other.display(),
        None => String::new(),
    }
}

/// A text key with edge spaces, case and Unicode composition ignored (composed again after
/// lowercasing, which can produce a decomposed form).
fn loose(key: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    key.trim().nfc().collect::<String>().to_lowercase().nfc().collect()
}

/// Why two keys that [`loose`] makes equal differ, in words.
fn loose_reason(join: &str, target: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    let leading = |s: &str| s.get(..s.len().saturating_sub(s.trim_start().len())).unwrap_or_default().to_string();
    let trailing = |s: &str| s.get(s.trim_end().len()..).unwrap_or_default().to_string();
    let (lead, trail) = (leading(join) != leading(target), trailing(join) != trailing(target));
    let (join, target) = (join.trim(), target.trim());
    let mut reasons = Vec::new();
    match (lead, trail) {
        (true, true) => reasons.push("spaces at both ends"),
        (true, false) => reasons.push("leading space"),
        (false, true) => reasons.push("trailing space"),
        (false, false) => {}
    }
    let composed = |s: &str| s.nfc().collect::<String>();
    let case = composed(join) != composed(target);
    let composition = join.to_lowercase() != target.to_lowercase();
    if case {
        reasons.push("case");
    }
    if composition {
        reasons.push("accent written as two characters");
    }
    // The same letters in another character form (`Å` as the angstrom sign or as `Å`), whatever
    // else differs: the keys stay unequal once the spaces are taken away.
    if (!case && !composition && join != target) || reasons.is_empty() {
        reasons.push("a different character form of the same letters");
    }
    reasons.join(" and ")
}

/// Validated key-field indices and comparison mode shared between progress sizing and execution
/// so both always agree on the work units [`join_field`] advances.
#[derive(Clone, Copy)]
pub(crate) struct ResolvedKeys {
    target_key_idx: usize,
    source_key_idx: usize,
    comparison: KeyComparison,
}

impl ResolvedKeys {
    /// Validates `windowed` flags, resolves key field indices case-insensitively, and checks key
    /// type compatibility once for both progress sizing and join execution.
    pub(crate) fn resolve(target: &Dataset, source: &Dataset, target_field: &str, join_field: &str) -> Result<Self, String> {
        if target.windowed {
            return Err("the target layer is streamed; load all features first".into());
        }
        if source.windowed {
            return Err("the source layer is streamed; load all features first".into());
        }
        let target_key_idx = crate::tools::find_field_case_insensitive(target, target_field)?;
        let source_key_idx = crate::tools::find_field_case_insensitive(source, join_field)?;
        let target_key_field = target.fields.get(target_key_idx).ok_or_else(|| "target key field missing".to_string())?;
        let source_key_field = source.fields.get(source_key_idx).ok_or_else(|| "source key field missing".to_string())?;
        let comparison = key_comparison(target_key_field, source_key_field)?;
        Ok(Self { target_key_idx, source_key_idx, comparison })
    }

    /// Progress work units (`source_len` + optional `NumberAsText` scan + `target_len` + the unmatched-keys pass over `source_len`) that
    /// [`join_field_prepared`] advances for datasets of these row counts.
    pub(crate) fn work(self, target_len: usize, source_len: usize) -> usize {
        let extra_scan = if self.comparison == KeyComparison::NumberAsText { source_len } else { 0 };
        source_len.saturating_add(extra_scan).saturating_add(target_len).saturating_add(source_len)
    }
}

/// Whether [`join_field_prepared`] starts its own `control::begin` step or advances within an
/// active caller step (used by `joinField` to share one monotonic bar across subsetting and join).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum JoinProgress {
    /// Start a new `control::begin` step with the join's own work total.
    Start,
    /// Continue the caller's active `control::begin` step without resetting it.
    Continue,
}

/// Executes a non-spatial attribute join from `source` onto `target`.
///
/// Preserves target order, IDs, geometry, existing attributes, and the record count of the
/// provided target dataset (when invoked through the tool, row selections are applied beforehand).
/// Appends selected attributes from `source` based on matching key values.
pub fn join_field(target: &Dataset, source: &Dataset, opts: &JoinFieldOptions<'_>) -> Result<(Dataset, JoinFieldReport), String> {
    let keys = ResolvedKeys::resolve(target, source, opts.target_field, opts.join_field)?;
    join_field_prepared(target, source, opts, keys, JoinProgress::Start)
}

/// Executes [`join_field`] using pre-validated [`ResolvedKeys`] and explicit [`JoinProgress`]
/// ownership.
pub(crate) fn join_field_prepared(
    target: &Dataset,
    source: &Dataset,
    opts: &JoinFieldOptions<'_>,
    keys: ResolvedKeys,
    progress: JoinProgress,
) -> Result<(Dataset, JoinFieldReport), String> {
    let joined = join_rows(target, source, opts, keys, progress, u64::MAX)?;
    joined.map(|(out, report, _)| (out, report)).map_err(|bytes| format!("the joined text needs {bytes} bytes"))
}

/// What [`join_field_within`] gives: the joined data, its report and the bytes of text copied, or
/// as `Err` the bytes of text the keys, or they and the matches, hold, more than the room for them.
pub type Within = Result<(Dataset, JoinFieldReport, u64), u64>;

/// [`join_field`] with at most `room` bytes of text to hold, in the index of the source's keys and
/// copied to the matched rows: past that no column is made.
pub fn join_field_within(target: &Dataset, source: &Dataset, opts: &JoinFieldOptions<'_>, room: u64) -> Result<Within, String> {
    let keys = ResolvedKeys::resolve(target, source, opts.target_field, opts.join_field)?;
    join_rows(target, source, opts, keys, JoinProgress::Start, room)
}

/// The join itself, for [`join_field_prepared`] and [`join_field_within`].
fn join_rows(
    target: &Dataset,
    source: &Dataset,
    opts: &JoinFieldOptions<'_>,
    keys: ResolvedKeys,
    progress: JoinProgress,
    room: u64,
) -> Result<Within, String> {
    let ResolvedKeys { target_key_idx, source_key_idx, comparison } = keys;

    // 1. Resolve which source fields to transfer
    let transfer_indices: Vec<usize> = match opts.fields_to_transfer {
        Some(explicit) => {
            let mut indices = Vec::with_capacity(explicit.len());
            for name in explicit {
                let trimmed = name.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let idx = crate::tools::find_field_case_insensitive(source, trimmed)?;
                if !indices.contains(&idx) {
                    indices.push(idx);
                }
            }
            indices
        }
        None => {
            // Default: all source fields except the source key field
            (0..source.fields.len()).filter(|&i| i != source_key_idx).collect()
        }
    };

    // 2. Build output schema with deterministic collision handling
    let mut out = Dataset::new(opts.output_name.clone(), target.geometry_type, target.fields.clone());
    out.crs = target.crs;
    (out.crs_incomplete, out.zm_dropped) = (target.crs_incomplete, target.zm_dropped);
    out.polygon_on_left = target.polygon_on_left;
    out.windowed = false;

    // Helper: generate a unique field name in `out`
    let make_unique_field = |out_fields: &[Field], base: &str| -> String {
        let mut name = base.to_string();
        let mut k = 1usize;
        while out_fields.iter().any(|f| f.name.eq_ignore_ascii_case(&name)) {
            k += 1;
            name = format!("{base}_{k}");
        }
        name
    };

    for &src_idx in &transfer_indices {
        let src_field = source.fields.get(src_idx).ok_or_else(|| "invalid source field index".to_string())?;
        let proposed = if opts.prefix.is_empty() { src_field.name.clone() } else { format!("{}{}", opts.prefix, src_field.name) };
        let unique_name = make_unique_field(&out.fields, &proposed);
        // The rest of the field, a date-time's zone included, goes with its values.
        let alias = match &src_field.alias {
            Some(a) if unique_name == proposed => Some(a.clone()),
            _ => None,
        };
        out.fields.push(Field { name: unique_name, alias, ..src_field.clone() });
    }

    // 3. Index source records: Map JoinKey -> source feature index
    if progress == JoinProgress::Start {
        crate::control::begin(keys.work(target.features.len(), source.features.len()));
    }
    crate::control::check()?;
    let (target_zone, source_zone) = (target.zone_of(target_key_idx), source.zone_of(source_key_idx));
    // The index holds each source key's text, that of a number matched as text among them, however
    // few rows the target has: counted before it is built.
    let mut key_text = 0u64;
    if room < u64::MAX {
        for (n, row) in source.features.rows().enumerate() {
            if n % 4096 == 4095 {
                crate::control::check()?;
            }
            key_text = key_text.saturating_add(match row.value(source_key_idx) {
                // And again without its leading zeros, where numbers are matched as text.
                ValueRef::Text(text) => {
                    let again = (comparison == KeyComparison::NumberAsText).then(|| without_leading_zeros(text)).flatten();
                    (text.len() + again.map_or(0, str::len)) as u64
                }
                value => match JoinKey::from_value_compared(value, comparison, source_zone) {
                    Some(JoinKey::Text(text)) => text.len() as u64,
                    _ => 0,
                },
            });
        }
        if key_text > room {
            return Ok(Err(key_text));
        }
    }
    let mut source_index: HashMap<JoinKey, usize> = HashMap::with_capacity(source.features.len());
    let mut duplicate_count = 0usize;

    for (s_idx, s_feat) in source.features.rows().enumerate() {
        crate::control::check()?;
        let val = s_feat.value(source_key_idx);
        if let Some(key) = JoinKey::from_value_compared(val, comparison, source_zone) {
            match source_index.entry(key) {
                std::collections::hash_map::Entry::Occupied(mut occ) => {
                    duplicate_count += 1;
                    match opts.duplicate_strategy {
                        DuplicateStrategy::Error => {
                            return Err(format!(
                                "duplicate key {} found in source table under Error duplicate strategy",
                                written_key(occ.key())
                            ));
                        }
                        DuplicateStrategy::First => {}
                        DuplicateStrategy::Last => {
                            occ.insert(s_idx);
                        }
                    }
                }
                std::collections::hash_map::Entry::Vacant(vac) => {
                    vac.insert(s_idx);
                }
            }
        }
        crate::control::advance(1);
    }

    // Source text keys with leading zeros, by their digits without them: a target number that
    // lost its zeros (`1001` for `"01001"`) doesn't match, and the report says so.
    let mut zero_padded_sources: HashMap<String, usize> = HashMap::new();
    if comparison == KeyComparison::NumberAsText {
        for (s_idx, s_feat) in source.features.rows().enumerate() {
            crate::control::check()?;
            if let ValueRef::Text(text) = s_feat.value(source_key_idx)
                && let Some(digits) = without_leading_zeros(text)
            {
                zero_padded_sources.entry(digits.to_string()).or_insert(s_idx);
            }
            crate::control::advance(1);
        }
    }
    let source_key_value = |s_idx: usize| source.features.value(s_idx, source_key_idx);
    let mut leading_zero_mismatches = 0usize;
    let mut leading_zero_example = None;
    // The source rows a target record matched, and what the unmatched target records held: the
    // first few keys to name, and every unmatched text key by its loose form for the near misses.
    let mut source_matched = vec![false; source.features.len()];
    let mut unmatched_target_keys: Vec<String> = Vec::new();
    // Per loose form, the target rows (at most `SAME_LOOSE_CAP`, distinct texts) that hold it.
    let mut unmatched_target_loose: HashMap<String, Vec<usize>> = HashMap::new();
    let mut loose_bytes = 0usize;
    let mut near_miss_unexamined = 0usize;

    // 6. Join records into target
    let target_len = target.features.len();
    let mut matched_records = 0usize;
    // The source row each target row matched; no value is copied until all are.
    let mut matches: Vec<Option<usize>> = Vec::with_capacity(target_len);

    let excess_columns = target.features.width() > target.fields.len();
    for (t_idx, t_feat) in target.features.rows().enumerate() {
        crate::control::check()?;
        if excess_columns && t_feat.values().skip(target.fields.len()).any(|v| !v.is_null()) {
            return Err(format!(
                "target feature {} has {} attributes, exceeding schema field count {}",
                t_feat.id(),
                t_feat.values().len(),
                target.fields.len()
            ));
        }

        let t_val = t_feat.value(target_key_idx);
        let t_key = JoinKey::from_value_compared(t_val, comparison, target_zone);
        let matching_s_idx = t_key.as_ref().and_then(|k| source_index.get(k).copied());
        if matching_s_idx.is_none()
            && comparison == KeyComparison::NumberAsText
            && let Some(JoinKey::Text(text)) = &t_key
        {
            // A target text key with leading zeros against a source key without them, or a target
            // key without them against a source text key with them.
            let near = without_leading_zeros(text)
                .and_then(|digits| source_index.get(&JoinKey::Text(digits.to_string())).copied())
                .or_else(|| zero_padded_sources.get(text).copied());
            if let Some(s_idx) = near {
                leading_zero_mismatches += 1;
                leading_zero_example.get_or_insert_with(|| (written(t_val), written(source_key_value(s_idx))));
            }
        }

        // Unmatched or Null target key: Null in each joined field.
        let s_feat = matching_s_idx.and_then(|s_idx| source.features.row(s_idx));
        if let (Some(s_idx), Some(_)) = (matching_s_idx, s_feat) {
            matched_records += 1;
            if let Some(flag) = source_matched.get_mut(s_idx) {
                *flag = true;
            }
        } else {
            if unmatched_target_keys.len() < KEY_LIST_CAP {
                unmatched_target_keys.push(key_label(t_val));
            }
            if let (ValueRef::Text(text), Some(JoinKey::Text(_))) = (t_val, &t_key) {
                let key = loose(text);
                if let Some(rows) = unmatched_target_loose.get_mut(&key) {
                    let known = rows.iter().any(|&r| matches!(target.features.value(r, target_key_idx), ValueRef::Text(s) if s == text));
                    if known {
                        // The same key again: already held.
                    } else if rows.len() < SAME_LOOSE_CAP {
                        rows.push(t_idx);
                    } else {
                        near_miss_unexamined += 1;
                    }
                } else if unmatched_target_loose.len() < LOOSE_KEYS_CAP && loose_bytes.saturating_add(key.len()) <= LOOSE_BYTES_CAP {
                    loose_bytes += key.len();
                    unmatched_target_loose.insert(key, vec![t_idx]);
                } else {
                    near_miss_unexamined += 1;
                }
            }
        }
        matches.push(matching_s_idx.filter(|_| s_feat.is_some()));
        crate::control::advance(1);
    }

    // The join-table rows no target record matched (a duplicate of a matched key counts as
    // matched), and which of their text keys a target key differs from only loosely. Looks at
    // cancellation in batches: the join's own looks are counted by its progress tests.
    let mut unmatched_join = 0usize;
    let mut unmatched_join_keys: Vec<String> = Vec::new();
    let mut near_misses = 0usize;
    let mut near_miss_keys = 0usize;
    let mut near_miss_join_unexamined = 0usize;
    let mut near_miss_pairs: Vec<NearMiss> = Vec::new();
    let mut near_miss_seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for (s_idx, s_feat) in source.features.rows().enumerate() {
        if s_idx % 4096 == 4095 {
            crate::control::check()?;
        }
        crate::control::advance(1);
        let val = s_feat.value(source_key_idx);
        let first = JoinKey::from_value_compared(val, comparison, source_zone).and_then(|k| source_index.get(&k).copied());
        if first.is_some_and(|first| source_matched.get(first).copied().unwrap_or(false)) {
            continue;
        }
        unmatched_join += 1;
        if unmatched_join_keys.len() < KEY_LIST_CAP {
            unmatched_join_keys.push(key_label(val));
        }
        if let ValueRef::Text(text) = val
            && !unmatched_target_loose.is_empty()
            && let Some(rows) = unmatched_target_loose.get(&loose(text))
            && !near_miss_seen.contains(text)
        {
            // The set of join keys already compared is bounded like the target lookup.
            if near_miss_seen.len() >= LOOSE_KEYS_CAP {
                near_miss_join_unexamined += 1;
                continue;
            }
            near_miss_seen.insert(text);
            let before = near_misses;
            for &t_idx in rows {
                if let ValueRef::Text(target_key) = target.features.value(t_idx, target_key_idx)
                    && target_key != text
                {
                    near_misses += 1;
                    if near_miss_pairs.len() < KEY_LIST_CAP {
                        near_miss_pairs.push(NearMiss {
                            join_key: sample_key(text),
                            target_key: sample_key(target_key),
                            reason: loose_reason(text, target_key),
                        });
                    }
                }
            }
            if near_misses > before {
                near_miss_keys += 1;
            }
        }
    }

    // Text is the value that takes more than its own place, and many rows can copy one long text:
    // counted before any is copied.
    let mut text = 0u64;
    if room < u64::MAX {
        for (n, matched) in matches.iter().enumerate() {
            if n % 4096 == 4095 {
                crate::control::check()?;
            }
            let Some(row) = matched.and_then(|s_idx| source.features.row(s_idx)) else { continue };
            for &src_field_idx in &transfer_indices {
                if let ValueRef::Text(s) = row.value(src_field_idx) {
                    text = text.saturating_add(s.len() as u64);
                }
            }
        }
        if text > room - key_text {
            return Ok(Err(key_text.saturating_add(text)));
        }
    }
    // The joined fields as new columns beside the target's, which the output shares (#2431): only
    // the new columns are new memory.
    let mut joined: Vec<Vec<Value>> = transfer_indices.iter().map(|_| Vec::with_capacity(target_len)).collect();
    for (n, matched) in matches.iter().enumerate() {
        if n % 4096 == 4095 {
            crate::control::check()?;
        }
        let row = matched.and_then(|s_idx| source.features.row(s_idx));
        for (column, &src_field_idx) in joined.iter_mut().zip(&transfer_indices) {
            column.push(row.map(|f| f.value(src_field_idx)).map_or(Value::Null, ValueRef::to_value));
        }
    }

    let mut features = target.features.clone();
    // Rows can hold fewer values than the schema has fields: pad so joined values line up.
    features.fit_values(target.fields.len());
    for column in joined {
        features.push_column(column).map_err(|_| "the joined values don't match the target's rows".to_string())?;
    }
    out.features = features;

    let report = JoinFieldReport {
        matched_records,
        unmatched_records: target_len.saturating_sub(matched_records),
        total_records: target_len,
        transferred_fields: transfer_indices.len(),
        duplicate_keys: duplicate_count,
        leading_zero_mismatches,
        leading_zero_example,
        source_records: source.features.len(),
        unmatched_target_keys,
        unmatched_join,
        unmatched_join_keys,
        near_misses,
        near_miss_keys,
        near_miss_pairs,
        near_miss_unexamined,
        near_miss_join_unexamined,
    };

    Ok(Ok((out, report, text)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_data::{Coord, FieldType, Geometry, GeometryType};

    fn make_table(name: &str, fields: Vec<(&str, FieldType)>, rows: Vec<Vec<Value>>) -> Dataset {
        let schema_fields: Vec<Field> = fields.into_iter().map(|(n, t)| Field::new(n, t)).collect();
        let mut ds = Dataset::new(name, GeometryType::None, schema_fields);
        for r in rows {
            ds.push(None, r);
        }
        ds
    }

    fn make_point_layer(name: &str, fields: Vec<(&str, FieldType)>, rows: Vec<(Coord, Vec<Value>)>) -> Dataset {
        let schema_fields: Vec<Field> = fields.into_iter().map(|(n, t)| Field::new(n, t)).collect();
        let mut ds = Dataset::new(name, GeometryType::Point, schema_fields);
        for (c, r) in rows {
            ds.push(Some(Geometry::Point(c)), r);
        }
        ds
    }

    #[test]
    fn test_basic_one_to_one_join() {
        let target = make_table(
            "target",
            vec![("id", FieldType::Integer), ("name", FieldType::Text)],
            vec![vec![Value::Int(1), Value::Text("Alice".into())], vec![Value::Int(2), Value::Text("Bob".into())]],
        );
        let source = make_table(
            "source",
            vec![("id", FieldType::Integer), ("score", FieldType::Double)],
            vec![vec![Value::Int(1), Value::Float(95.5)], vec![Value::Int(2), Value::Float(88.0)]],
        );
        let opts = JoinFieldOptions {
            target_field: "id",
            join_field: "id",
            fields_to_transfer: None,
            prefix: "",
            duplicate_strategy: DuplicateStrategy::First,
            output_name: "joined".into(),
        };
        let (out, rep) = join_field(&target, &source, &opts).unwrap();
        assert_eq!(rep.matched_records, 2);
        assert_eq!(rep.unmatched_records, 0);
        assert_eq!(out.fields.len(), 3);
        assert_eq!(out.fields[2].name, "score");
        assert_eq!(out.features[0].attrs[2], Value::Float(95.5));
        assert_eq!(out.features[1].attrs[2], Value::Float(88.0));
        // A join adding a few columns must not leave a second copy of the target's column
        // capacity in every output row.
        assert!(out.features.iter().all(|row| row.attrs.capacity() < 2 * target.fields.len()));
    }

    #[test]
    fn test_multiple_source_fields_transferred() {
        let target = make_table("target", vec![("code", FieldType::Text)], vec![vec![Value::Text("A".into())]]);
        let source = make_table(
            "source",
            vec![("code", FieldType::Text), ("val1", FieldType::Integer), ("val2", FieldType::Double), ("val3", FieldType::Boolean)],
            vec![vec![Value::Text("A".into()), Value::Int(10), Value::Float(20.5), Value::Bool(true)]],
        );
        let fields = vec!["val1".to_string(), "val3".to_string()];
        let opts = JoinFieldOptions {
            target_field: "code",
            join_field: "code",
            fields_to_transfer: Some(&fields),
            prefix: "s_",
            duplicate_strategy: DuplicateStrategy::First,
            output_name: "joined".into(),
        };
        let (out, rep) = join_field(&target, &source, &opts).unwrap();
        assert_eq!(rep.matched_records, 1);
        assert_eq!(rep.transferred_fields, 2);
        assert_eq!(out.fields[1].name, "s_val1");
        assert_eq!(out.fields[2].name, "s_val3");
        assert_eq!(out.features[0].attrs[1], Value::Int(10));
        assert_eq!(out.features[0].attrs[2], Value::Bool(true));
    }

    #[test]
    fn test_unmatched_target_keys_and_null_padding() {
        let target =
            make_table("target", vec![("id", FieldType::Integer)], vec![vec![Value::Int(1)], vec![Value::Int(2)], vec![Value::Int(3)]]);
        let source = make_table(
            "source",
            vec![("id", FieldType::Integer), ("note", FieldType::Text)],
            vec![vec![Value::Int(2), Value::Text("found".into())]],
        );
        let opts = JoinFieldOptions {
            target_field: "id",
            join_field: "id",
            fields_to_transfer: None,
            prefix: "",
            duplicate_strategy: DuplicateStrategy::First,
            output_name: "joined".into(),
        };
        let (out, rep) = join_field(&target, &source, &opts).unwrap();
        assert_eq!(rep.matched_records, 1);
        assert_eq!(rep.unmatched_records, 2);
        assert_eq!(out.features[0].attrs[1], Value::Null);
        assert_eq!(out.features[1].attrs[1], Value::Text("found".into()));
        assert_eq!(out.features[2].attrs[1], Value::Null);
    }

    #[test]
    fn test_empty_target_and_source_tables() {
        let empty_target = make_table("t", vec![("id", FieldType::Integer)], vec![]);
        let empty_source = make_table("s", vec![("id", FieldType::Integer), ("v", FieldType::Text)], vec![]);
        let opts = JoinFieldOptions {
            target_field: "id",
            join_field: "id",
            fields_to_transfer: None,
            prefix: "",
            duplicate_strategy: DuplicateStrategy::First,
            output_name: "joined".into(),
        };
        let (out, rep) = join_field(&empty_target, &empty_source, &opts).unwrap();
        assert_eq!(rep.total_records, 0);
        assert_eq!(out.features.len(), 0);
        assert_eq!(out.fields.len(), 2);
    }

    #[test]
    fn test_duplicate_source_keys_strategies() {
        let target = make_table("target", vec![("id", FieldType::Integer)], vec![vec![Value::Int(1)]]);
        let source = make_table(
            "source",
            vec![("id", FieldType::Integer), ("val", FieldType::Text)],
            vec![vec![Value::Int(1), Value::Text("first".into())], vec![Value::Int(1), Value::Text("last".into())]],
        );

        // First strategy
        let mut opts = JoinFieldOptions {
            target_field: "id",
            join_field: "id",
            fields_to_transfer: None,
            prefix: "",
            duplicate_strategy: DuplicateStrategy::First,
            output_name: "out1".into(),
        };
        let (out1, rep1) = join_field(&target, &source, &opts).unwrap();
        assert_eq!(rep1.duplicate_keys, 1);
        assert_eq!(out1.features[0].attrs[1], Value::Text("first".into()));

        // Last strategy
        opts.duplicate_strategy = DuplicateStrategy::Last;
        let (out2, rep2) = join_field(&target, &source, &opts).unwrap();
        assert_eq!(rep2.duplicate_keys, 1);
        assert_eq!(out2.features[0].attrs[1], Value::Text("last".into()));

        // Error strategy
        opts.duplicate_strategy = DuplicateStrategy::Error;
        let err = join_field(&target, &source, &opts).unwrap_err();
        assert!(err.contains("duplicate key 1 found"));
    }

    #[test]
    fn test_duplicate_target_keys() {
        let target =
            make_table("target", vec![("cat", FieldType::Text)], vec![vec![Value::Text("X".into())], vec![Value::Text("X".into())]]);
        let source = make_table(
            "source",
            vec![("cat", FieldType::Text), ("desc", FieldType::Text)],
            vec![vec![Value::Text("X".into()), Value::Text("category X".into())]],
        );
        let opts = JoinFieldOptions {
            target_field: "cat",
            join_field: "cat",
            fields_to_transfer: None,
            prefix: "",
            duplicate_strategy: DuplicateStrategy::First,
            output_name: "out".into(),
        };
        let (out, rep) = join_field(&target, &source, &opts).unwrap();
        assert_eq!(rep.matched_records, 2);
        assert_eq!(out.features[0].attrs[1], Value::Text("category X".into()));
        assert_eq!(out.features[1].attrs[1], Value::Text("category X".into()));
    }

    #[test]
    fn test_null_and_empty_string_distinction() {
        let target = make_table("target", vec![("txt", FieldType::Text)], vec![vec![Value::Text("".into())], vec![Value::Null]]);
        let source = make_table(
            "source",
            vec![("txt", FieldType::Text), ("tag", FieldType::Text)],
            vec![vec![Value::Text("".into()), Value::Text("empty".into())], vec![Value::Null, Value::Text("should_never_match".into())]],
        );
        let opts = JoinFieldOptions {
            target_field: "txt",
            join_field: "txt",
            fields_to_transfer: None,
            prefix: "",
            duplicate_strategy: DuplicateStrategy::First,
            output_name: "out".into(),
        };
        let (out, rep) = join_field(&target, &source, &opts).unwrap();
        assert_eq!(rep.matched_records, 1);
        assert_eq!(rep.unmatched_records, 1);
        assert_eq!(out.features[0].attrs[1], Value::Text("empty".into()));
        assert_eq!(out.features[1].attrs[1], Value::Null);
    }

    #[test]
    fn test_numeric_float_and_int_interop() {
        let target = make_table("target", vec![("id", FieldType::Integer)], vec![vec![Value::Int(42)]]);
        let source = make_table(
            "source",
            vec![("id", FieldType::Double), ("val", FieldType::Text)],
            vec![vec![Value::Float(42.0), Value::Text("matched".into())]],
        );
        let opts = JoinFieldOptions {
            target_field: "id",
            join_field: "id",
            fields_to_transfer: None,
            prefix: "",
            duplicate_strategy: DuplicateStrategy::First,
            output_name: "out".into(),
        };
        let (out, rep) = join_field(&target, &source, &opts).unwrap();
        assert_eq!(rep.matched_records, 1);
        assert_eq!(out.features[0].attrs[1], Value::Text("matched".into()));
    }

    #[test]
    fn test_nan_does_not_match() {
        let target = make_table("target", vec![("val", FieldType::Double)], vec![vec![Value::Float(f64::NAN)]]);
        let source = make_table(
            "source",
            vec![("val", FieldType::Double), ("tag", FieldType::Text)],
            vec![vec![Value::Float(f64::NAN), Value::Text("nan".into())]],
        );
        let opts = JoinFieldOptions {
            target_field: "val",
            join_field: "val",
            fields_to_transfer: None,
            prefix: "",
            duplicate_strategy: DuplicateStrategy::First,
            output_name: "out".into(),
        };
        let (out, rep) = join_field(&target, &source, &opts).unwrap();
        assert_eq!(rep.matched_records, 0);
        assert_eq!(out.features[0].attrs[1], Value::Null);
    }

    #[test]
    fn test_incompatible_key_types_error() {
        let target = make_table("target", vec![("key", FieldType::Text)], vec![]);
        let source = make_table("source", vec![("key", FieldType::Boolean)], vec![]);
        let opts = JoinFieldOptions {
            target_field: "key",
            join_field: "key",
            fields_to_transfer: None,
            prefix: "",
            duplicate_strategy: DuplicateStrategy::First,
            output_name: "out".into(),
        };
        let err = join_field(&target, &source, &opts).unwrap_err();
        assert!(err.contains("key field type mismatch"));
        assert!(err.contains("Add Field and Calculate Field"), "{err}");
    }

    fn key_opts(duplicate_strategy: DuplicateStrategy) -> JoinFieldOptions<'static> {
        JoinFieldOptions {
            target_field: "GEOID",
            join_field: "GEOID",
            fields_to_transfer: None,
            prefix: "",
            duplicate_strategy,
            output_name: "out".into(),
        }
    }

    #[test]
    fn test_text_key_matches_integer_key_both_ways() {
        // TIGER tracts store GEOID as text; the Census Gazetteer CSV reads it as a number.
        let tracts = make_table(
            "tracts",
            vec![("GEOID", FieldType::Text)],
            vec![vec![Value::Text("47157000100".into())], vec![Value::Text("47157000200".into())]],
        );
        let gazetteer = make_table(
            "gazetteer",
            vec![("GEOID", FieldType::Integer), ("ALAND", FieldType::Integer)],
            vec![vec![Value::Int(47157000200), Value::Int(2)], vec![Value::Int(47157000100), Value::Int(1)]],
        );
        let (out, rep) = join_field(&tracts, &gazetteer, &key_opts(DuplicateStrategy::First)).unwrap();
        assert_eq!(rep.matched_records, 2);
        assert_eq!(out.features[0].attrs[1], Value::Int(1));
        assert_eq!(out.features[1].attrs[1], Value::Int(2));
        // The key fields keep their own types.
        assert_eq!(out.fields[0].ty, FieldType::Text);

        let (out, rep) = join_field(&gazetteer, &tracts, &key_opts(DuplicateStrategy::First)).unwrap();
        assert_eq!(rep.matched_records, 2);
        assert_eq!(out.fields[0].ty, FieldType::Integer);
        assert_eq!(out.features[0].attrs[0], Value::Int(47157000200));
    }

    /// The index holds each source key's text, numbers matched as text and a padded code's digits
    /// among them: counted against the room, however few rows the target has.
    #[test]
    fn test_key_text_counts_against_the_room() {
        let within = |target: Value, ty, keys: [Value; 2], key_ty, room| {
            let target = make_table("target", vec![("GEOID", ty)], vec![vec![target]]);
            let rows = keys.into_iter().map(|key| vec![key, Value::Int(1)]).collect();
            let source = make_table("source", vec![("GEOID", key_ty), ("n", FieldType::Integer)], rows);
            join_field_within(&target, &source, &key_opts(DuplicateStrategy::First), room).unwrap().map(|_| ())
        };
        // Numbers matched as text, 3 digits each.
        let numbers = || [Value::Int(100), Value::Int(200)];
        let none = || Value::Text("x".into());
        assert_eq!(within(none(), FieldType::Text, numbers(), FieldType::Integer, 5), Err(6));
        assert_eq!(within(none(), FieldType::Text, numbers(), FieldType::Integer, 6), Ok(()));
        // Text codes, and again without their leading zeros.
        let codes = || [Value::Text("007".into()), Value::Text("010".into())];
        assert_eq!(within(Value::Int(1), FieldType::Integer, codes(), FieldType::Text, 8), Err(9));
        assert_eq!(within(Value::Int(1), FieldType::Integer, codes(), FieldType::Text, 9), Ok(()));
    }

    #[test]
    fn test_number_as_text_is_exact() {
        let target = make_table(
            "target",
            vec![("GEOID", FieldType::Text)],
            vec![
                vec![Value::Text("01001".into())],
                vec![Value::Text("1001".into())],
                vec![Value::Text("-5".into())],
                vec![Value::Text(" 7".into())],
                vec![Value::Text("7.0".into())],
                vec![Value::Null],
            ],
        );
        let source = make_table(
            "source",
            vec![("GEOID", FieldType::Integer), ("tag", FieldType::Text)],
            vec![
                vec![Value::Int(1001), Value::Text("county".into())],
                vec![Value::Int(-5), Value::Text("negative".into())],
                vec![Value::Int(7), Value::Text("seven".into())],
                vec![Value::Null, Value::Text("null".into())],
            ],
        );
        let (out, rep) = join_field(&target, &source, &key_opts(DuplicateStrategy::First)).unwrap();
        let tags: Vec<&Value> = out.features.iter().map(|f| &f.attrs[1]).collect();
        // Leading zeros stay meaningful, text isn't trimmed or parsed, and nulls never match.
        assert_eq!(
            tags,
            [&Value::Null, &Value::Text("county".into()), &Value::Text("negative".into()), &Value::Null, &Value::Null, &Value::Null]
        );
        assert_eq!(rep.matched_records, 2);
        // Only "01001" is a leading-zero miss; " 7" and "7.0" aren't digits, and nulls aren't keys.
        assert_eq!(rep.leading_zero_mismatches, 1);
        assert_eq!(rep.leading_zero_example, Some(("\"01001\"".into(), "1001".into())));
        let notice = rep.leading_zero_notice().unwrap();
        assert!(notice.contains("1 record(s) left unmatched"), "{notice}");
        assert!(notice.contains("target key \"01001\", source key 1001"), "{notice}");
    }

    #[test]
    fn test_leading_zero_misses_are_reported_both_ways() {
        // Target numbers that lost their zeros against source text that kept them.
        let target = make_table(
            "target",
            vec![("GEOID", FieldType::Integer)],
            vec![vec![Value::Int(1001)], vec![Value::Int(7)], vec![Value::Int(0)], vec![Value::Int(42)], vec![Value::Int(5)]],
        );
        let source = make_table(
            "source",
            vec![("GEOID", FieldType::Text), ("tag", FieldType::Text)],
            vec![
                vec![Value::Text("01001".into()), Value::Text("county".into())],
                vec![Value::Text("007".into()), Value::Text("seven".into())],
                vec![Value::Text("00".into()), Value::Text("zero".into())],
                vec![Value::Text("42".into()), Value::Text("answer".into())],
                vec![Value::Text("0x5".into()), Value::Text("hex".into())],
            ],
        );
        let (out, rep) = join_field(&target, &source, &key_opts(DuplicateStrategy::First)).unwrap();
        assert_eq!(out.features.iter().filter(|f| f.attrs[1] != Value::Null).count(), 1, "only 42 matches");
        assert_eq!((rep.matched_records, rep.leading_zero_mismatches), (1, 3));
        assert_eq!(rep.leading_zero_example, Some(("1001".into(), "\"01001\"".into())));
        assert!(rep.leading_zero_notice().unwrap().contains("3 record(s) left unmatched"));

        // The same tables the other way round: target text with zeros against source numbers.
        let (_, rep) = join_field(&source, &target, &key_opts(DuplicateStrategy::First)).unwrap();
        assert_eq!((rep.matched_records, rep.leading_zero_mismatches), (1, 3));
        assert_eq!(rep.leading_zero_example, Some(("\"01001\"".into(), "1001".into())));
    }

    #[test]
    fn test_no_leading_zero_notice_without_a_miss() {
        // Every key matches, or misses with no near match: no notice.
        let target = make_table(
            "target",
            vec![("GEOID", FieldType::Text)],
            vec![vec![Value::Text("0100".into())], vec![Value::Text("0200".into())]],
        );
        let source = make_table(
            "source",
            vec![("GEOID", FieldType::Integer), ("tag", FieldType::Text)],
            vec![vec![Value::Int(100), Value::Text("hundred".into())], vec![Value::Int(300), Value::Text("other".into())]],
        );
        let (_, rep) = join_field(&target, &source, &key_opts(DuplicateStrategy::First)).unwrap();
        assert_eq!((rep.matched_records, rep.leading_zero_mismatches), (0, 1), "premise: \"0100\" is a miss, \"0200\" isn't near");
        let clean =
            make_table("clean", vec![("GEOID", FieldType::Text)], vec![vec![Value::Text("100".into())], vec![Value::Text("200".into())]]);
        let (_, rep) = join_field(&clean, &source, &key_opts(DuplicateStrategy::First)).unwrap();
        assert_eq!((rep.matched_records, rep.leading_zero_mismatches, &rep.leading_zero_example), (1, 0, &None));
        assert_eq!(rep.leading_zero_notice(), None);
        // Same-type text keys are compared exactly, as before, and aren't second-guessed.
        let text_source = make_table("ts", vec![("GEOID", FieldType::Text)], vec![vec![Value::Text("100".into())]]);
        let (_, rep) = join_field(&target, &text_source, &key_opts(DuplicateStrategy::First)).unwrap();
        assert_eq!((rep.matched_records, rep.leading_zero_mismatches), (0, 0));
    }

    #[test]
    fn test_without_leading_zeros() {
        assert_eq!(without_leading_zeros("01001"), Some("1001"));
        assert_eq!(without_leading_zeros("00"), Some("0"));
        assert_eq!(without_leading_zeros("000120"), Some("120"));
        for s in ["", "0", "1001", "10", "0x5", "0 1", "-01", "01.0", "０1"] {
            assert_eq!(without_leading_zeros(s), None, "{s:?}");
        }
    }

    #[test]
    fn test_number_as_text_duplicate_keys() {
        let target = make_table("target", vec![("GEOID", FieldType::Text)], vec![vec![Value::Text("42".into())]]);
        let source = make_table(
            "source",
            vec![("GEOID", FieldType::Integer), ("tag", FieldType::Text)],
            vec![vec![Value::Int(42), Value::Text("first".into())], vec![Value::Int(42), Value::Text("last".into())]],
        );
        let (out, rep) = join_field(&target, &source, &key_opts(DuplicateStrategy::Last)).unwrap();
        assert_eq!(out.features[0].attrs[1], Value::Text("last".into()));
        assert_eq!(rep.duplicate_keys, 1);
        let err = join_field(&target, &source, &key_opts(DuplicateStrategy::Error)).unwrap_err();
        assert!(err.contains("duplicate key \"42\""), "{err}");
    }

    /// The leading-zero warning cuts a long key as the other notes do: its start and its length
    /// (#4569).
    #[test]
    fn long_keys_are_cut_in_the_leading_zero_warning() {
        let target = make_table("target", vec![("GEOID", FieldType::Text)], vec![vec![Value::Text(format!("{}1", "0".repeat(499)))]]);
        let source = make_table(
            "source",
            vec![("GEOID", FieldType::Integer), ("tag", FieldType::Text)],
            vec![vec![Value::Int(1), Value::Text("one".into())]],
        );
        let (_, rep) = join_field(&target, &source, &key_opts(DuplicateStrategy::First)).unwrap();
        let cut = format!("\"{}… (500 characters)\"", "0".repeat(SAMPLE_KEY_CHARS));
        assert_eq!(rep.leading_zero_example, Some((cut.clone(), "1".into())));
        let notice = rep.leading_zero_notice().unwrap();
        assert!(notice.contains(&format!("(first: target key {cut}, source key 1)")), "{notice}");
    }

    /// So does the duplicate-key error (#4569).
    #[test]
    fn long_keys_are_cut_in_the_duplicate_key_error() {
        let long = "x".repeat(500);
        let target = make_table("target", vec![("GEOID", FieldType::Text)], vec![vec![Value::Text("a".into())]]);
        let source = make_table(
            "source",
            vec![("GEOID", FieldType::Text), ("tag", FieldType::Text)],
            vec![vec![Value::Text(long.clone()), Value::Text("first".into())], vec![Value::Text(long), Value::Text("second".into())]],
        );
        let err = join_field(&target, &source, &key_opts(DuplicateStrategy::Error)).unwrap_err();
        let cut = format!("\"{}… (500 characters)\"", "x".repeat(SAMPLE_KEY_CHARS));
        assert_eq!(err, format!("duplicate key {cut} found in source table under Error duplicate strategy"));
    }

    #[test]
    fn test_text_key_against_double_key_is_refused() {
        let target = make_table("target", vec![("GEOID", FieldType::Text)], vec![]);
        let source = make_table("source", vec![("GEOID", FieldType::Double)], vec![]);
        let err = join_field(&target, &source, &key_opts(DuplicateStrategy::First)).unwrap_err();
        assert!(err.contains("key field type mismatch"), "{err}");
    }

    #[test]
    fn test_key_type_compatibility_matrix() {
        use FieldType::*;
        use KeyComparison::*;
        let types = [Integer, Double, Text, Boolean, Date, DateTime];
        for t in types {
            for s in types {
                let expected = match (t, s) {
                    (DateTime, DateTime) => Some(Instant),
                    _ if t == s => Some(Exact),
                    (Integer, Double) | (Double, Integer) => Some(Exact),
                    (Text, Date | DateTime) | (Date | DateTime, Text) => Some(Exact),
                    (Text, Integer) | (Integer, Text) => Some(NumberAsText),
                    _ => None,
                };
                let (a, b) = (Field::new("a", t), Field::new("b", s));
                let got = key_comparison(&a, &b);
                assert_eq!(got.as_ref().ok().copied(), expected, "{t:?} against {s:?}: {got:?}");
                if let Err(e) = got {
                    assert!(e.contains(t.label()) && e.contains(s.label()) && e.contains("Add Field and Calculate Field"), "{e}");
                }
            }
        }
    }

    /// Two date-time keys match by instant: the same moment at different offsets is one key.
    #[test]
    fn test_date_time_keys_match_by_instant() {
        let t = |s: &str| Value::parse(s, FieldType::DateTime);
        let target = make_table("target", vec![("GEOID", FieldType::DateTime)], vec![vec![t("2026-03-05T12:00:00Z")]]);
        let source = make_table(
            "source",
            vec![("GEOID", FieldType::DateTime), ("event", FieldType::Text)],
            vec![vec![t("2026-03-05T13:00:00+01:00"), Value::Text("hearing".into())]],
        );
        let out = join_field(&target, &source, &key_opts(DuplicateStrategy::First)).unwrap().0;
        assert_eq!(out.features[0].attrs[1], Value::Text("hearing".into()));
        assert_eq!(JoinKey::Instant(0).display(), "1970-01-01T00:00:00Z");
    }

    /// Keys without a zone are in their own field's, and the fields a join adds keep theirs.
    #[test]
    fn date_time_keys_match_in_their_fields_zones() {
        let t = |s: &str| Value::parse(s, FieldType::DateTime);
        let matched = |(a, a_zone): (&str, Option<&str>), (b, b_zone): (&str, Option<&str>)| {
            let mut target = make_table("target", vec![("GEOID", FieldType::DateTime)], vec![vec![t(a)]]);
            target.fields[0].zone = a_zone.and_then(Zone::find);
            let mut source =
                make_table("source", vec![("GEOID", FieldType::DateTime), ("at", FieldType::DateTime)], vec![vec![t(b), t(b)]]);
            for f in &mut source.fields {
                f.zone = b_zone.and_then(Zone::find);
            }
            let (out, report) = join_field(&target, &source, &key_opts(DuplicateStrategy::First)).unwrap();
            assert_eq!(out.fields[1].zone, b_zone.and_then(Zone::find));
            report.matched_records == 1
        };
        let (chicago, tokyo) = (Some("America/Chicago"), Some("Asia/Tokyo"));
        assert!(matched(("2026-03-05T14:30:00", chicago), ("2026-03-05T20:30:00Z", None)));
        assert!(matched(("2026-03-05T20:30:00", None), ("2026-03-05T14:30:00", chicago)));
        assert!(matched(("2026-03-05T14:30:00", chicago), ("2026-03-06T05:30:00", tokyo)));
        assert!(!matched(("2026-03-05T14:30:00", chicago), ("2026-03-05T14:30:00Z", None)));
        assert!(matched(("2026-03-05T14:30:00", None), ("2026-03-05T14:30:00Z", None)));
        // Both in one zone, they match as they read: a skipped time isn't the hour after it.
        assert!(matched(("2026-03-08T02:30:00", chicago), ("2026-03-08T02:30:00", chicago)));
        assert!(!matched(("2026-03-08T02:30:00", chicago), ("2026-03-08T03:30:00", chicago)));
        // Another name of the zone is the zone; another zone that skips the same time isn't.
        assert!(matched(("2026-03-08T02:30:00", chicago), ("2026-03-08T02:30:00", Some("US/Central"))));
        assert!(!matched(("2026-03-08T02:30:00", chicago), ("2026-03-08T02:30:00", Some("America/New_York"))));
    }

    /// A record with an offset doesn't change which of the others match: 02:00, which clocks skip
    /// that day, isn't 03:00.
    #[test]
    fn a_time_with_an_offset_does_not_change_how_the_others_match() {
        let t = |s: &str| Value::parse(s, FieldType::DateTime);
        let mut target = make_table("target", vec![("GEOID", FieldType::DateTime)], vec![vec![t("2026-03-08T02:00:00")]]);
        let rows = vec![vec![t("2026-03-08T03:00:00"), Value::Int(1)], vec![t("2026-03-09T00:00:00Z"), Value::Int(2)]];
        let mut source = make_table("source", vec![("GEOID", FieldType::DateTime), ("n", FieldType::Integer)], rows);
        for ds in [&mut target, &mut source] {
            ds.fields[0].zone = Zone::find("America/Chicago");
        }
        let (_, report) = join_field(&target, &source, &key_opts(DuplicateStrategy::First)).unwrap();
        assert_eq!(report.matched_records, 0);
    }

    #[test]
    fn test_date_key_matches_its_iso_text() {
        let target = make_table("target", vec![("GEOID", FieldType::Date)], vec![vec![Value::parse("2026-03-05", FieldType::Date)]]);
        let source = make_table(
            "source",
            vec![("GEOID", FieldType::Text), ("event", FieldType::Text)],
            vec![vec![Value::Text("2026-03-05".into()), Value::Text("hearing".into())]],
        );
        let out = join_field(&target, &source, &key_opts(DuplicateStrategy::First)).unwrap().0;
        assert_eq!(out.features[0].attrs[1], Value::Text("hearing".into()));
    }

    /// Joins one text key against one integer key, both ways round, and says whether they matched.
    fn text_matches_int(text: &str, int: i64) -> bool {
        let text_table = make_table(
            "t",
            vec![("GEOID", FieldType::Text), ("tag", FieldType::Text)],
            vec![vec![Value::Text(text.into()), Value::Text("text side".into())]],
        );
        let int_table = make_table(
            "i",
            vec![("GEOID", FieldType::Integer), ("tag", FieldType::Text)],
            vec![vec![Value::Int(int), Value::Text("int side".into())]],
        );
        let (_, a) = join_field(&text_table, &int_table, &key_opts(DuplicateStrategy::First)).unwrap();
        let (_, b) = join_field(&int_table, &text_table, &key_opts(DuplicateStrategy::First)).unwrap();
        assert_eq!(a.matched_records, b.matched_records, "{text:?} against {int} differs by direction");
        a.matched_records == 1
    }

    #[test]
    fn test_number_as_text_round_trips_every_magnitude() {
        let mut values = vec![0, 1, -1, 9, 10, 99, 100, 1001, 47157000100, i64::MAX, i64::MIN, i64::MAX - 1, i64::MIN + 1];
        let mut p = 1i64;
        while let Some(next) = p.checked_mul(10) {
            values.extend([p - 1, p, p + 1, -p]);
            p = next;
        }
        for n in values {
            assert!(text_matches_int(&n.to_string(), n), "{n}");
            // Spellings of the same number that are not the same text never match.
            for other in [format!("0{n}"), format!("+{n}"), format!(" {n}"), format!("{n} "), format!("{n}.0")] {
                assert!(!text_matches_int(&other, n), "{other:?} matched {n}");
            }
        }
    }

    #[test]
    fn test_number_as_text_rejects_look_alikes() {
        for (text, n) in [
            ("-0", 0),
            ("00", 0),
            ("4_2", 42),
            ("42e0", 42),
            ("0x2A", 42),
            ("4,2", 42),
            ("４２", 42), // full-width digits
            ("٤٢", 42),   // Arabic-Indic digits
            ("42\u{200b}", 42),
            ("", 0),
            ("9223372036854775808", i64::MIN), // past i64::MAX, not a wrap-around
        ] {
            assert!(!text_matches_int(text, n), "{text:?} matched {n}");
        }
    }

    #[test]
    fn test_number_as_text_compares_values_not_declared_types() {
        // Rows can hold values that disagree with their field's type (a hostile or hand-built
        // file): the comparison follows the value, and nothing panics.
        let target = make_table(
            "target",
            vec![("GEOID", FieldType::Integer)],
            vec![
                vec![Value::Float(42.0)],
                vec![Value::Float(42.5)],
                vec![Value::Float(f64::NAN)],
                vec![Value::Text("7".into())],
                vec![Value::Bool(true)],
            ],
        );
        let source = make_table(
            "source",
            vec![("GEOID", FieldType::Text), ("tag", FieldType::Text)],
            vec![
                vec![Value::Text("42".into()), Value::Text("forty-two".into())],
                vec![Value::Text("42.5".into()), Value::Text("fraction".into())],
                vec![Value::Text("NaN".into()), Value::Text("nan".into())],
                vec![Value::Int(7), Value::Text("seven".into())],
                vec![Value::Text("true".into()), Value::Text("bool".into())],
            ],
        );
        let (out, rep) = join_field(&target, &source, &key_opts(DuplicateStrategy::Error)).unwrap();
        let tags: Vec<&Value> = out.features.iter().map(|f| &f.attrs[1]).collect();
        assert_eq!(tags, [&Value::Text("forty-two".into()), &Value::Null, &Value::Null, &Value::Text("seven".into()), &Value::Null]);
        assert_eq!((rep.matched_records, rep.duplicate_keys), (2, 0));
    }

    #[test]
    fn test_exact_comparison_is_unchanged_for_same_type_keys() {
        // Text against text stays exact: no number parsing sneaks in.
        let target =
            make_table("target", vec![("GEOID", FieldType::Text)], vec![vec![Value::Text("042".into())], vec![Value::Text("42".into())]]);
        let source = make_table(
            "source",
            vec![("GEOID", FieldType::Text), ("tag", FieldType::Text)],
            vec![vec![Value::Text("42".into()), Value::Text("hit".into())]],
        );
        let (out, _) = join_field(&target, &source, &key_opts(DuplicateStrategy::First)).unwrap();
        assert_eq!(out.features[0].attrs[1], Value::Null);
        assert_eq!(out.features[1].attrs[1], Value::Text("hit".into()));
        assert_eq!(JoinKey::from_value_compared(&Value::Int(5), KeyComparison::Exact, None), Some(JoinKey::Int(5)));
        assert_eq!(JoinKey::from_value_compared(&Value::Null, KeyComparison::NumberAsText, None), None);
    }

    #[test]
    fn test_field_collision_renaming() {
        let target = make_table(
            "target",
            vec![("id", FieldType::Integer), ("status", FieldType::Text)],
            vec![vec![Value::Int(1), Value::Text("original".into())]],
        );
        let source = make_table(
            "source",
            vec![("id", FieldType::Integer), ("status", FieldType::Text)],
            vec![vec![Value::Int(1), Value::Text("joined".into())]],
        );
        let opts = JoinFieldOptions {
            target_field: "id",
            join_field: "id",
            fields_to_transfer: None,
            prefix: "",
            duplicate_strategy: DuplicateStrategy::First,
            output_name: "out".into(),
        };
        let (out, _) = join_field(&target, &source, &opts).unwrap();
        assert_eq!(out.fields[1].name, "status");
        assert_eq!(out.fields[2].name, "status_2");
        assert_eq!(out.features[0].attrs[1], Value::Text("original".into()));
        assert_eq!(out.features[0].attrs[2], Value::Text("joined".into()));
    }

    #[test]
    fn test_geometry_and_feature_id_preservation() {
        let mut target = make_point_layer(
            "pts",
            vec![("id", FieldType::Integer)],
            vec![(Coord::new(10.0, 20.0), vec![Value::Int(1)]), (Coord::new(30.0, 40.0), vec![Value::Int(2)])],
        );
        target.features.set_id(0, 1007);
        target.features.set_id(1, 2024);
        let source = make_table(
            "source",
            vec![("id", FieldType::Integer), ("note", FieldType::Text)],
            vec![vec![Value::Int(1), Value::Text("point1".into())]],
        );
        let opts = JoinFieldOptions {
            target_field: "id",
            join_field: "id",
            fields_to_transfer: None,
            prefix: "",
            duplicate_strategy: DuplicateStrategy::First,
            output_name: "pts_joined".into(),
        };
        let (out, rep) = join_field(&target, &source, &opts).unwrap();
        assert_eq!(out.geometry_type, GeometryType::Point);
        assert_eq!(out.features.len(), 2);
        assert_eq!(out.features[0].id, 1007);
        assert_eq!(out.features[1].id, 2024);
        assert_eq!(out.features[0].geometry, Some(Geometry::Point(Coord::new(10.0, 20.0))));
        assert_eq!(out.features[1].geometry, Some(Geometry::Point(Coord::new(30.0, 40.0))));
        assert_eq!(rep.matched_records, 1);
    }

    #[test]
    fn test_target_row_attribute_padding_and_alignment() {
        // Schema has 3 fields, but target feature only holds 1 value in attrs
        let schema_fields =
            vec![Field::new("id", FieldType::Integer), Field::new("desc", FieldType::Text), Field::new("category", FieldType::Text)];
        let mut target = Dataset::new("target", GeometryType::None, schema_fields);
        // Missing desc and category in row attrs
        target.features.push_row(rustgis_data::Feature::new(1, None, vec![Value::Int(42)]));

        let source = make_table(
            "source",
            vec![("id", FieldType::Integer), ("rating", FieldType::Double)],
            vec![vec![Value::Int(42), Value::Float(4.9)]],
        );

        let opts = JoinFieldOptions {
            target_field: "id",
            join_field: "id",
            fields_to_transfer: None,
            prefix: "",
            duplicate_strategy: DuplicateStrategy::First,
            output_name: "padded_out".into(),
        };

        let (out, rep) = join_field(&target, &source, &opts).unwrap();
        assert_eq!(rep.matched_records, 1);
        assert_eq!(out.fields.len(), 4);
        assert_eq!(out.fields[0].name, "id");
        assert_eq!(out.fields[1].name, "desc");
        assert_eq!(out.fields[2].name, "category");
        assert_eq!(out.fields[3].name, "rating");

        let row = &out.features[0].attrs;
        assert_eq!(row.len(), 4);
        assert_eq!(row[0], Value::Int(42));
        assert_eq!(row[1], Value::Null); // Padded
        assert_eq!(row[2], Value::Null); // Padded
        assert_eq!(row[3], Value::Float(4.9)); // Joined value lands at correct index!
    }

    #[test]
    fn test_join_key_float_strict_upper_bound_normalization() {
        let f_max = i64::MAX as f64; // 2^63
        let key = JoinKey::from_value(&Value::Float(f_max));
        // Must NOT normalize 2^63 to JoinKey::Int(i64::MAX)
        assert_ne!(key, Some(JoinKey::Int(i64::MAX)));
        assert_eq!(key, Some(JoinKey::FloatBits(f_max.to_bits())));
    }

    #[test]
    fn test_transferred_field_preserves_source_alias() {
        let target = make_table("target", vec![("id", FieldType::Integer)], vec![vec![Value::Int(1)]]);
        let mut source = Dataset::new(
            "source",
            GeometryType::None,
            vec![
                Field::new("id", FieldType::Integer),
                Field { name: "cost".to_string(), ty: FieldType::Double, alias: Some("Estimated Cost ($)".to_string()), zone: None },
            ],
        );
        source.push(None, vec![Value::Int(1), Value::Float(49.99)]);
        let opts = JoinFieldOptions {
            target_field: "id",
            join_field: "id",
            fields_to_transfer: None,
            prefix: "",
            duplicate_strategy: DuplicateStrategy::First,
            output_name: "out".into(),
        };
        let (out, _) = join_field(&target, &source, &opts).unwrap();
        assert_eq!(out.fields.len(), 2);
        assert_eq!(out.fields[1].name, "cost");
        assert_eq!(out.fields[1].alias.as_deref(), Some("Estimated Cost ($)"));
        assert_eq!(out.fields[1].display(), "Estimated Cost ($)");
    }

    #[test]
    fn test_reject_oversized_target_row() {
        let mut target = Dataset::new("target", GeometryType::None, vec![Field::new("id", FieldType::Integer)]);
        target.features.push_row(rustgis_data::Feature::new(10, None, vec![Value::Int(1), Value::Text("unexpected extra value".into())]));
        let source = make_table(
            "source",
            vec![("id", FieldType::Integer), ("val", FieldType::Text)],
            vec![vec![Value::Int(1), Value::Text("ok".into())]],
        );
        let opts = JoinFieldOptions {
            target_field: "id",
            join_field: "id",
            fields_to_transfer: None,
            prefix: "",
            duplicate_strategy: DuplicateStrategy::First,
            output_name: "out".into(),
        };
        let err = join_field(&target, &source, &opts).unwrap_err();
        assert!(err.contains("exceeding schema field count"));

        target.features.set_value(0, 1, Value::Null);
        let (out, _) = join_field(&target, &source, &opts).unwrap();
        assert_eq!(out.features.width(), 2);
        assert_eq!(out.value(0, 1), &Value::Text("ok".into()));
    }

    #[test]
    fn test_reject_windowed_datasets() {
        let mut target = make_table("target", vec![("id", FieldType::Integer)], vec![vec![Value::Int(1)]]);
        let mut source = make_table(
            "source",
            vec![("id", FieldType::Integer), ("v", FieldType::Text)],
            vec![vec![Value::Int(1), Value::Text("x".into())]],
        );
        let opts = JoinFieldOptions {
            target_field: "id",
            join_field: "id",
            fields_to_transfer: None,
            prefix: "",
            duplicate_strategy: DuplicateStrategy::First,
            output_name: "out".into(),
        };

        // Windowed target
        target.windowed = true;
        let err_target = join_field(&target, &source, &opts).unwrap_err();
        assert!(err_target.contains("the target layer is streamed"));

        // Windowed source
        target.windowed = false;
        source.windowed = true;
        let err_source = join_field(&target, &source, &opts).unwrap_err();
        assert!(err_source.contains("the source layer is streamed"));
    }

    #[test]
    fn test_negative_zero_matching() {
        // -0.0 as float should match 0 integer and 0.0 float
        let target = make_table("target", vec![("key", FieldType::Double)], vec![vec![Value::Float(-0.0)]]);
        let source = make_table(
            "source",
            vec![("key", FieldType::Integer), ("label", FieldType::Text)],
            vec![vec![Value::Int(0), Value::Text("zero_matched".into())]],
        );
        let opts = JoinFieldOptions {
            target_field: "key",
            join_field: "key",
            fields_to_transfer: None,
            prefix: "",
            duplicate_strategy: DuplicateStrategy::First,
            output_name: "out".into(),
        };
        let (out, rep) = join_field(&target, &source, &opts).unwrap();
        assert_eq!(rep.matched_records, 1);
        assert_eq!(out.features[0].attrs[1], Value::Text("zero_matched".into()));

        // Check JoinKey directly
        assert_eq!(JoinKey::from_value(&Value::Float(-0.0)), Some(JoinKey::Int(0)));
        assert_eq!(JoinKey::from_value(&Value::Float(0.0)), Some(JoinKey::Int(0)));
        assert_eq!(JoinKey::from_value(&Value::Int(0)), Some(JoinKey::Int(0)));
    }

    #[test]
    fn test_empty_and_blank_fields_transfer_zero_fields() {
        let target = make_table("target", vec![("id", FieldType::Integer)], vec![vec![Value::Int(1)]]);
        let source = make_table(
            "source",
            vec![("id", FieldType::Integer), ("val", FieldType::Text), ("extra", FieldType::Double)],
            vec![vec![Value::Int(1), Value::Text("val1".into()), Value::Float(10.0)]],
        );

        // Explicitly empty slice -> transfers 0 fields (not all non-key fields)
        let empty_fields: [String; 0] = [];
        let opts_empty = JoinFieldOptions {
            target_field: "id",
            join_field: "id",
            fields_to_transfer: Some(&empty_fields),
            prefix: "",
            duplicate_strategy: DuplicateStrategy::First,
            output_name: "out_empty".into(),
        };
        let (out_empty, rep_empty) = join_field(&target, &source, &opts_empty).unwrap();
        assert_eq!(rep_empty.transferred_fields, 0);
        assert_eq!(out_empty.fields.len(), 1); // Only target's "id" field
        assert_eq!(out_empty.features[0].attrs.len(), 1);

        // Blank-only slice -> transfers 0 fields
        let blank_fields = vec!["   ".to_string(), "".to_string()];
        let opts_blank = JoinFieldOptions {
            target_field: "id",
            join_field: "id",
            fields_to_transfer: Some(&blank_fields),
            prefix: "",
            duplicate_strategy: DuplicateStrategy::First,
            output_name: "out_blank".into(),
        };
        let (out_blank, rep_blank) = join_field(&target, &source, &opts_blank).unwrap();
        assert_eq!(rep_blank.transferred_fields, 0);
        assert_eq!(out_blank.fields.len(), 1);
        assert_eq!(out_blank.features[0].attrs.len(), 1);
    }

    #[test]
    fn test_repeated_field_names_deduplicated() {
        let target = make_table("target", vec![("id", FieldType::Integer)], vec![vec![Value::Int(1)]]);
        let source = make_table(
            "source",
            vec![("id", FieldType::Integer), ("cost", FieldType::Double)],
            vec![vec![Value::Int(1), Value::Float(99.0)]],
        );
        let repeated_fields = vec!["cost".to_string(), "cost".to_string()];
        let opts = JoinFieldOptions {
            target_field: "id",
            join_field: "id",
            fields_to_transfer: Some(&repeated_fields),
            prefix: "",
            duplicate_strategy: DuplicateStrategy::First,
            output_name: "out_dedup".into(),
        };
        let (out, rep) = join_field(&target, &source, &opts).unwrap();
        assert_eq!(rep.transferred_fields, 1);
        assert_eq!(out.fields.len(), 2);
        assert_eq!(out.fields[1].name, "cost");
        assert_eq!(out.features[0].attrs[1], Value::Float(99.0));
    }

    #[test]
    fn test_transferred_field_alias_with_prefix_and_collision() {
        let mut target = Dataset::new(
            "target",
            GeometryType::None,
            vec![
                Field::new("id", FieldType::Integer),
                Field { name: "cost".to_string(), ty: FieldType::Double, alias: Some("Existing Cost".to_string()), zone: None },
            ],
        );
        target.push(None, vec![Value::Int(1), Value::Float(10.0)]);

        let mut source = Dataset::new(
            "source",
            GeometryType::None,
            vec![
                Field::new("id", FieldType::Integer),
                Field { name: "cost".to_string(), ty: FieldType::Double, alias: Some("Source Cost".to_string()), zone: None },
            ],
        );
        source.push(None, vec![Value::Int(1), Value::Float(20.0)]);

        // 1. With prefix "src_": no collision, alias is kept as original human-readable label
        let opts_prefix = JoinFieldOptions {
            target_field: "id",
            join_field: "id",
            fields_to_transfer: None,
            prefix: "src_",
            duplicate_strategy: DuplicateStrategy::First,
            output_name: "out_pfx".into(),
        };
        let (out_pfx, _) = join_field(&target, &source, &opts_prefix).unwrap();
        assert_eq!(out_pfx.fields[2].name, "src_cost");
        assert_eq!(out_pfx.fields[2].alias.as_deref(), Some("Source Cost"));
        assert_eq!(out_pfx.fields[2].display(), "Source Cost");

        // 2. Without prefix: collision with target "cost" generates "cost_2" and drops conflicting alias
        let opts_collision = JoinFieldOptions {
            target_field: "id",
            join_field: "id",
            fields_to_transfer: None,
            prefix: "",
            duplicate_strategy: DuplicateStrategy::First,
            output_name: "out_col".into(),
        };
        let (out_col, _) = join_field(&target, &source, &opts_collision).unwrap();
        assert_eq!(out_col.fields[2].name, "cost_2");
        assert_eq!(out_col.fields[2].alias, None);
        assert_eq!(out_col.fields[2].display(), "cost_2");
    }

    #[test]
    fn test_join_field_checks_cancel_and_reports_progress() {
        use crate::control::Control;

        // Case 1: Exact comparison (Integer vs Integer), 5 source rows (one Null key) + 5 target rows + 5 for the unmatched-keys pass => total 15.
        let target = make_table("target", vec![("id", FieldType::Integer)], (1..=5).map(|i| vec![Value::Int(i)]).collect());
        let source = make_table(
            "source",
            vec![("id", FieldType::Integer), ("tag", FieldType::Text)],
            vec![
                vec![Value::Int(1), Value::Text("a".into())],
                vec![Value::Int(2), Value::Text("b".into())],
                vec![Value::Null, Value::Text("null".into())],
                vec![Value::Int(4), Value::Text("d".into())],
                vec![Value::Int(5), Value::Text("e".into())],
            ],
        );
        let opts = JoinFieldOptions {
            target_field: "id",
            join_field: "id",
            fields_to_transfer: None,
            prefix: "",
            duplicate_strategy: DuplicateStrategy::First,
            output_name: "joined".into(),
        };

        let counting = Control::cancelled_at_look(u64::MAX);
        let (out, rep) = crate::run_under("Join Field", &counting, || join_field(&target, &source, &opts)).unwrap();
        assert_eq!(rep.matched_records, 4);
        assert_eq!(out.features.len(), 5);
        assert_eq!(counting.progress(), Some((15, 15)));
        assert_eq!(counting.looked(), 11);

        let cancel_source = Control::cancelled_at_look(3);
        let err = crate::run_under("Join Field", &cancel_source, || join_field(&target, &source, &opts)).unwrap_err();
        assert!(err.contains("cancelled"), "{err}");
        assert_eq!(cancel_source.looked(), 3);
        assert_eq!(cancel_source.progress(), Some((1, 15)));

        let cancel_target = Control::cancelled_at_look(8);
        let err = crate::run_under("Join Field", &cancel_target, || join_field(&target, &source, &opts)).unwrap_err();
        assert!(err.contains("cancelled"), "{err}");
        assert_eq!(cancel_target.looked(), 8);
        assert_eq!(cancel_target.progress(), Some((6, 15)));

        // Case 2: NumberAsText comparison (Text target vs Integer source), 4 rows each => total 16.
        let target_text =
            make_table("target", vec![("GEOID", FieldType::Text)], (1..=4).map(|i| vec![Value::Text(i.to_string())]).collect());
        let source_int = make_table(
            "source",
            vec![("GEOID", FieldType::Integer), ("tag", FieldType::Text)],
            (1..=4).map(|i| vec![Value::Int(i), Value::Text(format!("v{i}"))]).collect(),
        );
        let opts_num = JoinFieldOptions {
            target_field: "GEOID",
            join_field: "GEOID",
            fields_to_transfer: None,
            prefix: "",
            duplicate_strategy: DuplicateStrategy::First,
            output_name: "joined_num".into(),
        };

        let counting_num = Control::cancelled_at_look(u64::MAX);
        let (_, rep_num) = crate::run_under("Join Field", &counting_num, || join_field(&target_text, &source_int, &opts_num)).unwrap();
        assert_eq!(rep_num.matched_records, 4);
        assert_eq!(counting_num.progress(), Some((16, 16)));
        assert_eq!(counting_num.looked(), 13);

        let cancel_scan = Control::cancelled_at_look(7);
        let err = crate::run_under("Join Field", &cancel_scan, || join_field(&target_text, &source_int, &opts_num)).unwrap_err();
        assert!(err.contains("cancelled"), "{err}");
        assert_eq!(cancel_scan.looked(), 7);
        assert_eq!(cancel_scan.progress(), Some((5, 16)));
    }

    #[test]
    fn quoted_keeps_a_note_on_one_line() {
        assert_eq!(quoted("plain"), "'plain'");
        assert_eq!(quoted(""), "(empty)");
        let odd = quoted("it's\nB\\C\t\u{7}");
        assert_eq!(odd, "'it\\'s\\nB\\\\C\\t\\u{7}'");
        assert!(!odd.contains('\n'));
        // Combining marks are text, not control characters: they stay as written.
        assert_eq!(quoted("Co\u{302}te"), "'Co\u{302}te'");

        let mut report = JoinFieldReport {
            matched_records: 0,
            unmatched_records: 1,
            total_records: 1,
            transferred_fields: 0,
            duplicate_keys: 0,
            leading_zero_mismatches: 0,
            leading_zero_example: None,
            source_records: 0,
            unmatched_target_keys: vec!["it's\nhere".into()],
            unmatched_join: 0,
            unmatched_join_keys: Vec::new(),
            near_misses: 0,
            near_miss_keys: 0,
            near_miss_pairs: Vec::new(),
            near_miss_unexamined: 0,
            near_miss_join_unexamined: 0,
        };
        let note = report.unmatched_target_notice().unwrap();
        assert_eq!(note, "1 of 1 target records have no match: 'it\\'s\\nhere'");
        assert_eq!(note.lines().count(), 1);
        assert_eq!(report.near_miss_notice(), None);
        report.near_miss_unexamined = 3;
        // With no unmatched join-table row there is nothing to pair with, so no note.
        assert_eq!(report.near_miss_notice(), None);
        report.unmatched_join = 1;
        let partial = report.near_miss_notice().unwrap();
        assert!(partial.starts_with("Near-miss check was partial"), "{partial}");
        assert!(partial.contains("3 more unmatched target records were not checked"), "{partial}");
        assert!(!partial.contains("No near misses"), "{partial}");
    }

    #[test]
    fn quoted_escapes_separators_and_bidi_controls() {
        for (c, shown) in [
            ('\u{2028}', "\\u{2028}"),
            ('\u{2029}', "\\u{2029}"),
            ('\u{202a}', "\\u{202a}"),
            ('\u{202e}', "\\u{202e}"),
            ('\u{2066}', "\\u{2066}"),
            ('\u{2069}', "\\u{2069}"),
            ('\u{200f}', "\\u{200f}"),
            ('\u{85}', "\\u{85}"),
            ('\r', "\\r"),
            ('\'', "\\'"),
        ] {
            assert_eq!(quoted(&format!("a{c}b")), format!("'a{shown}b'"));
        }
        assert!(quoted("a\u{2067}\u{2028}b").is_ascii());
        // Invisible format characters show, so 'Delta' with a zero-width space doesn't read as 'Delta'.
        for (c, shown) in [('\u{200b}', "\\u{200b}"), ('\u{2060}', "\\u{2060}"), ('\u{feff}', "\\u{feff}"), ('\u{ad}', "\\u{ad}")] {
            assert_eq!(quoted(&format!("Delta{c}")), format!("'Delta{shown}'"));
        }
        // Accents written as two characters are text, not format characters.
        assert_eq!(quoted("e\u{301}"), "'e\u{301}'");
    }

    /// A long key is kept as its start and its length; a short one whole.
    #[test]
    fn sample_keys_are_bounded() {
        let long = format!("{}A", " ".repeat(1 << 20));
        let kept = key_label(ValueRef::Text(&long));
        assert!(kept.ends_with(&format!("… ({} characters)", (1 << 20) + 1)), "{}", kept.len());
        assert!(kept.chars().count() < SAMPLE_KEY_CHARS + 40);
        assert_eq!(key_label(ValueRef::Text("Delta")), "Delta");
        assert_eq!(sample_key(&"é".repeat(SAMPLE_KEY_CHARS)), "é".repeat(SAMPLE_KEY_CHARS));
    }

    #[test]
    fn character_form_is_reported_next_to_a_space_difference() {
        // The angstrom sign U+212B against A-ring U+00C5 plus a trailing space.
        let reason = loose_reason("\u{212b}", "\u{c5} ");
        assert_eq!(reason, "trailing space and a different character form of the same letters");
        // Each alone still reads as before.
        assert_eq!(loose_reason("Delta ", "Delta"), "trailing space");
        assert_eq!(loose_reason("\u{212b}", "\u{c5}"), "a different character form of the same letters");
        assert_eq!(loose_reason("gamma", "Gamma"), "case");
    }

    #[test]
    fn near_miss_lookup_is_bounded_and_says_what_it_skipped() {
        let target_rows = (0..LOOSE_KEYS_CAP + 5).map(|i| vec![Value::Text(format!("k{i}"))]).collect();
        let target = make_table("target", vec![("key", FieldType::Text)], target_rows);
        // The last target key is past the cap, so its near miss cannot be found, and the report counts it.
        let last = format!("K{}", LOOSE_KEYS_CAP + 4);
        let source = make_table("source", vec![("key", FieldType::Text)], vec![vec![Value::Text("K0".into())], vec![Value::Text(last)]]);
        let opts = JoinFieldOptions {
            target_field: "key",
            join_field: "key",
            fields_to_transfer: None,
            prefix: "",
            duplicate_strategy: DuplicateStrategy::First,
            output_name: "joined".into(),
        };
        let (_, rep) = join_field(&target, &source, &opts).unwrap();
        assert_eq!(rep.near_miss_unexamined, 5);
        assert_eq!(rep.near_misses, 1);
        let note = rep.near_miss_notice().unwrap();
        assert!(note.contains("'K0' ~ 'k0' (case)"), "{note}");
        assert!(note.contains("5 more unmatched target records were not checked"), "{note}");
    }

    fn join_texts(target: Vec<&str>, source: Vec<&str>) -> (JoinFieldReport, String) {
        let rows = |keys: Vec<&str>| keys.into_iter().map(|k| vec![Value::Text(k.into())]).collect();
        let target = make_table("target", vec![("key", FieldType::Text)], rows(target));
        let source = make_table("source", vec![("key", FieldType::Text)], rows(source));
        let opts = JoinFieldOptions {
            target_field: "key",
            join_field: "key",
            fields_to_transfer: None,
            prefix: "",
            duplicate_strategy: DuplicateStrategy::First,
            output_name: "joined".into(),
        };
        let (_, rep) = join_field(&target, &source, &opts).unwrap();
        let note = rep.near_miss_notice().unwrap_or_default();
        (rep, note)
    }

    #[test]
    fn a_fully_matched_join_table_gives_no_near_miss_note_past_the_target_cap() {
        let targets: Vec<String> = (0..LOOSE_KEYS_CAP + 20).map(|i| format!("t{i}")).collect();
        let (rep, note) = join_texts(targets.iter().map(String::as_str).collect(), vec!["t0", "t1"]);
        assert!(rep.near_miss_unexamined > 0);
        assert_eq!(rep.unmatched_join, 0);
        assert_eq!(note, "");
    }

    #[test]
    fn near_miss_join_keys_compared_are_bounded_and_counted() {
        let targets: Vec<String> = (0..LOOSE_KEYS_CAP).map(|i| format!("k{i}")).collect();
        let mut joins: Vec<String> = (0..LOOSE_KEYS_CAP).map(|i| format!("K{i}")).collect();
        joins.push(" k0".into());
        let (rep, note) = join_texts(targets.iter().map(String::as_str).collect(), joins.iter().map(String::as_str).collect());
        assert_eq!(rep.near_miss_keys, LOOSE_KEYS_CAP);
        assert_eq!(rep.near_miss_join_unexamined, 1);
        assert!(note.contains("1 unmatched join-table rows were not checked"), "{note}");
    }

    #[test]
    fn near_miss_lookup_is_bounded_in_bytes_too() {
        // Four keys of a quarter of the budget each fill it; the fifth is not held.
        let long = |c: char| c.to_string().repeat(LOOSE_BYTES_CAP / 4);
        let targets = [long('a'), long('b'), long('c'), long('d'), long('e')];
        let (rep, note) = join_texts(targets.iter().map(String::as_str).collect(), vec!["x"]);
        assert_eq!(rep.near_miss_unexamined, 1);
        assert!(note.starts_with("Near-miss check was partial"), "{note}");
    }

    #[test]
    fn near_misses_name_every_target_with_the_same_loose_form() {
        let (rep, note) = join_texts(vec!["A", " a ", "A"], vec!["a"]);
        assert_eq!(rep.near_misses, 2, "{note}");
        // One join key pairs with both targets: the note counts keys, not pairs.
        assert_eq!(rep.near_miss_keys, 1, "{note}");
        assert!(note.starts_with("1 key would match if compared loosely: "), "{note}");
        assert_eq!(rep.near_miss_unexamined, 0);
        assert!(note.contains("'a' ~ 'A' (case)"), "{note}");
        assert!(note.contains("'a' ~ ' a ' (spaces at both ends)"), "{note}");
        // Past the small bound, the rest are counted as not checked.
        let many = ["A", " a", "a ", " A ", "\ta"];
        let (rep, _) = join_texts(many.to_vec(), vec!["a"]);
        assert_eq!(rep.near_misses, SAME_LOOSE_CAP);
        assert_eq!(rep.near_miss_unexamined, 1);
    }
}
