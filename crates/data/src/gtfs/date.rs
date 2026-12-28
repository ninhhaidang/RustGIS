//! Days, as GTFS counts them, and when a zone's clocks change.

/// A day, counted from 1 January 1970.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Date(pub i32);

impl Date {
    /// The day of a year, month and day, or `None` when there is no such day.
    pub fn new(year: i32, month: u32, day: u32) -> Option<Date> {
        if !(1900..=2200).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
            return None;
        }
        // Days from the civil calendar, by years that start in March (Howard Hinnant,
        // "chrono-Compatible Low-Level Date Algorithms").
        let y = if month <= 2 { year - 1 } else { year };
        let era = y.div_euclid(400);
        let yoe = y.rem_euclid(400);
        let doy = (153 * ((month as i32 + 9) % 12) + 2) / 5 + day as i32 - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        let date = Date(era * 146_097 + doe - 719_468);
        (date.ymd() == (year, month, day)).then_some(date)
    }

    /// A day as GTFS writes it (`20250218`), or with dashes (`2025-02-18`).
    pub fn parse(text: &str) -> Option<Date> {
        let text = text.trim();
        let digits: String = match text.len() {
            8 => text.to_string(),
            10 if text.bytes().enumerate().all(|(i, b)| (b == b'-') == (i == 4 || i == 7)) => text.replace('-', ""),
            _ => return None,
        };
        if !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        Date::new(digits.get(..4)?.parse().ok()?, digits.get(4..6)?.parse().ok()?, digits.get(6..)?.parse().ok()?)
    }

    pub fn ymd(self) -> (i32, u32, u32) {
        let z = self.0 + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097);
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        (yoe + era * 400 + i32::from(month <= 2), month as u32, (doy - (153 * mp + 2) / 5 + 1) as u32)
    }

    /// 0 for Monday to 6 for Sunday.
    pub fn weekday(self) -> u32 {
        (self.0 + 3).rem_euclid(7) as u32
    }

    pub fn plus(self, days: i32) -> Date {
        Date(self.0.saturating_add(days))
    }
}

impl std::fmt::Display for Date {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (y, m, d) = self.ymd();
        write!(f, "{y:04}-{m:02}-{d:02}")
    }
}

/// The `n`th Sunday of a month (from 1), or its last for `n` = 0.
fn sunday(year: i32, month: u32, n: i32) -> Option<Date> {
    if n > 0 {
        let first = Date::new(year, month, 1)?;
        return Some(first.plus((6 - first.weekday() as i32).rem_euclid(7) + 7 * (n - 1)));
    }
    let next = if month == 12 { Date::new(year + 1, 1, 1) } else { Date::new(year, month + 1, 1) }?;
    let last = next.plus(-1);
    Some(last.plus(-(last.weekday() as i32 + 1).rem_euclid(7)))
}

/// How a zone's clocks change through the year. GTFS counts a day's times from twelve hours before
/// its noon, so two days' times are an hour nearer or further apart across a change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clocks {
    /// They don't change.
    Fixed,
    /// The United States and Canada since 2007: the second Sunday of March to the first of November.
    NorthAmerica,
    /// Europe since 1996: the last Sunday of March to the last of October.
    Europe(i32),
    /// Mainland New Zealand since September 2007. The summer crosses New Year.
    NewZealand,
    /// A zone whose rule isn't known here, taken as unchanging.
    Unknown,
}

impl Clocks {
    /// The rule of an IANA time zone.
    pub fn of(zone: &str) -> Clocks {
        const NORTH: &[&str] = &[
            "New_York",
            "Detroit",
            "Chicago",
            "Denver",
            "Boise",
            "Los_Angeles",
            "Anchorage",
            "Juneau",
            "Toronto",
            "Montreal",
            "Winnipeg",
            "Edmonton",
            "Vancouver",
            "Halifax",
            "St_Johns",
            "Moncton",
            "Menominee",
            "Nome",
            "Sitka",
            "Adak",
        ];
        // They stay on one time today, and changed it by other rules in years a feed can cover.
        const UNCHANGING: &[&str] = &[
            "Europe/Moscow",
            "Europe/Istanbul",
            "Europe/Minsk",
            "Europe/Samara",
            "Europe/Kaliningrad",
            "Europe/Kirov",
            "Europe/Volgograd",
            "Europe/Saratov",
            "Europe/Astrakhan",
            "Europe/Ulyanovsk",
            "Europe/Simferopol",
        ];
        let city = zone.strip_prefix("America/").unwrap_or("");
        if zone == "Pacific/Auckland" {
            Clocks::NewZealand
        } else if NORTH.contains(&city)
            || ["Indiana/", "Kentucky/", "North_Dakota/"].iter().any(|p| city.starts_with(p))
            || matches!(zone, "US/Eastern" | "US/Central" | "US/Mountain" | "US/Pacific" | "US/Alaska")
        {
            Clocks::NorthAmerica
        } else if matches!(
            zone,
            "America/Phoenix"
                | "America/Puerto_Rico"
                | "America/Regina"
                | "Pacific/Honolulu"
                | "UTC"
                | "Etc/UTC"
                | "US/Hawaii"
                | "US/Arizona"
        ) {
            Clocks::Fixed
        } else if zone.starts_with("Europe/") && !UNCHANGING.contains(&zone) {
            Clocks::Europe(match zone {
                "Europe/London" | "Europe/Dublin" | "Europe/Lisbon" | "Europe/Guernsey" | "Europe/Jersey" | "Europe/Isle_of_Man" => 1,
                "Europe/Helsinki" | "Europe/Athens" | "Europe/Tallinn" | "Europe/Riga" | "Europe/Vilnius" | "Europe/Bucharest"
                | "Europe/Sofia" | "Europe/Kyiv" | "Europe/Kiev" | "Europe/Chisinau" | "Europe/Mariehamn" => 3,
                _ => 2,
            })
        } else {
            Clocks::Unknown
        }
    }

    /// The first day the rule holds; clocks changed on other days before it.
    fn since(self) -> Option<Date> {
        match self {
            Clocks::NorthAmerica => Date::new(2007, 1, 1),
            Clocks::NewZealand => Date::new(2007, 9, 30),
            Clocks::Europe(_) => Date::new(1996, 1, 1),
            Clocks::Fixed | Clocks::Unknown => None,
        }
    }

    /// Whether the rule covers a day, and every one after it.
    pub fn known_from(self, day: Date) -> bool {
        self != Clocks::Unknown && self.since().is_none_or(|since| day >= since)
    }

    /// Whether the clocks are an hour forward at noon of a day. Before the rule began they are
    /// taken as unchanging, as an unknown zone's are.
    fn forward(self, day: Date) -> bool {
        if !self.known_from(day) {
            return false;
        }
        let (year, ..) = day.ymd();
        let (from, to) = match self {
            Clocks::NorthAmerica => (sunday(year, 3, 2), sunday(year, 11, 1)),
            Clocks::NewZealand => (sunday(year, 9, 0), sunday(year, 4, 1)),
            Clocks::Europe(_) => (sunday(year, 3, 0), sunday(year, 10, 0)),
            Clocks::Fixed | Clocks::Unknown => return false,
        };
        from.zip(to).is_some_and(|(from, to)| if from > to { day >= from || day < to } else { day >= from && day < to })
    }

    /// Seconds from the start of `day`'s times to the start of the times `days` later.
    pub fn seconds_to(self, day: Date, days: i32) -> i32 {
        let hour = |d: Date| i32::from(self.forward(d)) * 3600;
        days.saturating_mul(86_400) - (hour(day.plus(days)) - hour(day))
    }

    /// Seconds from the start of `day`'s times to a time of day on its clocks. The two differ only
    /// before the clocks change, on the day they do.
    pub fn at(self, day: Date, time_of_day: i32) -> i32 {
        let hour = |d: Date| i32::from(self.forward(d)) * 3600;
        // Use the pre-transition wall clock. In the repeated hour take the first occurrence.
        let change = match self {
            Self::Europe(h) => h + i32::from(self.forward(day.plus(-1))),
            Self::NewZealand if self.forward(day.plus(-1)) => 3,
            _ => 2,
        };
        if time_of_day < change * 3600 { time_of_day + hour(day) - hour(day.plus(-1)) } else { time_of_day }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_and_weekdays() {
        assert_eq!(Date::new(1970, 1, 1), Some(Date(0)));
        assert_eq!(Date::new(2025, 2, 29), None);
        assert_eq!(Date::new(2024, 2, 29).map(Date::ymd), Some((2024, 2, 29)));
        // 18 February 2025 was a Tuesday.
        assert_eq!(Date::parse("20250218").map(Date::weekday), Some(1));
        assert_eq!(Date::parse("2025-02-18"), Date::parse("20250218"));
        for bad in ["", "2025", "2025021x", "20251301", "2025/02/18", "２０２５０２１"] {
            assert_eq!(Date::parse(bad), None, "{bad}");
        }
        for d in (-20_000..60_000).step_by(37) {
            let (y, m, day) = Date(d).ymd();
            assert_eq!(Date::new(y, m, day), Some(Date(d)));
        }
    }

    #[test]
    fn new_zealand_summer_spans_new_year() {
        let clocks = Clocks::of("Pacific/Auckland");
        let day = |d| Date::parse(d).unwrap();
        assert_eq!(clocks.seconds_to(day("20260926"), 1), 23 * 3600);
        assert_eq!(clocks.seconds_to(day("20261231"), 1), 24 * 3600);
        assert_eq!(clocks.seconds_to(day("20270403"), 1), 25 * 3600);
        // 01:00 before each change is 02:00 or 00:00 on the noon-based GTFS clock.
        assert_eq!(clocks.at(day("20260927"), 3600), 7200);
        assert_eq!(clocks.at(day("20270404"), 3600), 0);
    }

    #[test]
    fn clocks_change_on_the_right_sundays() {
        let day = |t: &str| Date::parse(t).unwrap();
        assert_eq!(Clocks::of("Europe/Helsinki").at(day("20250330"), 9000), 12600);
        let us = Clocks::of("America/Chicago");
        assert_eq!(us, Clocks::NorthAmerica);
        // They went forward on 9 March 2025 and back on 2 November 2025.
        assert_eq!(us.seconds_to(day("20250308"), 1), 86_400 - 3600);
        assert_eq!(us.seconds_to(day("20250309"), -1), -86_400 + 3600);
        assert_eq!(us.seconds_to(day("20250309"), 1), 86_400);
        assert_eq!(us.seconds_to(day("20251101"), 1), 86_400 + 3600);
        // Times count from noon less twelve hours: on 9 March that is 11 pm the evening before.
        assert_eq!(us.at(day("20250309"), 8 * 3600), 8 * 3600);
        assert_eq!(us.at(day("20250309"), 3600), 2 * 3600);
        let eu = Clocks::of("Europe/Berlin");
        assert_eq!(eu.seconds_to(day("20250329"), 1), 86_400 - 3600);
        assert_eq!(eu.seconds_to(day("20251025"), 1), 86_400 + 3600);
        assert_eq!(Clocks::of("America/Phoenix").seconds_to(day("20250308"), 1), 86_400);
        assert_eq!(Clocks::of("Asia/Tokyo"), Clocks::Unknown);
        assert_eq!(Clocks::of("Europe/Samara").seconds_to(day("20250329"), 1), 86_400);
    }

    #[test]
    fn a_rule_holds_only_from_when_it_began() {
        let day = |t: &str| Date::parse(t).unwrap();
        for (zone, before, from) in [
            ("America/Chicago", "20061231", "20070101"),
            ("Europe/Berlin", "19951231", "19960101"),
            ("Pacific/Auckland", "20070929", "20070930"),
        ] {
            let clocks = Clocks::of(zone);
            assert_eq!((clocks.known_from(day(before)), clocks.known_from(day(from))), (false, true), "{zone}");
        }
        assert!(Clocks::of("America/Phoenix").known_from(day("19500101")));
        assert!(!Clocks::of("Asia/Tokyo").known_from(day("20250101")));
        // 12 March 2006 would be the change by today's rule; the clocks changed on 2 April.
        assert_eq!(Clocks::of("America/Chicago").seconds_to(day("20060311"), 1), 86_400);
    }
}
