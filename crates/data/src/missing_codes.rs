//! Numbers written for a missing value, such as -99997, found in a dataset's numeric fields.

use crate::{Dataset, ValueRef};
use std::collections::BTreeMap;

/// The fewest rows of a field that hold a number before it is taken for a code.
const MIN_ROWS: usize = 3;

/// Rows of a field read between looks at Cancel.
const CHECK_EVERY: usize = 1 << 16;

#[cfg(any(test, feature = "row-slice"))]
thread_local! {
    static LOOKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// For tests only: how many times this thread has read columns for [`Dataset::missing_codes`].
#[cfg(any(test, feature = "row-slice"))]
#[doc(hidden)]
pub fn looks() -> usize {
    LOOKS.with(std::cell::Cell::get)
}

/// A number a field holds that may stand for a missing value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MissingCode {
    /// The field, by its position.
    pub field: usize,
    pub code: i64,
    /// The rows that hold it.
    pub rows: usize,
}

/// `value` when it is written as codes for a missing value are: -999, or four digits or more, all
/// nines but the last, which isn't 0 (-9999, -99997, -999999).
fn code(value: ValueRef<'_>) -> Option<i64> {
    let n = match value {
        ValueRef::Int(n) => n,
        // Whole, and within an integer's range (-2^63 up), so the cast is exact. Codes are negative.
        ValueRef::Float(f) if f.fract() == 0.0 && (-9_223_372_036_854_775_808.0..=-999.0).contains(&f) => f as i64,
        _ => return None,
    };
    if n > -999 {
        return None;
    }
    let (rest, last) = (n.unsigned_abs() / 10, n.unsigned_abs() % 10);
    let nines = rest.checked_add(1).and_then(|r| r.checked_ilog10().and_then(|digits| 10u64.checked_pow(digits)).map(|p| p == r));
    (nines == Some(true) && (last == 9 || (rest >= 999 && last != 0))).then_some(n)
}

impl Dataset {
    /// Each code [`MIN_ROWS`] or more rows of a numeric field hold, when every other number of the
    /// field that isn't itself written as a code is above a tenth of it, so far from it. In field
    /// order.
    ///
    /// One pass over each numeric column, allocating nothing for a cell. What it finds is kept with
    /// the rows ([`crate::Features`]) until one changes, so a read on another thread can look and
    /// the layer has it when it lands. Stopped by Cancel, which keeps nothing.
    pub fn missing_codes(&self) -> crate::Result<std::sync::Arc<[MissingCode]>> {
        let numeric: Vec<usize> = self.fields.iter().enumerate().filter(|(_, f)| f.ty.is_numeric()).map(|(i, _)| i).collect();
        if let Some(found) = self.features.kept_codes(&numeric) {
            return Ok(found);
        }
        #[cfg(any(test, feature = "row-slice"))]
        LOOKS.with(|n| n.set(n.get() + 1));
        let mut found = Vec::new();
        for &field in &numeric {
            // Few numbers are written as codes, so this stays small whatever the column holds.
            let mut codes: BTreeMap<i64, usize> = BTreeMap::new();
            let mut lowest = f64::INFINITY;
            for (row, value) in self.features.column(field).enumerate() {
                if row.is_multiple_of(CHECK_EVERY) {
                    crate::progress::check()?;
                }
                if let Some(c) = code(value) {
                    *codes.entry(c).or_default() += 1;
                    continue;
                }
                match value {
                    ValueRef::Int(n) => lowest = lowest.min(n as f64),
                    ValueRef::Float(f) if f.is_finite() => lowest = lowest.min(f),
                    _ => {}
                }
            }
            let far = |c: i64| lowest > c as f64 / 10.0;
            let held = codes.into_iter().filter(|&(c, rows)| rows >= MIN_ROWS && far(c));
            found.extend(held.map(|(code, rows)| MissingCode { field, code, rows }));
        }
        let found: std::sync::Arc<[MissingCode]> = found.into();
        self.features.keep_codes(numeric, &found);
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Field, FieldType, GeometryType, Value};

    #[test]
    fn codes_are_nines_but_for_the_last_digit() {
        for n in [-999, -9999, -9991, -99_995, -99_997, -999_999, -99_999_999] {
            assert_eq!(code(ValueRef::Int(n)), Some(n), "{n}");
            assert_eq!(code(ValueRef::Float(n as f64)), Some(n), "{n}.0");
        }
        for n in [-99, -998, -9990, -9989, -10_000, -19_999, 999, 9999, 0, i64::MIN, i64::MAX] {
            assert_eq!(code(ValueRef::Int(n)), None, "{n}");
        }
        for f in [-9999.5, f64::NAN, f64::NEG_INFINITY, -1e300] {
            assert_eq!(code(ValueRef::Float(f)), None, "{f}");
        }
        assert_eq!(code(ValueRef::Text("-9999")), None);
        // Past 2^53 a double still holds some of them exactly.
        assert_eq!(code(ValueRef::Int(-9_999_999_999_999_998)), Some(-9_999_999_999_999_998));
        assert_eq!(code(ValueRef::Float(-9_999_999_999_999_998.0)), Some(-9_999_999_999_999_998));
    }

    /// What was found goes with the rows to their copies, and no further than the first change.
    #[test]
    fn codes_found_are_kept_until_a_row_changes() {
        let mut ds = Dataset::new("d", GeometryType::None, vec![Field::new("t", FieldType::Text), Field::new("n", FieldType::Integer)]);
        for _ in 0..3 {
            ds.push(None, vec![Value::Text("a".into()), Value::Int(-99_997)]);
        }
        let found = ds.missing_codes().unwrap();
        assert_eq!(*found, [MissingCode { field: 1, code: -99_997, rows: 3 }]);
        let mut copy = ds.clone();
        assert!(std::sync::Arc::ptr_eq(&found, &copy.missing_codes().unwrap()), "not looked for again");
        copy.features.set_value(0, 1, Value::Int(5));
        assert!(copy.missing_codes().unwrap().is_empty());
        assert!(std::sync::Arc::ptr_eq(&found, &ds.missing_codes().unwrap()), "the other keeps its own");
        copy.push(None, vec![Value::Null, Value::Int(-99_997)]);
        assert_eq!(copy.missing_codes().unwrap().len(), 1);
        // However a row is added.
        let rows = |ds: &Dataset| ds.missing_codes().unwrap().first().map_or(0, |c| c.rows);
        let before = rows(&copy);
        copy.features.try_push_shape(98, None, vec![Value::Null, Value::Int(-99_997)]).unwrap();
        assert_eq!(rows(&copy), before + 1);
        copy.features.try_push_row(crate::Feature::new(99, None, vec![Value::Null, Value::Int(-99_997)])).unwrap();
        assert_eq!(rows(&copy), before + 2);
        // The numeric fields are not those looked through.
        ds.fields.swap(0, 1);
        assert!(ds.missing_codes().unwrap().is_empty());
    }

    #[test]
    fn a_cancelled_look_ends_and_keeps_nothing() {
        struct Stopped;
        impl crate::progress::Probe for Stopped {
            fn cancelled(&self) -> bool {
                true
            }
            fn begin(&self, _: u64) {}
            fn advance(&self, _: u64) {}
        }
        let mut ds = Dataset::new("d", GeometryType::None, vec![Field::new("n", FieldType::Integer)]);
        for _ in 0..3 {
            ds.push(None, vec![Value::Int(-99_997)]);
        }
        {
            let _guard = crate::progress::install(Some(std::sync::Arc::new(Stopped)));
            assert!(matches!(ds.missing_codes(), Err(crate::DataError::Cancelled)));
        }
        assert_eq!(ds.missing_codes().unwrap().len(), 1);
    }
}
