//! Calendar dates and date-times held in fields: [`Date`] (a day) and [`DateTime`] (a moment).
//!
//! Both are plain integers, so nothing reads the clock and the browser build is unaffected. They
//! cover the years 1 to 9999 (the range every format with dates can hold) and print as ISO 8601.
//! A date-time with a zone is stored as that instant and keeps its offset; one without a zone
//! stays the wall-clock time it says and isn't relabelled as UTC. For comparison, a date is its
//! midnight, and a date-time without a zone reads as if it were UTC.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

const DAY_US: i64 = 86_400_000_000;
const MINUTE_US: i64 = 60_000_000;
/// The days from 1970-01-01 to 0001-01-01 and to 9999-12-31.
const MIN_DAYS: i32 = -719_162;
const MAX_DAYS: i32 = 2_932_896;
/// The largest offset from UTC a date-time may carry, in minutes (±18:00, as ISO 8601 and most
/// databases allow).
const MAX_OFFSET_MIN: i16 = 18 * 60;

/// A calendar day: days since 1970-01-01, from year 1 to 9999.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Date(i32);

impl Date {
    /// The day `year-month-day`, if it exists and falls in years 1 to 9999.
    pub fn from_ymd(year: i64, month: i64, day: i64) -> Option<Date> {
        if !(1..=9999).contains(&year) || !(1..=12).contains(&month) || day < 1 || day > days_in_month(year, month) {
            return None;
        }
        i32::try_from(days_from_civil(year, month, day)).ok().map(Date)
    }

    /// The day `days` after 1970-01-01, if it falls in years 1 to 9999.
    pub fn from_days(days: i64) -> Option<Date> {
        i32::try_from(days).ok().filter(|d| (MIN_DAYS..=MAX_DAYS).contains(d)).map(Date)
    }

    /// Days since 1970-01-01.
    pub fn days(self) -> i32 {
        self.0
    }

    /// The day [`days`](Self::days) gave, unchecked: for storage that keeps a date's days and
    /// hands them back (a typed column chunk), never for days from outside.
    pub(crate) fn from_stored(days: i32) -> Date {
        Date(days)
    }

    /// The year, month and day.
    pub fn ymd(self) -> (i64, i64, i64) {
        civil_from_days(i64::from(self.0))
    }

    /// Reads `YYYY-MM-DD`, and nothing else: no time, no zone, no other separators.
    pub fn parse(s: &str) -> Option<Date> {
        let b = s.trim().as_bytes();
        if b.len() != 10 || b.get(4) != Some(&b'-') || b.get(7) != Some(&b'-') {
            return None;
        }
        Date::from_ymd(digits(b.get(0..4)?)?, digits(b.get(5..7)?)?, digits(b.get(8..10)?)?)
    }

    /// Its midnight, as microseconds since 1970 (how dates and date-times compare).
    pub fn sort_key(self) -> i64 {
        i64::from(self.0) * DAY_US
    }
}

impl std::fmt::Display for Date {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (y, m, d) = self.ymd();
        write!(f, "{y:04}-{m:02}-{d:02}")
    }
}

/// A moment: microseconds since 1970-01-01, and the offset from UTC in minutes when it has a
/// zone. With an offset, `micros` is the instant in UTC; without one, it's the wall-clock time
/// as if it were UTC.
///
/// `==` and hashing compare what is stored, offset included, so `12:00Z` and `13:00+01:00` are
/// different values: changing one to the other is an edit that undo and saving must see.
/// Ordering ([`sort_key`](Self::sort_key), and `Value`'s `partial_cmp`) compares the instant,
/// where the two are equal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DateTime {
    micros: i64,
    offset: Option<i16>,
}

impl DateTime {
    /// A wall-clock time without a zone, in years 1 to 9999.
    pub fn local(micros: i64) -> Option<DateTime> {
        in_range(micros).then_some(DateTime { micros, offset: None })
    }

    /// The instant `micros` (UTC), shown at `offset_min` minutes from UTC (`0` is `Z`).
    pub fn with_offset(micros: i64, offset_min: i16) -> Option<DateTime> {
        let shown = micros.checked_add(i64::from(offset_min) * MINUTE_US)?;
        (offset_min.unsigned_abs() <= MAX_OFFSET_MIN.unsigned_abs() && in_range(micros) && in_range(shown))
            .then_some(DateTime { micros, offset: Some(offset_min) })
    }

    /// Microseconds since 1970: the UTC instant with a zone, the wall-clock time without one.
    pub fn micros(self) -> i64 {
        self.micros
    }

    /// The offset from UTC in minutes, when it has a zone.
    pub fn offset(self) -> Option<i16> {
        self.offset
    }

    /// The date-time [`micros`](Self::micros) and [`offset`](Self::offset) gave, unchecked: for
    /// storage that keeps a date-time's parts and hands them back (a typed column chunk), never
    /// for parts from outside.
    pub(crate) fn from_stored(micros: i64, offset: Option<i16>) -> DateTime {
        DateTime { micros, offset }
    }

    /// The midnight starting a day, without a zone.
    pub fn from_date(d: Date) -> DateTime {
        DateTime { micros: d.sort_key(), offset: None }
    }

    /// Reads `YYYY-MM-DD`, then optionally `T` or a space and `HH:MM[:SS[.ffffff]]`, then
    /// optionally `Z` or an offset (`+05:30`, `-0800`, `+02`). A date alone is its midnight.
    /// Digits past microseconds are refused unless they're zeros, so nothing is cut; a reader
    /// that says how many it rounded uses [`parse_rounding`](Self::parse_rounding).
    pub fn parse(s: &str) -> Option<DateTime> {
        DateTime::parse_rounding(s).filter(|(_, rounded)| !rounded).map(|(t, _)| t)
    }

    /// [`parse`](Self::parse), but digits past microseconds round to the nearest microsecond (halves
    /// up, cut instead at the end of year 9999, where rounding up would leave the range). The
    /// boolean says that nonzero digits were lost, for the reader to count.
    pub fn parse_rounding(s: &str) -> Option<(DateTime, bool)> {
        let s = s.trim();
        let date = Date::parse(s.get(..10)?)?;
        let rest = s.get(10..)?;
        if rest.is_empty() {
            return Some((DateTime::from_date(date), false));
        }
        let rest = rest.strip_prefix(['T', 't', ' '])?;
        // The zone starts at `Z` or at a sign after the clock.
        let (clock, zone) = match rest.find(['Z', 'z', '+', '-']) {
            Some(i) => (rest.get(..i)?, Some(rest.get(i..)?)),
            None => (rest, None),
        };
        let b = clock.as_bytes();
        if b.len() < 5 || b.get(2) != Some(&b':') {
            return None;
        }
        let (h, m) = (digits(b.get(0..2)?)?, digits(b.get(3..5)?)?);
        let mut us = 0i64;
        let mut sec = 0i64;
        // The first digit past the microsecond, and whether any of them isn't zero.
        let (mut next, mut cut) = (0u8, false);
        if b.len() > 5 {
            if b.get(5) != Some(&b':') || b.len() < 8 {
                return None;
            }
            sec = digits(b.get(6..8)?)?;
            if b.len() > 8 {
                let frac = b.get(8..)?.strip_prefix(b".")?;
                if frac.is_empty() || !frac.iter().all(u8::is_ascii_digit) {
                    return None;
                }
                for i in 0..6 {
                    us = us * 10 + frac.get(i).map(|c| i64::from(c - b'0')).unwrap_or(0);
                }
                next = frac.get(6).map_or(0, |c| c - b'0');
                cut = frac.iter().skip(6).any(|&c| c != b'0');
            }
        }
        if h > 23 || m > 59 || sec > 59 {
            return None;
        }
        let wall = date.sort_key() + ((h * 60 + m) * 60 + sec) * 1_000_000 + us;
        let at = |wall: i64| -> Option<DateTime> {
            match zone {
                None => DateTime::local(wall),
                Some(z) if z.eq_ignore_ascii_case("z") => DateTime::with_offset(wall, 0),
                // `Z` followed by more (`Z0200`) is no zone: refused, not read as an offset.
                Some(z) if !z.starts_with(['+', '-']) => None,
                Some(z) => {
                    let sign = if z.starts_with('-') { -1 } else { 1 };
                    let z = z.get(1..)?.as_bytes();
                    let (hh, mm) = match z.len() {
                        2 => (digits(z)?, 0),
                        4 => (digits(z.get(0..2)?)?, digits(z.get(2..4)?)?),
                        5 if z.get(2) == Some(&b':') => (digits(z.get(0..2)?)?, digits(z.get(3..5)?)?),
                        _ => return None,
                    };
                    if mm > 59 {
                        return None;
                    }
                    let off = i16::try_from(sign * (hh * 60 + mm)).ok()?;
                    DateTime::with_offset(wall.checked_sub(i64::from(off) * MINUTE_US)?, off)
                }
            }
        };
        // Rounded up when it fits; cut when that would leave the range.
        let rounded = if next >= 5 { at(wall + 1).or_else(|| at(wall)) } else { at(wall) };
        rounded.map(|t| (t, cut))
    }

    /// Whether its day says all of it: midnight, without a zone. Otherwise [`date`](Self::date)
    /// drops its time or its zone.
    pub fn is_date(self) -> bool {
        self == DateTime::from_date(self.date())
    }

    /// The day it falls on, as it's shown (in its own offset).
    pub fn date(self) -> Date {
        Date(self.shown().div_euclid(DAY_US) as i32)
    }

    /// How it compares with dates and other date-times: the instant, with a time without a
    /// zone read as UTC.
    pub fn sort_key(self) -> i64 {
        self.micros
    }

    /// The wall-clock time it shows, as microseconds since 1970.
    fn shown(self) -> i64 {
        self.micros + i64::from(self.offset.unwrap_or(0)) * MINUTE_US
    }
}

impl std::fmt::Display for DateTime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let shown = self.shown();
        let us = shown.rem_euclid(DAY_US);
        let secs = us / 1_000_000;
        write!(f, "{}T{:02}:{:02}:{:02}", self.date(), secs / 3600, secs / 60 % 60, secs % 60)?;
        let frac = us % 1_000_000;
        if frac % 1000 == 0 && frac != 0 {
            write!(f, ".{:03}", frac / 1000)?;
        } else if frac != 0 {
            write!(f, ".{frac:06}")?;
        }
        match self.offset {
            None => Ok(()),
            Some(0) => write!(f, "Z"),
            Some(o) => write!(f, "{}{:02}:{:02}", if o < 0 { '-' } else { '+' }, o.unsigned_abs() / 60, o.unsigned_abs() % 60),
        }
    }
}

impl Serialize for Date {
    /// As its ISO 8601 text (`2026-03-05`), the form a project file holds.
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Date {
    /// From its ISO 8601 text; a day that doesn't exist (`2026-02-30`) or lies outside years 1 to
    /// 9999 is an error naming it, so a damaged project is refused rather than read as null.
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Date::parse(&s).ok_or_else(|| serde::de::Error::custom(format!("'{s}' isn't a date (YYYY-MM-DD, years 1 to 9999)")))
    }
}

/// A date is saved as its ISO 8601 text (`2026-03-05`), from year 1 to 9999.
#[cfg(feature = "schema")]
impl schemars::JsonSchema for Date {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Date".into()
    }
    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "type": "string",
            "description": "A calendar day as ISO 8601 text (YYYY-MM-DD), years 1 to 9999, maybe with spaces around it. The pattern can't tell a day that doesn't exist (2026-02-30); the reader refuses it.",
            "pattern": "^\\s*([1-9][0-9]{3}|0[1-9][0-9]{2}|00[1-9][0-9]|000[1-9])-(0[1-9]|1[0-2])-(0[1-9]|[12][0-9]|3[01])\\s*$"
        })
    }
}

/// A date-time is saved as its ISO 8601 text, with its offset when it has one.
#[cfg(feature = "schema")]
impl schemars::JsonSchema for DateTime {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "DateTime".into()
    }
    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        // The day as for `Date`, then maybe a clock after `T`, `t` or a space (HH:MM, seconds and
        // up to six fraction digits optional, zeros past them), then maybe `Z` or an offset
        // (+02, +0200, +02:00) of at most 18 hours, as `MAX_OFFSET_MIN`.
        schemars::json_schema!({
            "type": "string",
            "description": "A date and time as ISO 8601 text, years 1 to 9999, with its offset (Z, +02:00) when it has one, without one when it has none, maybe with spaces around it. The pattern can't tell a day that doesn't exist (2026-02-30) or an instant before year 1 or past year 9999 once its offset is applied (0001-01-01T00:00:00+01:00); the reader refuses them.",
            "pattern": "^\\s*([1-9][0-9]{3}|0[1-9][0-9]{2}|00[1-9][0-9]|000[1-9])-(0[1-9]|1[0-2])-(0[1-9]|[12][0-9]|3[01])([Tt ]([01][0-9]|2[0-3]):[0-5][0-9](:[0-5][0-9](\\.[0-9]{1,6}0*)?)?([Zz]|[+-]((0[0-9]|1[0-7])(:?[0-5][0-9])?|18(:?00)?))?)?\\s*$"
        })
    }
}

impl Serialize for DateTime {
    /// As its ISO 8601 text, with its offset when it has one (`2026-03-05T14:30:00+02:00`).
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for DateTime {
    /// From its ISO 8601 text; one that isn't a valid date-time is an error naming it, as for
    /// [`Date`].
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        DateTime::parse(&s).ok_or_else(|| serde::de::Error::custom(format!("'{s}' isn't a date-time (ISO 8601, years 1 to 9999)")))
    }
}

/// A binary floating-point day count from an epoch, rounded to microseconds. Split whole
/// days before scaling: scaling an absolute date as f64 loses low time bits in distant years.
/// A serial a known program computes (days plus a fraction, Unix seconds or milliseconds over a
/// day's) reads as the time it stores, a whole second or millisecond; in a workbook, so does a
/// second's or millisecond's 15-digit text; any other as the nearest microsecond. The boolean says that the serial held more than its microsecond, for the
/// reader's notice: no way a program stores that microsecond gives this f64
/// ([`stores_microsecond`]). A whole-minute serial such as 45000.1 (02:24:00) isn't exact in
/// binary, but it is the f64 nearest its minute, so nothing was lost. For a workbook's serial,
/// which a program may compute or write as text; [`binary_serial_datetime`] for one stored as a
/// binary double.
pub(crate) fn serial_datetime(days: f64, epoch: i64) -> Option<(DateTime, bool)> {
    serial_datetime_as(days, epoch, Serial::Workbook)
}

/// As [`serial_datetime`], for a serial stored as a binary double (a File Geodatabase's): one a
/// known program computes (days plus a fraction, Unix milliseconds over a day's, Unix seconds over
/// 3600 over 24) reads as the time it stores, a whole second or millisecond, else as the nearest
/// microsecond; it held more than its microsecond unless it is the f64 nearest it or
/// one a program computes for it ([`stores_microsecond`]), never decimal text.
pub(crate) fn binary_serial_datetime(days: f64, epoch: i64) -> Option<(DateTime, bool)> {
    serial_datetime_as(days, epoch, Serial::Binary)
}

/// How a serial was stored, for what could have made it ([`stores_microsecond`]).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Serial {
    /// A workbook's number: computed, or written as decimal text.
    Workbook,
    /// A binary double a program computed (a File Geodatabase's).
    Binary,
}

/// [`serial_datetime`], for a serial stored as `kind` says.
fn serial_datetime_as(days: f64, epoch: i64, kind: Serial) -> Option<(DateTime, bool)> {
    if !days.is_finite() || days.abs() > 4_000_000.0 {
        return None;
    }
    let whole = days.floor() as i64;
    let day = Date::from_days(whole.checked_add(epoch)?)?;
    // The fraction of the day and its microseconds are each rounded once; the errors of both are
    // recovered (Knuth's two-sum for `days - whole`, which isn't exact between -0.5 and 0;
    // Dekker's two-product for the scaling, which needs no fused multiply-add), so `off` is how
    // far the serial is from the microsecond read, in microseconds, to within a rounding of its
    // own.
    let minus_whole = -(whole as f64);
    let fraction = days + minus_whole;
    let (back_minus, back_days) = (fraction - days, fraction - (fraction - days));
    let lost = (days - back_days) + (minus_whole - back_minus);
    let scaled = fraction * DAY_US as f64;
    let rounded = scaled.round();
    let off = (scaled - rounded) + product_error(fraction, DAY_US as f64, scaled) + lost * DAY_US as f64;
    // `scaled` can round onto a half (`DAY_US - 0.5`, from just below it) and then away from the
    // microsecond nearest the serial: the recovered error moves it back.
    let (part, off) = match rounded as i64 {
        p if off < -0.5 => (p - 1, off + 1.0),
        p if off > 0.5 => (p + 1, off - 1.0),
        p => (p, off),
    };
    // The microsecond a way of storing it gives, else the nearest one, and said to be rounded. A
    // computed second or millisecond can be a microsecond from the nearest one, and several past
    // day 65536 (2079), where an f64's step passes a microsecond.
    let (part, held_more) = match stores_microsecond(days, whole, part, off, epoch, kind) {
        Some(stored) => (stored, false),
        None => (part, true),
    };
    let micros = day.sort_key().checked_add(part)?;
    DateTime::local(micros).map(|t| (t, held_more))
}

/// The microseconds into day `whole` that `days` stores, when it is the f64 some common way of
/// storing a time gives (`part` is the microsecond nearest it, and `off` how far `days` is from
/// that, in microseconds; `epoch` is the day 1970-01-01 is, counted from the serial's day 0,
/// negated); `None` when it is none of them, so it held more than a microsecond. First the ways a
/// time is stored from a whole second or millisecond, each tried at the one nearest `days` and
/// giving it exactly (from day 65536, 2079, an f64's step passes a microsecond, so the nearest
/// microsecond can be several from the second meant):
/// - the whole days plus the day's fraction, rounded on its own (`DATE() + TIME()`,
///   `45000 + s / 86400`);
/// - the milliseconds since 1970 over a day's, plus the epoch's days
///   (`unix_ms / 86400000 + 25569`), which rounds at the size of the days since 1970 first;
/// - the seconds since 1970 over an hour's, then a day's hours, plus the epoch's days
///   (`unix_s / 3600 / 24 + 25569`), which rounds twice on the way;
/// - the time's decimal text to 15 significant digits, as some programs write a number.
///
/// then, at the microsecond nearest `days`:
/// - the f64 nearest the time (within half its unit in the last place). A writer storing that
///   microsecond exactly gives this f64, so nothing in it says a finer time was meant: one that
///   was, and rounds to the same f64, can't be told from it. From day 65536 on every serial is the
///   nearest to its microsecond;
/// - the whole days plus the day's fraction, as above;
/// - the time's 15-digit text, as above.
///
/// Fifteen digits hold a day's time only to some microseconds (8.64 µs on day 45000), so 15-digit
/// text is read as the second, millisecond or microsecond whose own text it is: that text holds
/// no finer time, and the fraction of a microsecond the text's value is off it is the text's
/// precision, not a time the file holds. A whole second or millisecond comes before the f64
/// nearest a microsecond: when a serial is both a second's or millisecond's text and the f64
/// nearest a microsecond a few from it, the two readings can't be told apart, and whole seconds
/// and milliseconds are the likelier in a workbook, so they win; a time stored to the microsecond
/// near one may read as it, without a notice. How near is the text's step, which grows with the
/// day: about 4 µs before 2173, up to about 43 µs to the year 4637, up to about 432 µs after.
///
/// The text applies only to a [`Serial::Workbook`]: decimal text is how a workbook writes a
/// number, not how a binary double is stored. The others are ways any program computes one.
fn stores_microsecond(days: f64, whole: i64, part: i64, off: f64, epoch: i64, kind: Serial) -> Option<i64> {
    let days_plus = |p: i64| whole as f64 + p as f64 / DAY_US as f64 == days;
    let since_1970 = whole.checked_add(epoch);
    let unix_ms = |p: i64| {
        p % 1000 == 0
            && since_1970
                .and_then(|d| d.checked_mul(86_400_000))
                .and_then(|ms| ms.checked_add(p / 1000))
                .is_some_and(|ms| ms as f64 / 86_400_000.0 - epoch as f64 == days)
    };
    let unix_s = |p: i64| {
        p % 1_000_000 == 0
            && since_1970
                .and_then(|d| d.checked_mul(86_400))
                .and_then(|s| s.checked_add(p / 1_000_000))
                .is_some_and(|s| s as f64 / 3600.0 / 24.0 - epoch as f64 == days)
    };
    // Decimal text is how a workbook writes a number; a binary double isn't stored that way.
    let text = |p: i64| {
        kind == Serial::Workbook
            && i128::from(whole).checked_mul(i128::from(DAY_US)).and_then(|n| n.checked_add(i128::from(p))).and_then(fifteen_digits)
                == Some(days)
    };
    let second = (part + 500_000).div_euclid(1_000_000).checked_mul(1_000_000);
    let milli = (part + 500).div_euclid(1000).checked_mul(1000);
    // A whole second or millisecond, computed or written as text, before the microsecond: the
    // likelier in a workbook, where the two can't be told apart (45000.0000115394 is both .997's
    // text and the f64 nearest .997004, and reads as .997).
    if let Some(p) = [second, milli].into_iter().flatten().find(|&p| days_plus(p) || unix_ms(p) || unix_s(p) || text(p)) {
        return Some(p);
    }
    let size = days.abs();
    let unit = f64::from_bits(size.to_bits() + 1) - size;
    (off.abs() <= unit / 2.0 * DAY_US as f64 || days_plus(part) || text(part)).then_some(part)
}

/// The f64 of `n` microseconds' days written to 15 significant digits (halves away from zero) and
/// read back.
fn fifteen_digits(n: i128) -> Option<f64> {
    let day = i128::from(DAY_US);
    let a = n.checked_abs()?;
    if a == 0 {
        return Some(0.0);
    }
    // The power of ten of the leading digit: a / day >= 10^e.
    let at_least = |e: i32| -> Option<bool> {
        let ten = |k: i32| 10i128.checked_pow(k.unsigned_abs());
        Some(if e >= 0 { a >= day.checked_mul(ten(e)?)? } else { a.checked_mul(ten(e)?)? >= day })
    };
    let mut e = 8;
    while e > -20 && !at_least(e)? {
        e -= 1;
    }
    let scale = u32::try_from(14 - e).ok()?;
    let scaled = a.checked_mul(10i128.checked_pow(scale)?)?;
    let digits = scaled.checked_mul(2)?.checked_add(day)? / day.checked_mul(2)?;
    let sign = if n < 0 { "-" } else { "" };
    format!("{sign}{digits}e-{scale}").parse().ok()
}

/// The rounding error of `p = a * b`, exactly: `a * b - p` (Dekker's two-product, with Veltkamp's
/// split of each factor into halves of 26 bits whose products are exact). For finite factors whose
/// product neither overflows nor underflows.
fn product_error(a: f64, b: f64, p: f64) -> f64 {
    let split = |x: f64| {
        let c = 134_217_729.0 * x; // 2^27 + 1
        let hi = c - (c - x);
        (hi, x - hi)
    };
    let ((a_hi, a_lo), (b_hi, b_lo)) = (split(a), split(b));
    ((a_hi * b_hi - p) + a_hi * b_lo + a_lo * b_hi) + a_lo * b_lo
}

/// The decimal text, to 30 places, of `whole + part / per_day` days: read as an f64, the serial
/// nearest that time (the parse rounds once), for tests of serial dates.
#[cfg(test)]
pub(crate) fn serial_text(whole: i64, part: i64, per_day: i64) -> String {
    let total = whole * per_day + part;
    let (sign, n) = if total < 0 { ("-", -total) } else { ("", total) };
    let mut text = format!("{sign}{}.", n / per_day);
    let mut rest = n % per_day;
    for _ in 0..30 {
        rest *= 10;
        text.push(char::from(b'0' + u8::try_from(rest / per_day).unwrap_or(0)));
        rest %= per_day;
    }
    text
}

/// Whether microseconds since 1970 fall in years 1 to 9999.
fn in_range(micros: i64) -> bool {
    (i64::from(MIN_DAYS) * DAY_US..(i64::from(MAX_DAYS) + 1) * DAY_US).contains(&micros)
}

/// A run of ASCII digits as a number.
fn digits(b: &[u8]) -> Option<i64> {
    (!b.is_empty() && b.len() <= 9 && b.iter().all(u8::is_ascii_digit)).then(|| b.iter().fold(0, |n, c| n * 10 + i64::from(c - b'0')))
}

/// Whether `y` is a leap year of the proleptic Gregorian calendar.
fn leap(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

/// The days in a month (1 to 12) of the proleptic Gregorian calendar; 31 for another month.
pub fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        2 if leap(y) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 1970-01-01 of a proleptic Gregorian date (Howard Hinnant's `days_from_civil`,
/// <https://howardhinnant.github.io/date_algorithms.html>).
///
/// `month` is 1 to 12 and `day` is 1 to the month's length; a date that doesn't exist rolls over
/// (31 February is 3 March) rather than being refused, so check it with `days_in_month` first
/// where that matters. Exact for every year within about ±2.5×10¹⁶ (what an `i64` count of days
/// holds); beyond that the arithmetic saturates instead of overflowing.
pub fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year.saturating_sub(1) } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = month.saturating_add(9) % 12;
    let doy = ((153 * mp + 2) / 5).saturating_add(day).saturating_sub(1);
    let doe = (yoe * 365 + yoe / 4 - yoe / 100).saturating_add(doy);
    era.saturating_mul(146_097).saturating_add(doe).saturating_sub(719_468)
}

/// The proleptic Gregorian date `days` after 1970-01-01 as `(year, month, day)`, with the month
/// 1 to 12 and the day 1 to 31 (Hinnant's `civil_from_days`). Before 1970 `days` is negative.
///
/// Exact for every year within about ±2.5×10¹⁶ (what an `i64` count of days holds); a `days`
/// beyond that saturates instead of overflowing, so any `i64` is safe to pass.
pub fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days.saturating_add(719_468);
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

/// Seconds since 1970-01-01 UTC of an HTTP date in the IMF-fixdate form servers send
/// (`Sun, 06 Nov 1994 08:49:37 GMT`, as a `Retry-After` header carries), or `None` when it isn't
/// one: another zone, a date that doesn't exist (no 31 February), a year outside 1970 to 9999, or
/// a time past 23:59:60. The weekday is skipped, not checked.
pub fn http_date(s: &str) -> Option<i64> {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let mut parts = s.split_whitespace();
    let (_, day, month, year, time, zone) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    if zone != "GMT" || parts.next().is_some() {
        return None;
    }
    let month = MONTHS.iter().position(|m| *m == month)? as i64 + 1;
    // Each field is up to `n` digits and nothing else: `parse` alone would take a leading `+`.
    let digits = |p: &str, n: usize| {
        (!p.is_empty() && p.len() <= n && p.bytes().all(|b| b.is_ascii_digit())).then(|| p.parse::<i64>().ok()).flatten()
    };
    let (day, year) = (digits(day, 2)?, digits(year, 4)?);
    let mut hms = time.split(':').map(|p| digits(p, 2));
    let (h, m, sec) = (hms.next()??, hms.next()??, hms.next()??);
    if !(1..=days_in_month(year, month)).contains(&day)
        || !(1970..=9999).contains(&year)
        || h > 23
        || m > 59
        || sec > 60
        || hms.next().is_some()
    {
        return None;
    }
    Some(days_from_civil(year, month, day) * 86_400 + h * 3600 + m * 60 + sec)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A date-time from ISO text; one that doesn't read is far outside every range.
    fn dt(s: &str) -> DateTime {
        DateTime::parse(s).unwrap_or(DateTime { micros: i64::MIN, offset: None })
    }

    /// The shared day arithmetic holds at both ends of `i64` without overflowing, and still
    /// round-trips an ordinary date.
    #[test]
    fn civil_days_saturate_instead_of_overflowing() {
        for v in [i64::MIN, i64::MIN + 1, -1, 0, 1, i64::MAX - 1, i64::MAX] {
            let _ = civil_from_days(v);
            let _ = days_from_civil(v, v, v);
            let _ = days_from_civil(v, 3, 1);
        }
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(civil_from_days(days_from_civil(2026, 11, 15)), (2026, 11, 15));
    }

    #[test]
    fn digits_past_microseconds_round_only_where_asked_and_are_refused_otherwise() {
        let at = |s: &str| DateTime::parse_rounding(s).map(|(t, rounded)| (t.to_string(), rounded));
        let said = |s: &str, t: &str| assert_eq!(at(s), Some((t.to_string(), true)), "{s}");
        said("2026-03-05T14:30:00.123456789Z", "2026-03-05T14:30:00.123457Z");
        said("2026-03-05T14:30:00.1234564Z", "2026-03-05T14:30:00.123456Z");
        said("2026-03-05T14:30:00.1234565+02:00", "2026-03-05T14:30:00.123457+02:00");
        said("2026-03-05 14:30:00.0000005", "2026-03-05T14:30:00.000001");
        said("2026-03-05T14:30:59.9999996", "2026-03-05T14:31:00");
        said("2026-03-05T00:00:00.0000001", "2026-03-05T00:00:00");
        said("1969-12-31T23:59:59.9999995Z", "1970-01-01T00:00:00Z");
        // Zeros past the microsecond, or none, lose nothing.
        assert_eq!(at("2026-03-05T14:30:00.123456000Z"), Some(("2026-03-05T14:30:00.123456Z".into(), false)));
        assert_eq!(at("2026-03-05T14:30:00.123Z"), Some(("2026-03-05T14:30:00.123Z".into(), false)));
        // Rounding up past the last microsecond of year 9999 (in UTC, or as shown) cuts instead.
        said("9999-12-31T23:59:59.9999995", "9999-12-31T23:59:59.999999");
        said("9999-12-31T23:59:59.9999995Z", "9999-12-31T23:59:59.999999Z");
        said("9999-12-31T23:59:59.9999995+02:00", "9999-12-31T23:59:59.999999+02:00");
        // `parse` itself refuses what it would round.
        assert!(DateTime::parse("2026-03-05T14:30:00.123456789Z").is_none(), "nothing is cut");
        assert!(DateTime::parse("2026-03-05T14:30:00.0000001").is_none());
        assert!(DateTime::parse("9999-12-31T23:59:59.9999995").is_none());
        assert!(DateTime::parse("2026-03-05T14:30:00.Z").is_none());
        assert!(DateTime::parse("2026-03-05T14:30:00.12x").is_none());
        assert!(DateTime::parse("2026-03-05T14:30:00Z0200").is_none(), "Z then an offset is no zone");
        assert_eq!(
            DateTime::parse("2026-03-05T14:30:00.123456000Z").map(|t| t.to_string()),
            DateTime::parse("2026-03-05T14:30:00.123456Z").map(|t| t.to_string())
        );
        assert!(DateTime::parse("2026-03-05T00:00:00").is_some_and(DateTime::is_date));
        assert!(!DateTime::parse("2026-03-05T00:00:00Z").is_some_and(DateTime::is_date), "a zone isn't kept by a date");
        assert!(!DateTime::parse("2026-03-05T14:30:00").is_some_and(DateTime::is_date));
    }

    #[test]
    fn dates_read_and_print_iso() {
        for s in ["1970-01-01", "2026-03-05", "2024-02-29", "0001-01-01", "9999-12-31"] {
            assert_eq!(Date::parse(s).map(|d| d.to_string()).as_deref(), Some(s));
        }
        assert_eq!(Date::parse("1970-01-02").map(Date::days), Some(1));
        assert_eq!(Date::parse("1969-12-31").map(Date::days), Some(-1));
        for bad in [
            "",
            "2026",
            "2026-03",
            "2026-3-5",
            "2026/03/05",
            "2026-02-30",
            "2025-02-29",
            "0000-01-01",
            "2026-13-01",
            "2026-03-05T00:00",
            "١٩٧٠-٠١-٠١",
        ] {
            assert_eq!(Date::parse(bad), None, "{bad}");
        }
        assert_eq!(Date::from_days(i64::MAX), None);
        assert_eq!(Date::from_days(i64::from(MAX_DAYS) + 1), None);
    }

    #[test]
    fn date_times_keep_their_zone_or_its_absence() {
        assert_eq!(dt("2026-03-05T14:30:00").to_string(), "2026-03-05T14:30:00");
        assert_eq!(dt("2026-03-05 14:30").to_string(), "2026-03-05T14:30:00");
        assert_eq!(dt("2026-03-05").to_string(), "2026-03-05T00:00:00");
        assert_eq!(dt("2026-03-05T14:30:00z").to_string(), "2026-03-05T14:30:00Z");
        assert_eq!(dt("2026-03-05T14:30:00+0200").to_string(), "2026-03-05T14:30:00+02:00");
        assert_eq!(dt("2026-03-05T14:30:00-03").to_string(), "2026-03-05T14:30:00-03:00");
        assert_eq!(dt("2026-03-05T14:30:00.5Z").to_string(), "2026-03-05T14:30:00.500Z");
        assert_eq!(dt("2026-03-05T14:30:00.1234560").to_string(), "2026-03-05T14:30:00.123456");
        // The instant, compared across offsets; a time without a zone compares as UTC.
        assert_eq!(dt("2026-03-05T14:30:00+02:00").sort_key(), dt("2026-03-05T12:30:00Z").sort_key());
        assert_eq!(dt("2026-03-05T12:30:00").sort_key(), dt("2026-03-05T12:30:00Z").sort_key());
        assert_eq!(dt("2026-03-05T23:30:00-05:00").date().to_string(), "2026-03-05");
        assert!(DateTime::parse("0001-01-01T00:30:00+01:00").is_none(), "before year 1 in UTC");
        assert_eq!(dt("9999-12-31T23:59:59.999999").date().to_string(), "9999-12-31");
        for bad in [
            "2026-03-05T",
            "2026-03-05T24:00",
            "2026-03-05T12",
            "2026-03-05T12:60",
            "2026-03-05T12:00:60",
            "2026-03-05T12:00+19:00",
            "2026-03-05T12:00+02:5",
            "2026-03-05T12:00:00.",
            "2026-03-05X12:00",
        ] {
            assert_eq!(DateTime::parse(bad), None, "{bad}");
        }
        // An offset past ±18 hours is refused, the most negative one too.
        assert_eq!(DateTime::with_offset(0, i16::MIN), None);
        assert_eq!(DateTime::with_offset(0, i16::MAX), None);
    }

    #[test]
    fn binary_serial_dates_keep_fractional_precision_in_distant_years() {
        // The next representable fractional day adds about 40.233 microseconds here. Scaling
        // the whole date as f64 first would quantize the clock to 32-microsecond steps.
        let serial = 2_958_465.25 + 2f64.powi(-31);
        let (t, rounded) = serial_datetime(serial, -25_569).unwrap();
        assert_eq!(t.to_string(), "9999-12-31T06:00:00.000040");
        // That step is the f64's unit in the last place here: past day 65536 every f64 is the one
        // nearest its microsecond (this one is 0.233 µs from 06:00:00.000040), so a loss finer
        // than the microsecond can't be told from the serial, and nothing is said.
        assert!(!rounded);
        assert_eq!(serial_datetime(25_569.5, -25_569).unwrap(), (dt("1970-01-01T12:00:00"), false));
        for bad in [f64::NAN, f64::INFINITY, -1e100, 2_958_466.0] {
            assert!(serial_datetime(bad, -25_569).is_none());
        }
    }

    /// A serial just below a half microsecond before midnight scales onto the half and then
    /// rounds up to the next day; the recovered error keeps it on the microsecond nearest it. The
    /// next f64 up is past the half and reads as midnight. Neither is the f64 nearest a
    /// microsecond, so both are said to be rounded.
    #[test]
    fn a_serial_just_below_a_half_microsecond_reads_as_the_nearest() {
        let (t, rounded) = binary_serial_datetime(f64::from_bits(0x3fef_ffff_ffff_3463), -25_569).unwrap();
        assert_eq!((t.to_string(), rounded), ("1899-12-30T23:59:59.999999".to_string(), true));
        let (t, rounded) = binary_serial_datetime(f64::from_bits(0x3fef_ffff_ffff_3464), -25_569).unwrap();
        assert_eq!((t.to_string(), rounded), ("1899-12-31T00:00:00".to_string(), true));
        // Further above the half, as before.
        let (t, _) = binary_serial_datetime(1.0 - 0.4 / DAY_US as f64, -25_569).unwrap();
        assert_eq!(t.to_string(), "1899-12-31T00:00:00");
    }

    /// A workbook serial that is both a millisecond's 15-digit text and the f64 nearest a
    /// microsecond a few from it reads as the millisecond, the likelier: 45000.0000115394 is .997's
    /// text and the f64 nearest .997004, and reads as .997. That is the accepted case.
    #[test]
    fn a_millisecond_s_text_reads_as_the_millisecond_though_it_is_nearest_a_microsecond() {
        let serial = 45_000.000_011_539_4;
        let nearest = ((serial - 45_000.0) * DAY_US as f64).round() as i64;
        assert_eq!(nearest, 997_004, "the f64 nearest .997004");
        assert_eq!(super::serial_text(45_000, 997_004, DAY_US).parse::<f64>().ok(), Some(serial));
        let (t, rounded) = serial_datetime(serial, -25_569).unwrap();
        assert_eq!((t.to_string(), rounded), ("2023-03-15T00:00:00.997".to_string(), false));
    }

    /// A microsecond a program adds to the day reads as that microsecond, though its 15-digit
    /// text is the nearest millisecond's too: 45000.0000115394 is the text of both .997 and
    /// .997001, but 45000 + 997001 µs over a day's is a different f64 from that text's.
    #[test]
    fn a_microsecond_added_to_the_day_reads_as_itself_beside_a_millisecond_s_text() {
        let serial = 45_000.0 + 997_001.0 / DAY_US as f64;
        assert_ne!(serial, 45_000.000_011_539_4);
        let (t, rounded) = serial_datetime(serial, -25_569).unwrap();
        assert_eq!((t.to_string(), rounded), ("2023-03-15T00:00:00.997001".to_string(), false));
    }

    /// A millisecond written as 15 digits reads as that millisecond past day 65536 (2079), where
    /// the text holds the time only to 86.4 µs on day 100000 and the nearest microsecond is
    /// several from the millisecond.
    #[test]
    fn a_millisecond_s_15_digit_text_reads_as_it_past_2079() {
        for day in [65_536i64, 100_000, 2_958_465] {
            let start = serial_datetime(day as f64, -25_569).unwrap().0.micros();
            for ms in (0..86_400_000i64).step_by(86_400_000 / 997 + 13).chain([1, 999, 86_399_999]) {
                let n = i128::from(day) * i128::from(DAY_US) + i128::from(ms * 1000);
                let serial = super::fifteen_digits(n).unwrap();
                let (t, rounded) = serial_datetime(serial, -25_569).unwrap();
                assert_eq!(t.micros() - start, ms * 1000, "day {day}, {ms} ms");
                assert!(!rounded, "day {day}, {ms} ms");
            }
        }
    }

    /// A binary double is said to be rounded when it is neither the f64 nearest the microsecond
    /// it reads as nor that microsecond added to the day, and only then: below day 65536 (2079)
    /// an f64's step is under a microsecond, so some doubles are the nearest to no microsecond,
    /// and those are said. Each is checked against the f64 its microsecond's decimal text gives,
    /// so the test doesn't rely on the reader's own error terms.
    #[test]
    fn a_binary_double_is_said_rounded_only_when_it_is_nearest_no_microsecond() {
        for day in [20_000i64, 45_000] {
            let start = binary_serial_datetime(day as f64, -25_569).unwrap().0.micros();
            let mut d = day as f64 + 0.4;
            let (mut said, mut quiet) = (0, 0);
            for _ in 0..2_000 {
                d = f64::from_bits(d.to_bits() + 1);
                let (t, rounded) = binary_serial_datetime(d, -25_569).unwrap();
                let part = t.micros() - start;
                // A whole millisecond may be one a program computed, not the nearest f64.
                if part % 1000 == 0 {
                    continue;
                }
                // The f64 nearest the microsecond, and the day plus its fraction as a program adds it.
                let nearest: f64 = super::serial_text(day, part, DAY_US).parse().unwrap();
                let added = day as f64 + part as f64 / DAY_US as f64;
                assert_eq!(rounded, nearest != d && added != d, "day {day}, {d:?} read as {t}");
                if rounded { said += 1 } else { quiet += 1 }
            }
            assert!(said > 0 && quiet > 0, "day {day}: {said} said, {quiet} not");
        }
    }

    /// A binary double (a File Geodatabase's) isn't stored as decimal text, so 15 digits of text
    /// aren't excused there; a time a program computes (days plus a fraction, Unix seconds over
    /// an hour and a day's hours), which needn't be the f64 nearest its second, still is.
    #[test]
    fn a_binary_serial_is_rounded_unless_a_program_computes_it() {
        for second in [0, 1, 59, 3_600, 86_399] {
            assert!(!binary_serial_datetime(nearest_serial(45_000, second), -25_569).unwrap().1, "second {second}");
        }
        let finer = 45_000.0 + 0.123_456_789 / 86_400.0;
        assert!(binary_serial_datetime(finer, -25_569).unwrap().1);
        // Every second of the day as days plus a fraction, and as Unix seconds over an hour and a
        // day's hours, which aren't all the f64 nearest their second, is no rounding.
        // Each reads as the second it was made from, to the microsecond.
        let mut not_nearest = (0, 0);
        for day in [1, 3, 45_000, 60_000, 65_536, 100_000, 2_958_465] {
            let start = binary_serial_datetime(day as f64, -25_569).unwrap().0.micros();
            for second in 0..86_400 {
                let computed = day as f64 + second as f64 / 86_400.0;
                not_nearest.0 += usize::from(computed != nearest_serial(day, second));
                let (t, rounded) = binary_serial_datetime(computed, -25_569).unwrap();
                assert!(!rounded, "day {day}, second {second}");
                assert_eq!(t.micros() - start, second * 1_000_000, "day {day}, second {second}");
                let unix = ((day - 25_569) * 86_400 + second) as f64 / 3600.0 / 24.0 + 25_569.0;
                not_nearest.1 += usize::from(unix != nearest_serial(day, second));
                let (t, rounded) = binary_serial_datetime(unix, -25_569).unwrap();
                assert!(!rounded, "day {day}, second {second}, Unix");
                assert_eq!(t.micros() - start, second * 1_000_000, "day {day}, second {second}, Unix");
            }
        }
        assert!(not_nearest.0 > 0 && not_nearest.1 > 0, "{not_nearest:?}");
        // 45000.123456789 is what 15 digits of text give for 02:57:46.666569: excused in a
        // workbook, rounded in a binary double.
        assert!(!serial_datetime(45_000.123_456_789, -25_569).unwrap().1);
        assert!(binary_serial_datetime(45_000.123_456_789, -25_569).unwrap().1);
    }

    /// The f64 nearest `day + seconds / 86400`, from its decimal text to 30 places (the parse
    /// rounds once), so the test doesn't round twice as `day + seconds / 86400.0` can.
    fn nearest_serial(day: i64, seconds: i64) -> f64 {
        super::serial_text(day, seconds, 86_400).parse().unwrap()
    }

    /// The serial of `day` and `seconds` written to 15 significant digits, as some programs write
    /// a number, rounding the exact time's decimal text (no time of whole seconds is a tie).
    fn fifteen_digit_serial(day: i64, seconds: i64) -> f64 {
        let text = super::serial_text(day, seconds, 86_400);
        let digits: String = text.chars().filter(char::is_ascii_digit).collect();
        let decimals = text.len() - text.find('.').unwrap() - 1;
        let first: i128 = digits[..15].parse().unwrap();
        let up = digits.as_bytes()[15] >= b'5';
        format!("{}e-{}", first + i128::from(up), decimals - (digits.len() - 15)).parse().unwrap()
    }

    /// A whole-second or whole-minute time's binary serial is rarely the time exactly, but it is
    /// the f64 nearest it: that representation noise isn't rounding (#1894). A serial with digits
    /// finer than the microsecond is.
    #[test]
    fn serial_noise_is_not_reported_as_rounding() {
        // Days 1, 2 and 100, and -1 (1899-12-29, which FileGDB can hold), to the second.
        for day in [1, 2, 100, -1] {
            let start = serial_datetime(day as f64, -25_569).unwrap().0.micros();
            for second in 0..86_400 {
                let (t, rounded) = serial_datetime(nearest_serial(day, second), -25_569).unwrap();
                assert_eq!(t.micros() - start, second * 1_000_000, "day {day}, second {second}");
                assert!(!rounded, "day {day}, second {second}");
            }
        }
        let day = serial_datetime(45_000.0, -25_569).unwrap().0.micros();
        for minute in 0..1440 {
            let (t, rounded) = serial_datetime(nearest_serial(45_000, minute * 60), -25_569).unwrap();
            assert_eq!(t.micros() - day, minute * MINUTE_US, "minute {minute}");
            assert!(!rounded, "minute {minute}");
            // As a spreadsheet computes it, too.
            assert!(!serial_datetime(45_000.0 + minute as f64 / 1440.0, -25_569).unwrap().1, "minute {minute}");
        }
        // Every second of the day as a program adds it to the day (two roundings), and as 15
        // significant digits of text.
        for second in 0..86_400 {
            let (t, rounded) = serial_datetime(45_000.0 + second as f64 / 86_400.0, -25_569).unwrap();
            assert_eq!(t.micros() - day, second * 1_000_000, "second {second}");
            assert!(!rounded, "second {second}");
            // Fifteen digits hold a day's time here only to 8.64 µs: the text is that second's,
            // so it reads as the second.
            let (t, rounded) = serial_datetime(fifteen_digit_serial(45_000, second), -25_569).unwrap();
            assert_eq!(t.micros() - day, second * 1_000_000, "second {second}, 15 digits");
            assert!(!rounded, "second {second}, 15 digits");
        }
        // Past day 65536 (2079) too, where fewer digits are left for the time of day.
        for d in [65_536, 100_000] {
            let start = serial_datetime(d as f64, -25_569).unwrap().0.micros();
            for second in (0..86_400).step_by(7) {
                let (t, rounded) = serial_datetime(fifteen_digit_serial(d, second), -25_569).unwrap();
                assert_eq!(t.micros() - start, second * 1_000_000, "day {d}, second {second}, 15 digits");
                assert!(!rounded, "day {d}, second {second}, 15 digits");
            }
        }
        // Whole seconds and milliseconds from 1970 to 2100 as milliseconds since 1970 over a
        // day's, plus 25569: that sum rounds at the size of the days since 1970 first. From day
        // 65536 (2079) an f64's step is 1.26 µs, but the computation is tried at the millisecond
        // nearest the serial, so each reads as its millisecond exactly.
        for unix_day in (0..47_482i64).step_by(97) {
            for ms in (0..86_400_000i64).step_by(86_400_000 / 211 + 7).chain([1_000, 59_999, 86_399_000]) {
                let unix_ms = unix_day * 86_400_000 + ms;
                let serial = unix_ms as f64 / 86_400_000.0 + 25_569.0;
                let (t, rounded) = serial_datetime(serial, -25_569).unwrap();
                assert_eq!(t.micros(), unix_ms * 1000, "{unix_ms} ms: {t}");
                assert!(!rounded, "{unix_ms} ms");
            }
        }
        // 00:00:00.123456789 on the day after the epoch.
        let (t, rounded) = serial_datetime(1.0 + 0.123_456_789 / 86_400.0, -25_569).unwrap();
        assert_eq!(t.to_string(), "1899-12-31T00:00:00.123457");
        assert!(rounded);
        // A fraction of a day past the microsecond in a recent year: 10666666569.49 µs.
        // 45000.123456789 is 15 significant digits, which hold a time here only to 8.64 µs: it is
        // what a program writing 15 digits writes for 02:57:46.666569, so nothing is said.
        let (t, rounded) = serial_datetime(45_000.123_456_789, -25_569).unwrap();
        assert_eq!(t.to_string(), "2023-03-15T02:57:46.666569");
        assert!(!rounded);
        // 0.123456789 s past midnight on day 45000, as the f64 nearest it (17 digits): no way of
        // storing 00:00:00.123457 gives that f64, so the rounding is said.
        let (t, rounded) = serial_datetime(45_000.0 + 0.123_456_789 / 86_400.0, -25_569).unwrap();
        assert_eq!(t.to_string(), "2023-03-15T00:00:00.123457");
        assert!(rounded);
        // 45000.0000000001 is 8.64 µs past midnight, but its f64 is 8.80 µs past it, 0.2 µs from
        // 00:00:00.000009 and the f64 nearest it (steps are 0.63 µs here): the f64 can't tell
        // them apart, so nothing is said.
        let (t, rounded) = serial_datetime(45_000.000_000_000_1, -25_569).unwrap();
        assert_eq!(t.to_string(), "2023-03-15T00:00:00.000009");
        assert!(!rounded);
        // On day 70000 (2091) an f64's step is 1.26 µs, so 0.123456789 s can't be held finer than
        // the microsecond: the serial is the nearest f64 to 00:00:00.123457, and nothing is said.
        let (t, rounded) = serial_datetime(70_000.0 + 0.123_456_789 / 86_400.0, -25_569).unwrap();
        assert_eq!(t.to_string(), "2091-08-25T00:00:00.123457");
        assert!(!rounded);
    }

    #[test]
    fn civil_days_round_trip() {
        for days in [MIN_DAYS, -1, 0, 59, 11_016, 20_517, MAX_DAYS] {
            let (y, m, d) = civil_from_days(i64::from(days));
            assert_eq!(days_from_civil(y, m, d), i64::from(days));
        }
    }
}
