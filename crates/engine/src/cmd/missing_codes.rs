//! Numbers written for a missing value, such as -99997, said when their file is added (#5518).
//! A file doesn't say which numbers are codes, so none is changed: Set Values To Null does that.

use crate::notice_text::NoticeText;
use rustgis_data::Dataset;

/// The most characters of a field's name the notice gives.
const MAX_FIELD_NAME: usize = 40;

/// Looks through the rows a read thread gave, before they land, so [`note`] has nothing to look for
/// on the window thread. A cancelled run is left for the read's own check to end.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn look_through<'a>(read: impl IntoIterator<Item = &'a (Dataset, rustgis_data::ReadReport)>) {
    for (ds, report) in read {
        look_through_all(std::iter::once(ds).chain(&report.split));
    }
}

/// [`look_through`] of datasets held without a report, or with one that splits none off.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn look_through_all<'a>(datasets: impl IntoIterator<Item = &'a Dataset>) {
    for ds in datasets {
        if ds.missing_codes().is_err() {
            return;
        }
    }
}

/// What to say of the layer or table `name`: the codes its numeric fields hold
/// ([`Dataset::missing_codes`]). `None` when there are none.
///
/// A file read on a read thread was looked through there ([`look_through`]), so this only takes
/// what was found. Rows that come another way (pasted, drawn from a service, any in the browser) are
/// looked through here, on the window thread, as the layer or table lands, and without Cancel: they
/// come from many readers, and this is the one place they all pass. It is one pass over each numeric column, which
/// allocates nothing for a cell; 500,000 rows of 100 numeric fields, 50 million cells, took about a
/// third of a second in an optimized build. A layer read in place holds no rows to look at.
pub(super) fn note(name: &str, ds: &Dataset) -> Option<NoticeText> {
    // Only a cancelled run stops the look, and then nothing is said of the layer.
    let codes = ds.missing_codes().ok()?;
    let found: Vec<NoticeText> = codes
        .iter()
        .filter_map(|c| {
            let field = ds.fields.get(c.field)?;
            let shown: String = field.name.chars().take(MAX_FIELD_NAME).map(|c| if c.is_control() { '?' } else { c }).collect();
            Some(NoticeText::format(
                "{code} in '{field}' ({rows} rows)",
                [("code", c.code.to_string().into()), ("field", shown.into()), ("rows", c.rows.to_string().into())],
            ))
        })
        .collect();
    (!found.is_empty()).then(|| {
        NoticeText::format(
            "{name}: {codes} may stand for missing values, which count in means, sums and class breaks. Set Values To Null turns them into null",
            [("name", name.to_string().into()), ("codes", NoticeText::list_capped(found))],
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_data::{Field, FieldType, GeometryType, Value};

    #[test]
    fn a_code_past_2_53_is_said_in_a_whole_number_and_a_decimal_field() {
        let fields = vec![Field::new("n", FieldType::Integer), Field::new("x", FieldType::Double)];
        let mut ds = Dataset::new("big", GeometryType::None, fields);
        for _ in 0..3 {
            ds.push(None, vec![Value::Int(-9_999_999_999_999_998), Value::Float(-9_999_999_999_999_998.0)]);
        }
        let said = note("big", &ds).unwrap().english();
        assert!(said.contains("-9999999999999998 in 'n' (3 rows)"), "{said}");
        assert!(said.contains("-9999999999999998 in 'x' (3 rows)"), "{said}");
    }

    #[test]
    fn a_notice_names_five_and_counts_the_rest() {
        let fields = (0..7).map(|i| Field::new(format!("f\n{i}{}", "x".repeat(60)), FieldType::Integer)).collect();
        let mut ds = Dataset::new("wide", GeometryType::None, fields);
        for _ in 0..3 {
            ds.push(None, vec![Value::Int(-99_997); 7]);
        }
        let said = note("wide", &ds).unwrap().english();
        assert_eq!(said.matches("-99997 in 'f?").count(), 5, "{said}");
        assert!(said.contains("; 2 more may stand for missing values"), "{said}");
        assert!(!said.contains(&"x".repeat(40)) && !said.contains('\n'), "{said}");
    }
}
