//! Named time zones, for date-times without one of their own (#1994).
//!
//! A [`Zone`] is one of the IANA database's (`America/Chicago`), set on a field
//! ([`crate::Field::zone`]) to say where its clock times were read. It never changes a value: it
//! only says which moment a clock time is, where one is needed. The rules are built in
//! (`jiff-tzdb`), never the computer's own, so a project gives the same answer everywhere.
//!
//! Where clocks go forward some times don't exist, and where they go back some happen twice. Such
//! a time takes the later moment and the earlier one, as RFC 5545 has it: both read the clock at
//! the offset in force before the change.

use std::num::NonZeroU16;
use std::sync::OnceLock;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::date::civil_from_days;

const DAY_US: i64 = 86_400_000_000;

/// A named time zone: its place in the database built in, from 1. Two bytes, so a [`crate::Field`]
/// is no larger for having one, which a table of a million columns would feel.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Zone(NonZeroU16);

/// A zone of the database, its rules parsed when first asked for.
struct Entry {
    name: &'static str,
    /// `None` when the rules built in can't be read, which a test rules out.
    rules: OnceLock<Option<jiff::tz::TimeZone>>,
}

/// How often a clock in a zone shows a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shown {
    Once,
    /// Never: clocks went forward past it.
    Skipped,
    /// Twice: clocks went back over it.
    Repeated,
}

/// The clock times of a field that aren't one moment in its zone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Unclear {
    /// Times that don't exist there, taken as the later moment.
    pub skipped: usize,
    /// Times that happen twice there, taken as the earlier moment.
    pub repeated: usize,
}

impl Unclear {
    pub fn count(&mut self, shown: Shown) {
        match shown {
            Shown::Once => {}
            Shown::Skipped => self.skipped = self.skipped.saturating_add(1),
            Shown::Repeated => self.repeated = self.repeated.saturating_add(1),
        }
    }

    /// What to say of them, one notice a kind: `what` names the field and layer they are in.
    pub fn notes(self, what: &str, zone: Zone) -> Vec<crate::loss::Note> {
        let one = |n: usize, one: &str, many: &str| match n {
            0 => None,
            1 => Some(format!("{what}: 1 date-time {one} in {}", zone.name())),
            n => Some(format!("{what}: {n} date-times {many} in {}", zone.name())),
        };
        let skipped = one(self.skipped, "doesn't exist", "don't exist")
            .map(|t| format!("{t}, as clocks go forward past it there: taken as the later moment"));
        let repeated = one(self.repeated, "happens twice", "happen twice")
            .map(|t| format!("{t}, as clocks go back there: taken as the earlier moment"));
        [skipped, repeated]
            .into_iter()
            .flatten()
            .map(|text| crate::loss::Note::loss(crate::loss::LossCode::AssumedClockTime, text))
            .collect()
    }
}

/// The database's zones, in its order.
fn entries() -> &'static [Entry] {
    static ENTRIES: OnceLock<Vec<Entry>> = OnceLock::new();
    ENTRIES.get_or_init(|| jiff_tzdb::available().map(|name| Entry { name, rules: OnceLock::new() }).collect())
}

/// Whether `values` hold date-times both with a zone of their own and without (a date, too). It
/// stops at the first of each kind.
pub fn mixed<'a>(values: impl IntoIterator<Item = crate::ValueRef<'a>>) -> bool {
    let (mut with, mut without) = (false, false);
    values.into_iter().any(|v| {
        match v {
            crate::ValueRef::DateTime(t) if t.offset().is_some() => with = true,
            crate::ValueRef::DateTime(_) | crate::ValueRef::Date(_) => without = true,
            _ => {}
        }
        with && without
    })
}

/// For each zone of [`entries`], the first with the same rules: `US/Central` is another name of
/// `America/Chicago`.
fn same_rules() -> &'static [usize] {
    static SAME: OnceLock<Vec<usize>> = OnceLock::new();
    SAME.get_or_init(|| {
        let mut first = std::collections::HashMap::new();
        let data = |e: &Entry| jiff_tzdb::get(e.name).map(|(_, data)| data);
        entries().iter().enumerate().map(|(i, e)| *first.entry(data(e)).or_insert(i)).collect()
    })
}

/// The version of the time-zone database built in (`2026e`).
pub fn version() -> &'static str {
    jiff_tzdb::VERSION
}

impl Zone {
    /// Every zone, by name.
    pub fn all() -> impl Iterator<Item = Zone> {
        (1..=u16::try_from(entries().len()).unwrap_or(u16::MAX)).filter_map(NonZeroU16::new).map(Zone)
    }

    /// The zone of this name, whatever the case of its letters.
    pub fn find(name: &str) -> Option<Zone> {
        let name = name.trim();
        Zone::all().find(|z| z.name().eq_ignore_ascii_case(name))
    }

    /// [`find`](Self::find), or why there is none.
    pub fn named(name: &str) -> Result<Zone, String> {
        Zone::find(name).ok_or_else(|| {
            let shown: String = name.chars().filter(|c| !c.is_control()).take(60).collect();
            format!("'{shown}' isn't a time zone RustGIS knows (IANA database {}): give one by name, such as America/Chicago", version())
        })
    }

    /// Whether clocks show the same times here as in `other`: it is the same zone, or another name
    /// of it.
    pub fn same_clock(self, other: Zone) -> bool {
        let rules = |z: Zone| same_rules().get(usize::from(z.0.get()) - 1);
        self == other || rules(self).is_some_and(|mine| rules(other) == Some(mine))
    }

    /// Its name in the database (`America/Chicago`).
    pub fn name(self) -> &'static str {
        self.entry().map_or("UTC", |e| e.name)
    }

    /// Always there: a zone is only made by [`Zone::all`].
    fn entry(self) -> Option<&'static Entry> {
        entries().get(usize::from(self.0.get()) - 1)
    }

    fn rules(self) -> Option<&'static jiff::tz::TimeZone> {
        let entry = self.entry()?;
        entry.rules.get_or_init(|| jiff_tzdb::get(entry.name).and_then(|(name, data)| jiff::tz::TimeZone::tzif(name, data).ok())).as_ref()
    }

    /// The offset from UTC, in seconds, that a clock time (microseconds since 1970, read as if it
    /// were UTC) is taken at here, and how often clocks show it.
    pub fn offset(self, wall: i64) -> (i64, Shown) {
        use jiff::tz::AmbiguousOffset;
        let (Some(rules), Some(at)) = (self.rules(), civil(wall)) else { return (0, Shown::Once) };
        let (offset, shown) = match rules.to_ambiguous_timestamp(at).offset() {
            AmbiguousOffset::Unambiguous { offset } => (offset, Shown::Once),
            AmbiguousOffset::Gap { before, .. } => (before, Shown::Skipped),
            AmbiguousOffset::Fold { before, .. } => (before, Shown::Repeated),
        };
        (i64::from(offset.seconds()), shown)
    }

    /// The moment a clock time is here, both in microseconds since 1970.
    pub fn instant(self, wall: i64) -> i64 {
        wall.saturating_sub(self.offset(wall).0.saturating_mul(1_000_000))
    }
}

/// A clock time to the second, as jiff takes it: no zone changes its offset within one.
fn civil(wall: i64) -> Option<jiff::civil::DateTime> {
    let (y, m, d) = civil_from_days(wall.div_euclid(DAY_US));
    let secs = wall.rem_euclid(DAY_US) / 1_000_000;
    let small = |v: i64| i8::try_from(v).ok();
    jiff::civil::DateTime::new(
        i16::try_from(y).ok()?,
        small(m)?,
        small(d)?,
        small(secs / 3600)?,
        small(secs / 60 % 60)?,
        small(secs % 60)?,
        0,
    )
    .ok()
}

impl std::fmt::Debug for Zone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Zone({})", self.name())
    }
}

impl std::fmt::Display for Zone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

impl Serialize for Zone {
    /// As its name.
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.name())
    }
}

impl<'de> Deserialize<'de> for Zone {
    /// From its name; one this version doesn't know (added to the database since) is an error
    /// naming it, rather than date-times read in UTC without a word.
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Zone::named(&String::deserialize(d)?).map_err(serde::de::Error::custom)
    }
}

#[cfg(feature = "schema")]
impl schemars::JsonSchema for Zone {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Zone".into()
    }
    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "type": "string",
            "description": "A time zone's name in the IANA database, such as America/Chicago. The reader refuses one it doesn't know."
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DateTime;

    /// Every zone is itself by its number, and a field is as small as its two names and type.
    #[test]
    fn a_zone_adds_nothing_to_a_fields_size() {
        assert_eq!(Zone::all().count(), entries().len());
        assert!(Zone::all().zip(entries()).all(|(z, e)| z.name() == e.name && Zone::find(e.name) == Some(z)));
        assert_eq!(size_of::<Option<Zone>>(), 2);
        assert_eq!(size_of::<crate::Field>(), size_of::<(String, Option<String>, usize)>());
    }

    fn us(s: &str) -> i64 {
        DateTime::parse(s).unwrap().micros()
    }

    fn at(zone: &str, wall: &str) -> (String, Shown) {
        let z = Zone::find(zone).unwrap();
        (DateTime::with_offset(z.instant(us(wall)), 0).unwrap().to_string(), z.offset(us(wall)).1)
    }

    #[test]
    fn every_zone_built_in_reads() {
        assert!(Zone::all().count() > 400);
        for z in Zone::all() {
            assert!(z.rules().is_some(), "{z}");
            assert_eq!(Zone::find(z.name()), Some(z));
        }
    }

    /// Winter and summer, a skipped and a repeated hour with the seconds either side of each, a
    /// zone south of the equator, one not on the hour, and one whose change is half an hour.
    #[test]
    fn clock_times_become_moments() {
        use Shown::{Once, Repeated, Skipped};
        for (zone, wall, want, shown) in [
            ("America/Chicago", "2026-01-15T12:00:00", "2026-01-15T18:00:00Z", Once),
            ("America/Chicago", "2026-07-15T12:00:00", "2026-07-15T17:00:00Z", Once),
            ("America/Chicago", "2026-03-08T01:59:59.999999", "2026-03-08T07:59:59.999999Z", Once),
            ("America/Chicago", "2026-03-08T02:00:00", "2026-03-08T08:00:00Z", Skipped),
            ("America/Chicago", "2026-03-08T02:30:00", "2026-03-08T08:30:00Z", Skipped),
            ("America/Chicago", "2026-03-08T03:00:00", "2026-03-08T08:00:00Z", Once),
            ("America/Chicago", "2026-11-01T00:59:59", "2026-11-01T05:59:59Z", Once),
            ("America/Chicago", "2026-11-01T01:30:00", "2026-11-01T06:30:00Z", Repeated),
            ("America/Chicago", "2026-11-01T02:00:00", "2026-11-01T08:00:00Z", Once),
            ("Australia/Sydney", "2026-01-15T12:00:00", "2026-01-15T01:00:00Z", Once),
            ("Asia/Kathmandu", "2026-01-15T12:00:00", "2026-01-15T06:15:00Z", Once),
            ("Australia/Lord_Howe", "2026-10-04T02:15:00", "2026-10-03T15:45:00Z", Skipped),
            ("UTC", "2026-03-08T02:30:00", "2026-03-08T02:30:00Z", Once),
            // Before 1970, and past the changes the database lists.
            ("America/Chicago", "1950-07-01T12:00:00", "1950-07-01T17:00:00Z", Once),
            ("America/Chicago", "2090-07-01T12:00:00", "2090-07-01T17:00:00Z", Once),
        ] {
            assert_eq!(at(zone, wall), (want.to_string(), shown), "{zone} {wall}");
        }
    }

    /// The first and last date-times there are have an answer, though it lies outside the years.
    #[test]
    fn the_ends_of_the_range_are_read() {
        for z in ["America/Chicago", "Asia/Tokyo"].map(|z| Zone::find(z).unwrap()) {
            for wall in ["0001-01-01T00:00:00", "9999-12-31T23:59:59.999999"].map(us) {
                let moved = z.instant(wall).abs_diff(wall);
                assert!(moved > 0 && moved < DAY_US as u64, "{z} {wall}");
            }
            for wall in [i64::MIN, i64::MAX] {
                let _ = z.instant(wall);
            }
        }
    }

    /// Two names of one zone show the same clock: their times compare as they read, as one name's do.
    #[test]
    fn another_name_of_a_zone_is_the_same_clock() {
        let [chicago, central, tokyo] = ["America/Chicago", "US/Central", "Asia/Tokyo"].map(|z| Zone::find(z).unwrap());
        assert!(chicago.same_clock(chicago) && chicago.same_clock(central) && central.same_clock(chicago));
        assert!(!chicago.same_clock(tokyo));
        assert_ne!(chicago, central);
        // Clocks skip 02:30 that day: by moment it would be 03:30.
        let [a, b] = ["2026-03-08T02:30:00", "2026-03-08T03:30:00"].map(|t| crate::DateTime::parse(t).unwrap());
        let cmp = |zone: Zone| {
            let own = |z: Zone| crate::value::Clock::Field(Some(z));
            crate::ValueRef::DateTime(a).cmp_moments(own(chicago), crate::ValueRef::DateTime(b), own(zone))
        };
        assert_eq!(cmp(central), Some(std::cmp::Ordering::Less));
        assert_eq!(cmp(central), cmp(chicago));
    }

    #[test]
    fn a_zone_is_saved_by_name_and_an_unknown_one_refused() {
        let z = Zone::find(" america/chicago ").unwrap();
        assert_eq!(serde_json::to_string(&z).unwrap(), r#""America/Chicago""#);
        assert_eq!(serde_json::from_str::<Zone>(r#""America/Chicago""#).unwrap(), z);
        let e = serde_json::from_str::<Zone>(r#""Mars/Olympus""#).unwrap_err().to_string();
        assert!(e.contains("'Mars/Olympus' isn't a time zone RustGIS knows"), "{e}");
    }
}
