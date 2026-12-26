//! Which points of a LiDAR cloud to keep: by LAS classification, by return, and by the overlap
//! flag. Pure rules, with no reader in them: a reader asks [`PointFilter::keeps`] of each point.
//!
//! The classes are the ASPRS standard's (LAS 1.4 R15, table of classification values): 0 to 22
//! have a name; 23 to 63 are reserved and 64 to 255 user-definable, which one choice, "other",
//! stands for, so unticking the named classes can't keep or drop those without saying so.
//!
//! The returns are four disjoint groups. A pulse with one return is *single*; otherwise its first
//! return is *first*, its last is *last* and any between are *intermediate*. Single and last ticked
//! together are the last returns, single ones included, which is what is usually kept for ground;
//! last alone is the last return of a pulse with several.
//!
//! Overlap points are those of the overlap flag in point formats 6 to 10, and those of class 12 in
//! formats 0 to 5, which have no such flag.

/// The class of overlap points in point formats 0 to 5; in formats 6 to 10 it is reserved.
const LEGACY_OVERLAP: u8 = 12;

/// The classes with a name in the ASPRS standard, and the name of each.
pub const CLASS_NAMES: [&str; 23] = [
    "Never classified",
    "Unclassified",
    "Ground",
    "Low vegetation",
    "Medium vegetation",
    "High vegetation",
    "Building",
    "Low point (noise)",
    "Reserved (model key point)",
    "Water",
    "Rail",
    "Road surface",
    "Reserved (overlap)",
    "Wire guard (shield)",
    "Wire conductor (phase)",
    "Transmission tower",
    "Wire-structure connector",
    "Bridge deck",
    "High noise",
    "Overhead structure",
    "Ignored ground",
    "Snow",
    "Temporal exclusion",
];

/// The choice that stands for every class past the named ones (23 to 255).
pub const OTHER_CLASS: u8 = CLASS_NAMES.len() as u8;

/// The name of class `code` in the standard, or the name of "other" for one past the named ones.
pub fn class_name(code: u8) -> &'static str {
    CLASS_NAMES.get(usize::from(code)).copied().unwrap_or("Other (reserved or user-defined)")
}

/// A set of the four return groups.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ReturnGroups(u8);

impl ReturnGroups {
    /// A pulse with one return.
    pub const SINGLE: ReturnGroups = ReturnGroups(1);
    /// The first of several returns.
    pub const FIRST: ReturnGroups = ReturnGroups(2);
    /// Any return between the first and the last of several.
    pub const INTERMEDIATE: ReturnGroups = ReturnGroups(4);
    /// The last of several returns.
    pub const LAST: ReturnGroups = ReturnGroups(8);
    pub const NONE: ReturnGroups = ReturnGroups(0);
    pub const ALL: ReturnGroups = ReturnGroups(15);

    /// These groups and `other`'s together.
    pub const fn with(self, other: ReturnGroups) -> ReturnGroups {
        ReturnGroups(self.0 | other.0)
    }

    /// Whether every group of `other` is in this set.
    pub const fn contains(self, other: ReturnGroups) -> bool {
        self.0 & other.0 == other.0
    }

    /// The group a pulse's `number`-th return of `of` returns is in, or none for return numbers
    /// that can't be (zero, or past the count).
    fn of_return(number: u8, of: u8) -> Option<ReturnGroups> {
        if number == 0 || number > of {
            return None;
        }
        Some(match (number, of) {
            (_, 1) => ReturnGroups::SINGLE,
            (1, _) => ReturnGroups::FIRST,
            (n, of) if n == of => ReturnGroups::LAST,
            _ => ReturnGroups::INTERMEDIATE,
        })
    }

    /// The choice in words, for a notice or a layer's description.
    pub fn describe(self) -> String {
        match self {
            ReturnGroups::ALL => "all returns".into(),
            ReturnGroups::NONE => "no returns".into(),
            g if g == ReturnGroups::SINGLE.with(ReturnGroups::FIRST) => "first returns (single ones included)".into(),
            g if g == ReturnGroups::SINGLE.with(ReturnGroups::LAST) => "last returns (single ones included)".into(),
            g if g == ReturnGroups::FIRST.with(ReturnGroups::INTERMEDIATE).with(ReturnGroups::LAST) => {
                "returns of pulses with several".into()
            }
            g => {
                let named: Vec<&str> = [
                    (ReturnGroups::SINGLE, "single"),
                    (ReturnGroups::FIRST, "first of several"),
                    (ReturnGroups::INTERMEDIATE, "intermediate"),
                    (ReturnGroups::LAST, "last of several"),
                ]
                .iter()
                .filter(|(group, _)| g.contains(*group))
                .map(|(_, name)| *name)
                .collect();
                format!("{} returns", named.join(", "))
            }
        }
    }
}

/// What one point says of itself that a filter asks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PointFacts {
    pub class: u8,
    /// This point's return number, from 1.
    pub return_number: u8,
    /// How many returns its pulse had.
    pub returns: u8,
    /// Whether the point is one of a swath overlap: flagged so in point formats 6 to 10, classed so
    /// (class 12) in formats 0 to 5.
    pub overlap: bool,
}

impl PointFacts {
    /// The facts of a point record of `format`: its return bits, and whether it is an overlap point,
    /// by its flag in the extended formats and by its class in the others. `returns_byte` is the
    /// record's byte 14 and `flags_byte` its byte 15 (the classification byte of formats 0 to 5,
    /// whose flags nothing here reads).
    pub fn of_record(format: u8, class: u8, returns_byte: u8, flags_byte: u8) -> PointFacts {
        if format >= 6 {
            // Extended: return number in the low four bits, count in the high four; the overlap flag
            // is bit 3 of the classification flags byte.
            PointFacts { class, return_number: returns_byte & 0x0F, returns: returns_byte >> 4, overlap: flags_byte & 0x08 != 0 }
        } else {
            // Return number in the low three bits, count in the next three; there is no flag, overlap
            // points have a class of their own.
            PointFacts { class, return_number: returns_byte & 0x07, returns: (returns_byte >> 3) & 0x07, overlap: class == LEGACY_OVERLAP }
        }
    }
}

/// Which points to keep.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PointFilter {
    /// One bit for each of the classes 0 to 22 and [`OTHER_CLASS`] for the rest.
    classes: u32,
    returns: ReturnGroups,
    exclude_overlap: bool,
}

/// The bit of class `code` in a filter's set.
const fn class_bit(code: u8) -> u32 {
    1 << if code < OTHER_CLASS { code } else { OTHER_CLASS }
}

/// Every bit of the set: the named classes and "other".
const ALL_CLASSES: u32 = (1 << (OTHER_CLASS as u32 + 1)) - 1;

impl PointFilter {
    /// Keeps every point.
    pub const fn keep_all() -> PointFilter {
        PointFilter { classes: ALL_CLASSES, returns: ReturnGroups::ALL, exclude_overlap: false }
    }

    /// Keeps the points of `classes` (a code of 23 or more is "other") and of the return groups
    /// `returns`, and leaves out the overlap points with `exclude_overlap`.
    pub fn new(classes: impl IntoIterator<Item = u8>, returns: ReturnGroups, exclude_overlap: bool) -> PointFilter {
        PointFilter { classes: classes.into_iter().fold(0, |set, c| set | class_bit(c)), returns, exclude_overlap }
    }

    /// Only the classes `codes`, every return.
    pub fn classes(codes: impl IntoIterator<Item = u8>) -> PointFilter {
        PointFilter::new(codes, ReturnGroups::ALL, false)
    }

    /// Every class but noise (low point and high noise).
    pub fn without_noise() -> PointFilter {
        PointFilter::new((0..=OTHER_CLASS).filter(|c| *c != 7 && *c != 18), ReturnGroups::ALL, false)
    }

    /// Whether the filter leaves out any point it could.
    pub fn is_active(&self) -> bool {
        *self != PointFilter::keep_all()
    }

    /// Whether the filter keeps no point at all: no class or no return group chosen.
    pub fn is_empty(&self) -> bool {
        self.classes == 0 || self.returns == ReturnGroups::NONE
    }

    /// The classes chosen, as codes (the first of the "other" ones, 23, stands for them all).
    pub fn chosen_classes(&self) -> Vec<u8> {
        (0..=OTHER_CLASS).filter(|c| self.classes & class_bit(*c) != 0).collect()
    }

    pub fn return_groups(&self) -> ReturnGroups {
        self.returns
    }

    pub fn excludes_overlap(&self) -> bool {
        self.exclude_overlap
    }

    /// Whether the point described by `p` is kept. A point whose return numbers can't be (zero, or
    /// past the count) is in no group, so it is kept only when every return is.
    pub fn keeps(&self, p: PointFacts) -> bool {
        if self.classes & class_bit(p.class) == 0 || (self.exclude_overlap && p.overlap) {
            return false;
        }
        match self.returns {
            ReturnGroups::ALL => true,
            groups => ReturnGroups::of_return(p.return_number, p.returns).is_some_and(|g| groups.contains(g)),
        }
    }

    /// The filter in words, for the notice that says how many points it kept.
    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        if self.classes != ALL_CLASSES {
            let names: Vec<&str> = self.chosen_classes().into_iter().map(class_name).collect();
            parts.push(if names.is_empty() { "no classes".to_string() } else { format!("classes: {}", names.join(", ")) });
        }
        if self.returns != ReturnGroups::ALL {
            parts.push(self.returns.describe());
        }
        if self.exclude_overlap {
            parts.push("without overlap points".into());
        }
        if parts.is_empty() { "every point".into() } else { parts.join("; ") }
    }
}

impl Default for PointFilter {
    fn default() -> PointFilter {
        PointFilter::keep_all()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(class: u8, return_number: u8, returns: u8) -> PointFacts {
        PointFacts { class, return_number, returns, overlap: false }
    }

    #[test]
    fn keep_all_keeps_everything_even_a_point_with_return_numbers_that_cant_be() {
        let f = PointFilter::keep_all();
        assert!(!f.is_active() && !f.is_empty());
        for facts in [p(2, 1, 1), p(255, 0, 0), p(7, 9, 3), p(0, 3, 0)] {
            assert!(f.keeps(facts), "{facts:?}");
        }
        assert!(f.keeps(PointFacts { overlap: true, ..p(2, 1, 1) }));
        assert_eq!(f.describe(), "every point");
    }

    #[test]
    fn classes_are_kept_by_code_and_every_code_past_the_named_ones_is_one_choice() {
        let ground = PointFilter::classes([2]);
        assert!(ground.keeps(p(2, 1, 1)) && !ground.keeps(p(3, 1, 1)) && !ground.keeps(p(64, 1, 1)));
        // 23 to 255 go together: ticking "other" keeps a reserved class and a user-defined one.
        let other = PointFilter::classes([OTHER_CLASS]);
        assert!(other.keeps(p(23, 1, 1)) && other.keeps(p(64, 1, 1)) && other.keeps(p(255, 1, 1)));
        assert!(!other.keeps(p(22, 1, 1)));
        // A code past the named ones given to the filter is "other" too.
        assert!(PointFilter::classes([200]).keeps(p(23, 1, 1)));
        let no_noise = PointFilter::without_noise();
        assert!(no_noise.keeps(p(2, 1, 1)) && no_noise.keeps(p(40, 1, 1)) && !no_noise.keeps(p(7, 1, 1)) && !no_noise.keeps(p(18, 1, 1)));
        assert!(no_noise.is_active());
    }

    #[test]
    fn the_return_groups_are_disjoint_and_cover_every_point_with_return_numbers_that_can_be() {
        let groups = [ReturnGroups::SINGLE, ReturnGroups::FIRST, ReturnGroups::INTERMEDIATE, ReturnGroups::LAST];
        for of in 1..=15u8 {
            for number in 1..=of {
                let kept: Vec<bool> = groups.iter().map(|g| PointFilter::new(0..=OTHER_CLASS, *g, false).keeps(p(2, number, of))).collect();
                assert_eq!(kept.iter().filter(|k| **k).count(), 1, "return {number} of {of} is in exactly one group: {kept:?}");
            }
        }
        let single_or_last = PointFilter::new(0..=OTHER_CLASS, ReturnGroups::SINGLE.with(ReturnGroups::LAST), false);
        assert!(single_or_last.keeps(p(2, 1, 1)) && single_or_last.keeps(p(2, 3, 3)));
        assert!(!single_or_last.keeps(p(2, 1, 3)) && !single_or_last.keeps(p(2, 2, 3)));
        let last_only = PointFilter::new(0..=OTHER_CLASS, ReturnGroups::LAST, false);
        assert!(!last_only.keeps(p(2, 1, 1)) && last_only.keeps(p(2, 2, 2)));
    }

    #[test]
    fn return_numbers_that_cant_be_are_in_no_group() {
        let first = PointFilter::new(0..=OTHER_CLASS, ReturnGroups::FIRST, false);
        for facts in [p(2, 0, 3), p(2, 4, 3), p(2, 1, 0), p(2, 0, 0)] {
            assert!(!first.keeps(facts), "{facts:?}");
        }
    }

    #[test]
    fn overlap_points_are_left_out_only_when_asked() {
        let overlapping = PointFacts { overlap: true, ..p(2, 1, 1) };
        assert!(PointFilter::new(0..=OTHER_CLASS, ReturnGroups::ALL, false).keeps(overlapping));
        let without = PointFilter::new(0..=OTHER_CLASS, ReturnGroups::ALL, true);
        assert!(!without.keeps(overlapping) && without.keeps(p(2, 1, 1)) && without.is_active());
    }

    #[test]
    fn a_filter_with_no_class_or_no_group_keeps_nothing_and_says_so() {
        assert!(PointFilter::classes([]).is_empty());
        assert!(PointFilter::new(0..=OTHER_CLASS, ReturnGroups::NONE, false).is_empty());
        assert!(!PointFilter::classes([]).keeps(p(2, 1, 1)));
        assert!(!PointFilter::new(0..=OTHER_CLASS, ReturnGroups::NONE, false).keeps(p(2, 1, 1)));
    }

    #[test]
    fn the_record_bits_are_read_by_the_formats_layout() {
        // Formats 0 to 5: return number in bits 0-2, count in bits 3-5; no overlap flag.
        let f = PointFacts::of_record(3, 2, 0b0010_1001, 0xFF);
        assert_eq!((f.return_number, f.returns, f.overlap), (1, 5, false));
        // Their overlap points are class 12, which formats 6 to 10 reserve.
        assert!((0..=5).all(|format| PointFacts::of_record(format, 12, 0x09, 12).overlap));
        assert!((6..=10).all(|format| !PointFacts::of_record(format, 12, 0x11, 0).overlap));
        // Formats 6 to 10: return number in bits 0-3, count in bits 4-7; overlap is flag bit 3.
        let f = PointFacts::of_record(6, 2, 0b0111_1010, 0b0000_1000);
        assert_eq!((f.return_number, f.returns, f.overlap), (10, 7, true));
        let f = PointFacts::of_record(8, 2, 0x11, 0b1111_0111);
        assert_eq!((f.return_number, f.returns, f.overlap), (1, 1, false));
    }

    #[test]
    fn a_filter_is_described_in_words() {
        let f = PointFilter::new([2, 6], ReturnGroups::SINGLE.with(ReturnGroups::LAST), true);
        assert_eq!(f.describe(), "classes: Ground, Building; last returns (single ones included); without overlap points");
        assert_eq!(PointFilter::classes([]).describe(), "no classes");
        assert_eq!(ReturnGroups::INTERMEDIATE.describe(), "intermediate returns");
        assert_eq!(class_name(OTHER_CLASS), "Other (reserved or user-defined)");
        assert_eq!(class_name(2), "Ground");
    }
}
