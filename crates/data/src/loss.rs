//! Shared classification for data-loss notices, independent of their wording.
//!
//! A code's identifier is public: scripts match on it (`rustgis-cli run --strict --allow`), so it
//! is never translated, renamed or reused. The guide has an entry for each code ([`GUIDE`]), checked by
//! `the_guide_lists_every_code`.

/// What happened to the data.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LossKind {
    Dropped,
    Changed,
    Approximated,
    Assumed,
}

impl LossKind {
    /// Every kind, in the order the guide lists them.
    pub const ALL: [LossKind; 4] = [Self::Dropped, Self::Changed, Self::Approximated, Self::Assumed];

    /// A language-independent name for this kind of loss.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Dropped => "dropped",
            Self::Changed => "changed",
            Self::Approximated => "approximated",
            Self::Assumed => "assumed",
        }
    }

    /// The kind this identifier names.
    pub fn from_id(id: &str) -> Option<LossKind> {
        Self::ALL.into_iter().find(|kind| kind.id() == id)
    }
}

/// Declares the codes once, so the list of every code can't miss one.
macro_rules! loss_codes {
    ($($code:ident => ($id:literal, $kind:ident, $meaning:literal, $action:literal, $context:literal $(, $field:ident: $value:expr)* $(,)?),)*) => {
        /// The specific cause of a loss. Add causes here so producers use the same code for the
        /// same loss.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        #[non_exhaustive]
        pub enum LossCode {
            $($code,)*
        }

        impl LossCode {
            /// Every code, in the order they are declared.
            pub const ALL: &'static [LossCode] = &[$(Self::$code,)*];

            /// The registry entry that supplies the untranslated identifier and remediation.
            pub const fn spec(self) -> LossSpec {
                match self {
                    $(Self::$code => LossSpec { id: $id, kind: LossKind::$kind, meaning: $meaning, action: $action },)*
                }
            }
        }
    };
}

include!("loss/codes.rs");

#[cfg(test)]
mod guide;

/// The guide's page of loss codes, which has an entry for each, anchored by its identifier.
pub const GUIDE: &str = "https://rustgis.app/user-guide/loss-codes/";

impl LossCode {
    /// The address of this code's entry in the guide: what it means, where it is said and what to
    /// do about it.
    pub fn doc_url(self) -> String {
        format!("{GUIDE}#{}", self.spec().id)
    }

    /// The code this identifier names.
    pub fn from_id(id: &str) -> Option<LossCode> {
        Self::ALL.iter().copied().find(|code| code.spec().id == id)
    }
}

/// A code's identifier, effect on the data, and what the user can do about it.
pub struct LossSpec {
    pub id: &'static str,
    pub kind: LossKind,
    /// What happened to the data, said the same way wherever the code comes from: the app shows it
    /// beside a notice, offline, and the guide's entry opens with it.
    pub meaning: &'static str,
    pub action: &'static str,
}

/// A message produced at the point a reader or tool detects a loss.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LossMessage {
    pub code: LossCode,
    pub text: String,
}

/// Something a reader, writer or tool says, and the loss it reports, if any: the code travels
/// with the text wherever the text goes, to the notice that says it.
///
/// It has no `Display` and turns into no `String`, so a code isn't dropped by formatting the note
/// or passing it on as text: [`Note::prefixed`] and [`Note::map_text`] keep it. The words alone
/// ([`Note::text`], [`Note::as_str`], [`Notes::texts`]) are for sinks that show or store text
/// only, such as a manifest or a refusal's message; a note read through them loses its code.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Note {
    pub text: String,
    pub loss: Option<LossCode>,
    /// What the note counts, for code that groups or adds up notes: it reads this, never the
    /// words, which may be reworded or translated. Boxed, so a note without one stays small.
    pub tally: Option<Box<Tally>>,
}

impl Note {
    /// A note that reports a loss.
    pub fn loss(code: LossCode, text: impl Into<String>) -> Self {
        Self { text: text.into(), loss: Some(code), tally: None }
    }

    /// A note that reports no loss.
    pub fn plain(text: impl Into<String>) -> Self {
        Self { text: text.into(), loss: None, tally: None }
    }

    /// A note that says `tally` in its own words ([`Tally::text`]), with the loss it reports, if any.
    pub fn tallied(loss: Option<LossCode>, tally: Tally) -> Self {
        Self { text: tally.text(), loss, tally: Some(Box::new(tally)) }
    }

    /// The same note, counting `tally`.
    pub fn with_tally(self, tally: Tally) -> Self {
        Self { tally: Some(Box::new(tally)), ..self }
    }

    /// The same note, its text after `prefix: ` (the layer or file it is about).
    pub fn prefixed(self, prefix: &str) -> Self {
        Self { text: format!("{prefix}: {}", self.text), ..self }
    }

    /// The same note, its text changed by `f` (a qualifier added).
    pub fn map_text(self, f: impl FnOnce(String) -> String) -> Self {
        Self { text: f(self.text), ..self }
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    pub fn contains(&self, pattern: &str) -> bool {
        self.text.contains(pattern)
    }

    pub fn starts_with(&self, pattern: &str) -> bool {
        self.text.starts_with(pattern)
    }

    pub fn ends_with(&self, pattern: &str) -> bool {
        self.text.ends_with(pattern)
    }
}

/// A name read from a file (a layer's, a table's) as a notice shows it: its control characters
/// (C0, DEL and C1), which could drive a terminal, written as `\u{..}` escapes; every other
/// character as it is.
pub fn shown(name: &str) -> String {
    name.chars().map(|c| if c.is_control() { c.escape_unicode().to_string() } else { c.to_string() }).collect()
}

impl From<String> for Note {
    fn from(text: String) -> Self {
        Self::plain(text)
    }
}

impl From<&str> for Note {
    fn from(text: &str) -> Self {
        Self::plain(text)
    }
}

impl From<&String> for Note {
    fn from(text: &String) -> Self {
        Self::plain(text.as_str())
    }
}

impl From<LossMessage> for Note {
    fn from(loss: LossMessage) -> Self {
        Self::loss(loss.code, loss.text)
    }
}

/// A plain note equals its words; a note that reports a loss equals no plain text.
impl PartialEq<str> for Note {
    fn eq(&self, other: &str) -> bool {
        self.loss.is_none() && self.text == other
    }
}

impl PartialEq<&str> for Note {
    fn eq(&self, other: &&str) -> bool {
        self == *other
    }
}

impl PartialEq<String> for Note {
    fn eq(&self, other: &String) -> bool {
        self == other.as_str()
    }
}

/// Who found what a [`Tally`] counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Finder {
    /// GDAL's conversion of a file RustGIS doesn't read itself.
    Gdal,
    /// DuckDB's conversion of a table.
    Duckdb,
    /// RustGIS's own check.
    Rustgis,
}

impl Finder {
    fn prefix(self) -> &'static str {
        match self {
            Self::Gdal => "GDAL: ",
            Self::Duckdb => "DuckDB: ",
            Self::Rustgis => "",
        }
    }
}

/// What a [`Tally`] counts.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Counted {
    /// Features or rows of another geometry type than the layer's, left out.
    OtherGeometryType,
    /// Rows without a geometry, left out.
    RowsWithoutGeometry,
    /// Features with an infinite Z or M value, read as missing.
    InfiniteZm,
    /// Features with curves, whose Z or M values GDAL loses as it makes them straight.
    CurveZm,
    /// Lines and polygons that may have been such, where a field hides the types of the shapes.
    HiddenCurveZm,
    /// Features with Z or M values read in x and y only, as GDAL makes the curves of a collection among
    /// them straight only so.
    CollectionZm,
    /// Features with curves, read as straight segments.
    Curves,
    /// Rows that couldn't be read while checking a replacement.
    UnreadableRows,
    /// A layer with no declared coordinate system, left unprojected: its count is 1.
    NoDeclaredCrs,
    /// Integer overflow warnings, whatever value overflowed.
    IntegerOverflow,
    /// Times a converting program gave this warning, in its own words.
    Warning(String),
}

/// What a note counts, how many and who found it: what notes from several layers are grouped and
/// added up by, so that rewording a note changes no decision or total.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Tally {
    pub by: Finder,
    pub counted: Counted,
    /// How many, or `None` where the number isn't known.
    pub count: Option<u64>,
}

impl Tally {
    pub fn new(by: Finder, counted: Counted, count: Option<u64>) -> Self {
        Self { by, counted, count }
    }

    /// What this count says, naming no layer, so that it also says a total over several.
    pub fn text(&self) -> String {
        let n = self.count.map_or_else(|| "an unknown number of".to_string(), |n| n.to_string());
        let what = match (&self.counted, self.by) {
            (Counted::OtherGeometryType, Finder::Duckdb) => match self.count {
                Some(_) => format!("{n} rows of another geometry type were left out"),
                None => format!("{n} rows of another geometry type may have been left out"),
            },
            (Counted::OtherGeometryType, _) => match self.count {
                Some(_) => format!("{n} features of another geometry type were left out"),
                None => format!("{n} features of another geometry type may have been left out"),
            },
            (Counted::RowsWithoutGeometry, _) => match self.count {
                Some(_) => format!("{n} rows without a geometry were left out"),
                None => format!("{n} rows without a geometry may have been left out"),
            },
            (Counted::InfiniteZm, _) => {
                let features = if self.count == Some(1) { "feature" } else { "features" };
                format!("{n} {features} had infinite Z or M values (heights or measures), which are read as missing")
            }
            (Counted::CurveZm, _) => {
                let features = if self.count == Some(1) { "feature" } else { "features" };
                format!("{n} {features} with curves lost Z or M values (heights or measures) as the curves were made straight")
            }
            (Counted::HiddenCurveZm, _) => {
                let features = if self.count == Some(1) { "feature" } else { "features" };
                format!(
                    "{n} {features} lost Z or M values (heights or measures): a field named OGR_GEOMETRY hides which shapes had curves, whose values can't be trusted"
                )
            }
            (Counted::CollectionZm, _) => {
                let features = if self.count == Some(1) { "feature" } else { "features" };
                let lost = if self.count.is_some() { "lost" } else { "may have lost" };
                format!(
                    "{n} {features} {lost} Z or M values (heights or measures), because a collection with curves in the layer is converted in x and y only"
                )
            }
            (Counted::Curves, _) => {
                let features = if self.count == Some(1) { "feature" } else { "features" };
                format!("{n} {features} had curves, which are read as straight segments, with any heights or measures interpolated")
            }
            (Counted::UnreadableRows, _) => format!("{n} rows could not be read while checking the replacement"),
            // Said of each layer that has none, so with no count.
            (Counted::NoDeclaredCrs, _) => "no declared coordinate system; the coordinates were left unprojected".to_string(),
            (Counted::IntegerOverflow, _) => format!("{n} integer overflow warning(s)"),
            (Counted::Warning(line), _) => format!("{line} ({n} occurrence(s))"),
        };
        format!("{}{what}", self.by.prefix())
    }
}

/// What a reader, a source or a write says, in order: plain text pushed onto it stays plain, and
/// a [`Note::loss`] keeps its code.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Notes(Vec<Note>);

impl Notes {
    pub fn new() -> Self {
        Self(Vec::new())
    }

    pub fn push(&mut self, note: impl Into<Note>) {
        self.0.push(note.into());
    }

    pub fn insert(&mut self, at: usize, note: impl Into<Note>) {
        self.0.insert(at, note.into());
    }

    /// Says that `features` more had an infinite height or measure, read as missing: one note,
    /// whose count grows.
    pub(crate) fn count_infinite_zm(&mut self, features: u64) {
        self.count(LossCode::DroppedZm, Counted::InfiniteZm, features);
    }

    /// Says that `features` more had curves, read as straight segments.
    pub(crate) fn count_curves(&mut self, features: u64) {
        self.count(LossCode::ApproximatedCurve, Counted::Curves, features);
    }

    fn count(&mut self, code: LossCode, what: Counted, features: u64) {
        // Called for each feature read: only one that lost something makes the note again.
        if features == 0 {
            return;
        }
        let same = |note: &&mut Note| note.tally.as_ref().is_some_and(|t| t.counted == what);
        let note = self.0.iter_mut().find(same);
        let before = note.as_ref().and_then(|n| n.tally.as_ref()?.count).unwrap_or(0);
        let Some(count) = before.checked_add(features).filter(|n| *n > 0) else { return };
        let counted = Note::tallied(Some(code), Tally::new(Finder::Rustgis, what, Some(count)));
        match note {
            Some(note) => *note = counted,
            None => self.0.push(counted),
        }
    }

    pub fn retain(&mut self, keep: impl FnMut(&Note) -> bool) {
        self.0.retain(keep);
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn truncate(&mut self, len: usize) {
        self.0.truncate(len);
    }

    pub fn drain(&mut self, range: impl std::ops::RangeBounds<usize>) -> std::vec::Drain<'_, Note> {
        self.0.drain(range)
    }

    pub fn dedup(&mut self) {
        self.0.dedup();
    }

    pub fn pop(&mut self) -> Option<Note> {
        self.0.pop()
    }

    /// Their words alone, without their codes: for a sink that shows or stores text only.
    pub fn texts(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(Note::as_str)
    }

    /// Whether one of them has the text `text`, whatever its code: a match by wording alone,
    /// where `==` with a string matches a plain note only.
    pub fn says(&self, text: &str) -> bool {
        self.0.iter().any(|n| n.text == text)
    }

    /// Each, its text after `prefix: `.
    pub fn prefixed(self, prefix: &str) -> Self {
        Self(self.0.into_iter().map(|n| n.prefixed(prefix)).collect())
    }

    pub fn into_vec(self) -> Vec<Note> {
        self.0
    }
}

impl std::ops::Deref for Notes {
    type Target = [Note];
    fn deref(&self) -> &[Note] {
        &self.0
    }
}

impl<N: Into<Note>> Extend<N> for Notes {
    fn extend<I: IntoIterator<Item = N>>(&mut self, notes: I) {
        self.0.extend(notes.into_iter().map(Into::into));
    }
}

impl<N: Into<Note>> FromIterator<N> for Notes {
    fn from_iter<I: IntoIterator<Item = N>>(notes: I) -> Self {
        Self(notes.into_iter().map(Into::into).collect())
    }
}

impl<N: Into<Note>> From<Vec<N>> for Notes {
    fn from(notes: Vec<N>) -> Self {
        notes.into_iter().collect()
    }
}

impl IntoIterator for Notes {
    type Item = Note;
    type IntoIter = std::vec::IntoIter<Note>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

impl<'a> IntoIterator for &'a Notes {
    type Item = &'a Note;
    type IntoIter = std::slice::Iter<'a, Note>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

impl<S, const N: usize> PartialEq<[S; N]> for Notes
where
    Note: PartialEq<S>,
{
    fn eq(&self, other: &[S; N]) -> bool {
        self.0.len() == N && self.0.iter().zip(other).all(|(a, b)| a == b)
    }
}

impl<S> PartialEq<&[S]> for Notes
where
    Note: PartialEq<S>,
{
    fn eq(&self, other: &&[S]) -> bool {
        self.0.len() == other.len() && self.0.iter().zip(other.iter()).all(|(a, b)| a == b)
    }
}

impl<S> PartialEq<Vec<S>> for Notes
where
    Note: PartialEq<S>,
{
    fn eq(&self, other: &Vec<S>) -> bool {
        self.0.len() == other.len() && self.0.iter().zip(other).all(|(a, b)| a == b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A plain note equals its words and a coded one no plain words; prefixing, rewording,
    /// collecting and extending keep a code; `says` matches by wording alone.
    #[test]
    fn notes_keep_their_codes() {
        let plain = Note::plain("3 rows left out");
        let coded = Note::loss(LossCode::DroppedRing, "1 ring left out");
        assert_eq!(plain, "3 rows left out");
        assert_ne!(coded, "1 ring left out");
        assert_eq!(coded.clone().prefixed("a.rss"), Note::loss(LossCode::DroppedRing, "a.rss: 1 ring left out"));
        assert_eq!(coded.clone().map_text(|t| format!("{t}, in the view")).loss, Some(LossCode::DroppedRing));
        let mut notes: Notes = ["first"].into_iter().collect();
        notes.push(coded.clone());
        notes.extend([plain.clone()]);
        assert_eq!(notes.iter().map(|n| n.loss).collect::<Vec<_>>(), [None, Some(LossCode::DroppedRing), None]);
        assert!(notes.says("1 ring left out") && !notes.says("1 ring"));
        assert_eq!(notes.clone().prefixed("x")[1], Note::loss(LossCode::DroppedRing, "x: 1 ring left out"));
        assert_ne!(notes, ["first", "1 ring left out", "3 rows left out"]);
        assert_eq!(Notes::from(vec![String::from("a")]), ["a"]);
    }

    #[test]
    fn codes_are_unique_and_named_after_their_kind() {
        for (i, code) in LossCode::ALL.iter().enumerate() {
            let spec = code.spec();
            assert!(spec.id.starts_with(&format!("{}.", spec.kind.id())), "{} is not under {}", spec.id, spec.kind.id());
            assert!(LossCode::ALL[..i].iter().all(|other| other.spec().id != spec.id), "{} is declared twice", spec.id);
            assert_eq!(LossCode::from_id(spec.id), Some(*code));
        }
        assert_eq!(LossCode::from_id("dropped"), None);
        assert_eq!(LossKind::from_id("assumed"), Some(LossKind::Assumed));
        assert_eq!(LossKind::from_id("dropped.ring"), None);
    }

    #[test]
    fn the_guide_lists_every_code() {
        let guide = include_str!("../../../docs/user-guide/loss-codes.md").replace("\r\n", "\n");
        assert!(guide == guide::render(), "run cargo xtask loss-guide and commit docs/user-guide/loss-codes.md");
        let headings: std::collections::HashSet<_> = guide.lines().filter(|line| line.starts_with("### ")).collect();
        assert_eq!(headings.len(), LossCode::ALL.len());
        for code in LossCode::ALL {
            let id = code.spec().id;
            assert!(code.doc_url().ends_with(&format!("/user-guide/loss-codes/#{id}")));
            assert!(headings.contains(format!("### `{id}` {{ #{id} }}").as_str()));
        }
    }
}
