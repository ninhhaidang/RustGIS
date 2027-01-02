//! Set Values To Null: a copy of a layer or table with the numbers that stand for a missing value,
//! such as -99997, made null in its numeric fields (#5518).

use super::*;
use rustgis_data::error::ErrorCode;

const TOOL: &str = "Set Values To Null";

/// The most numbers one run makes null.
const MAX_VALUES: usize = 100;

/// Rows looked at before those found in them are made null, so the rows found are never all listed.
const ROWS_AT_ONCE: usize = 4096;

/// The most fields the message names.
const MAX_NAMED: usize = 5;

/// A number to make null, as a whole-number cell and as a decimal one compare with it. Text is
/// read exactly for whole-number cells: 10000000000000001.0 isn't rounded to its neighbour. A JSON
/// number with a point or an exponent is already a double here, rounded by whoever parsed it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Code {
    /// None when the number isn't whole or is beyond `i64`: no whole-number cell holds it.
    whole: Option<i64>,
    /// None for a whole number that no double holds: no decimal cell holds it.
    double: Option<f64>,
}

impl Code {
    fn integer(n: i64) -> Code {
        Code { whole: Some(n), double: (n as f64 as i128 == i128::from(n)).then_some(n as f64) }
    }

    fn of(f: f64) -> Option<Code> {
        if !f.is_finite() {
            return None;
        }
        // 2^63, the first double past `i64`.
        let range = -9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0;
        let whole = (f.fract() == 0.0 && range.contains(&f)).then_some(f as i64);
        Some(Code { whole, double: Some(f) })
    }

    fn parse(text: &str) -> Option<Code> {
        if let Ok(n) = text.parse::<i64>() {
            return Some(Code::integer(n));
        }
        let f = text.parse::<f64>().ok()?;
        let code = Code::of(f)?;
        // A number too small for a double reads as 0, but no cell holds it, 0 included.
        let mantissa = text.split(['e', 'E']).next().unwrap_or(text);
        if f == 0.0 && mantissa.bytes().any(|b| matches!(b, b'1'..=b'9')) {
            return Some(Code { whole: None, double: None });
        }
        let Some(digits) = whole_digits(text) else {
            return Some(Code { whole: None, ..code });
        };
        // However a whole number is spelled, a decimal cell holds it only when the cell's double,
        // written out in full, has the same digits.
        let sign = if text.starts_with('-') { "-" } else { "" };
        let whole = format!("{sign}{digits}").parse().ok();
        Some(Code { whole, double: (format!("{:.0}", f.abs()) == digits).then_some(f) })
    }
}

/// The numbers to make null, in order, so a cell is looked for rather than compared with each.
struct Codes {
    whole: Vec<i64>,
    double: Vec<f64>,
}

impl Codes {
    fn new(codes: &[Code]) -> Codes {
        let mut whole: Vec<i64> = codes.iter().filter_map(|c| c.whole).collect();
        whole.sort_unstable();
        // -0.0 is 0.0, as `==` has it, but `total_cmp` tells them apart.
        let mut double: Vec<f64> = codes.iter().filter_map(|c| c.double).map(|f| f + 0.0).collect();
        double.sort_unstable_by(f64::total_cmp);
        Codes { whole, double }
    }

    fn holds(&self, value: ValueRef<'_>) -> bool {
        match value {
            ValueRef::Int(n) => self.whole.binary_search(&n).is_ok(),
            ValueRef::Float(f) => self.double.binary_search_by(|c| c.total_cmp(&(f + 0.0))).is_ok(),
            _ => false,
        }
    }
}

/// The digits, without sign or leading zeros, of the whole number that a decimal or exponent
/// spelling stands for; None when it isn't whole. `text` has already parsed as a finite double, so
/// a whole number has at most 309 of them. Takes time in proportion to its length, whatever the
/// exponent says.
fn whole_digits(text: &str) -> Option<String> {
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    let (mantissa, exponent) = unsigned.split_once(['e', 'E']).unwrap_or((unsigned, "0"));
    let (before, after) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = || before.bytes().chain(after.bytes());
    let count = before.len().checked_add(after.len())?;
    let Some(zeros) = digits().rev().position(|d| d != b'0') else { return Some("0".into()) };
    // The power of ten on the digits up to the last one that isn't 0: below 0, it isn't whole.
    let power = exponent.parse::<i64>().ok()?.checked_sub(i64::try_from(after.len()).ok()?)?.checked_add(i64::try_from(zeros).ok()?)?;
    let power = usize::try_from(power).ok()?;
    let significant = digits().take(count.checked_sub(zeros)?).skip_while(|&d| d == b'0');
    let mut whole: String = significant.map(char::from).take(310).collect();
    if whole.len().checked_add(power)? > 309 {
        return None;
    }
    whole.extend(std::iter::repeat_n('0', power));
    Some(whole)
}

fn invalid(what: String) -> String {
    ErrorCode::InvalidParameter.message(format!("{TOOL}: {what}"))
}

/// The numbers of the `values` parameter: a number, text of numbers separated by commas, or a list
/// of those.
fn codes(v: Option<&Json>) -> Result<Vec<Code>, String> {
    let wrong = || invalid("'Values' must be a number or a list of numbers".into());
    let items = match v {
        Some(Json::Array(items)) => items.as_slice(),
        Some(one) => std::slice::from_ref(one),
        None => return Err(wrong()),
    };
    let mut out = Vec::new();
    let mut keep = |code: Code| {
        if out.len() == MAX_VALUES {
            return Err(invalid(format!("'Values' takes at most {MAX_VALUES} numbers")));
        }
        out.push(code);
        Ok(())
    };
    for item in items {
        match item {
            Json::Number(n) => {
                // An integer past `i64` is read from its digits, not rounded to a double first.
                let code = match (n.as_i64(), n.as_u64()) {
                    (Some(i), _) => Some(Code::integer(i)),
                    (None, Some(u)) => Code::parse(&u.to_string()),
                    (None, None) => n.as_f64().and_then(Code::of),
                };
                keep(code.ok_or_else(wrong)?)?;
            }
            Json::String(text) => {
                for part in text.split(',').map(str::trim).filter(|part| !part.is_empty()) {
                    let code = Code::parse(part).ok_or_else(|| {
                        let shown: String = part.chars().take(40).map(|c| if c.is_control() { '?' } else { c }).collect();
                        invalid(format!("'{shown}' in 'Values' isn't a number"))
                    })?;
                    keep(code)?;
                }
            }
            _ => return Err(wrong()),
        }
    }
    if out.is_empty() {
        return Err(invalid("'Values' holds no number".into()));
    }
    Ok(out)
}

pub(super) fn run(inp: &dyn Inputs, p: &Json) -> Result<ToolResult, String> {
    let ds = input(inp, p, "input")?;
    let codes = Codes::new(&codes(p.get("values"))?);
    let mut fields = key_fields(ds, p.get("fields"), "Field")?;
    if let Some(f) = fields.iter().filter_map(|&i| ds.fields.get(i)).find(|f| !f.ty.is_numeric()) {
        return Err(invalid(format!("'{}' isn't a numeric field", f.name)));
    }
    if fields.is_empty() {
        fields = ds.fields.iter().enumerate().filter(|(_, f)| f.ty.is_numeric()).map(|(i, _)| i).collect();
    }
    if fields.is_empty() {
        return Err(invalid(format!("'{}' has no numeric field", ds.name)));
    }
    let name = out_name(p, format!("{}_SetNull", ds.name));
    // A table lands in place of the table of its name: here, of the input it is to leave as it is.
    if ds.geometry_type == GeometryType::None && name == ds.name {
        return Err(invalid("'Output Name' is the input table's: the copy would replace it, so give another name".into()));
    }
    let selected = selection_of(inp, p, "input");
    let count = selected_rows(selected, ds.features.len()).count();
    let mut out = copy_schema(ds, name, ds.geometry_type);
    (out.crs, out.crs_incomplete, out.zm_dropped) = (ds.crs, ds.crs_incomplete, ds.zm_dropped);
    out.polygon_on_left = ds.polygon_on_left;
    // Shares the input's storage where it keeps every row of a part, and changing a column copies
    // only that column's parts.
    crate::control::begin(count);
    out.features = if selected.is_empty() {
        ds.features.renumbered(counted_step)
    } else {
        ds.features.subset(&rows(inp, p, "input", ds), counted_step)
    }
    .map_err(copy_stopped(TOOL, count))?;
    crate::control::finish();
    out.features.fit_values(out.fields.len());

    let len = out.features.len();
    crate::control::begin(len.saturating_mul(fields.len()));
    let mut read = 0usize;
    let mut total = 0usize;
    let mut changed = Vec::new();
    let mut more = 0usize;
    let mut hits = Vec::new();
    for fi in fields {
        let mut nulled = 0usize;
        for start in (0..len).step_by(ROWS_AT_ONCE) {
            crate::control::reached(read);
            crate::control::check()?;
            let end = start.saturating_add(ROWS_AT_ONCE).min(len);
            hits.clear();
            hits.extend((start..end).filter(|&r| out.features.row(r).is_some_and(|row| codes.holds(row.value(fi)))));
            for &row in &hits {
                out.features.set_value(row, fi, Value::Null);
            }
            nulled = nulled.saturating_add(hits.len());
            read = read.saturating_add(end.saturating_sub(start));
        }
        if nulled == 0 {
            continue;
        }
        out.features.pack_column(fi);
        total = total.saturating_add(nulled);
        match ds.fields.get(fi) {
            Some(f) if changed.len() < MAX_NAMED => changed.push(format!("'{}' {nulled}", f.name)),
            _ => more += 1,
        }
    }
    crate::control::finish();

    let message = if total == 0 {
        format!("{TOOL}: no value in the numeric fields is one of those given")
    } else {
        let values = if total == 1 { "value" } else { "values" };
        let more = if more > 0 { format!(", and {more} more") } else { String::new() };
        format!("{TOOL}: made {total} {values} null ({}{more})", changed.join(", "))
    };
    let output = if out.geometry_type == GeometryType::None { Output::Table(out) } else { Output::Layer(out) };
    Ok(ToolResult { findings: None, losses: Vec::new(), output, messages: vec![message] })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_data::{Shape, ZmDrops};
    use serde_json::json;

    struct One(Dataset, Vec<usize>);
    impl Inputs for One {
        fn dataset(&self, name: &str) -> Option<&Dataset> {
            (name == self.0.name).then_some(&self.0)
        }
        fn selection(&self, _: &str) -> &[usize] {
            &self.1
        }
    }

    /// A table of a text field, a whole-number one and a decimal one.
    fn table() -> Dataset {
        let fields = [("t", FieldType::Text), ("n", FieldType::Integer), ("x", FieldType::Double)];
        let mut ds = Dataset::new("d", GeometryType::None, fields.map(|(name, ty)| Field::new(name, ty)).to_vec());
        for (n, x) in [(-99_997, -99_997.0), (5, 0.5), (-99_995, -9999.5), (9_007_199_254_740_993, -1.0)] {
            ds.push(None, vec![Value::Text("-99997".into()), Value::Int(n), Value::Float(x)]);
        }
        ds
    }

    fn nulled(params: Json) -> Result<(Dataset, Vec<String>), String> {
        let mut p = params;
        p["input"] = json!("d");
        let r = crate::run("setValuesToNull", &One(table(), Vec::new()), &p)?;
        match r.output {
            Output::Table(ds) => Ok((ds, r.messages)),
            _ => panic!("a table gives a table"),
        }
    }

    fn column(ds: &Dataset, field: usize) -> Vec<Value> {
        ds.features.column(field).map(|v| v.to_value()).collect()
    }

    #[test]
    fn the_numbers_given_are_null_in_every_numeric_field() {
        let (out, said) = nulled(json!({"values": "-99997, -99995,-9999.5"})).unwrap();
        assert_eq!(out.name, "d_SetNull");
        assert_eq!(column(&out, 0), vec![Value::Text("-99997".into()); 4], "text isn't a numeric field");
        assert_eq!(column(&out, 1), [Value::Null, Value::Int(5), Value::Null, Value::Int(9_007_199_254_740_993)]);
        assert_eq!(column(&out, 2), [Value::Null, Value::Float(0.5), Value::Null, Value::Float(-1.0)]);
        assert_eq!(said, ["Set Values To Null: made 4 values null ('n' 2, 'x' 2)"]);
    }

    #[test]
    fn numbers_and_lists_are_read_and_a_named_field_alone_changes() {
        for values in [json!(-99997), json!([-99997]), json!(["-99997"]), json!("-99997.0")] {
            let (out, said) = nulled(json!({"values": values, "fields": "x"})).unwrap();
            assert_eq!(column(&out, 1), column(&table(), 1), "{values}");
            assert_eq!(column(&out, 2)[0], Value::Null, "{values}");
            assert_eq!(said, ["Set Values To Null: made 1 value null ('x' 1)"], "{values}");
        }
        // A whole number past what a double holds is compared digit for digit.
        let (out, said) = nulled(json!({"values": "9007199254740992"})).unwrap();
        assert_eq!(column(&out, 1), column(&table(), 1));
        assert_eq!(said, ["Set Values To Null: no value in the numeric fields is one of those given"]);
    }

    #[test]
    fn a_whole_number_past_2_53_written_as_a_decimal_matches_whole_number_cells() {
        let mut ds = Dataset::new("d", GeometryType::None, vec![Field::new("n", FieldType::Integer)]);
        for n in [10_000_000_000_000_000, 10_000_000_000_000_001] {
            ds.push(None, vec![Value::Int(n)]);
        }
        let ds = One(ds, Vec::new());
        for values in [json!("1e16"), json!("10000000000000000.0"), json!(1e16), json!([1e16])] {
            let r = crate::run("setValuesToNull", &ds, &json!({"input": "d", "values": values})).unwrap();
            let Output::Table(out) = r.output else { panic!("a table gives a table") };
            assert_eq!(column(&out, 0), [Value::Null, Value::Int(10_000_000_000_000_001)], "{values}");
        }
    }

    #[test]
    fn a_whole_number_past_i64_matches_only_the_decimal_cell_that_holds_it() {
        const TWO_63: f64 = 9_223_372_036_854_775_808.0;
        const TWO_64: f64 = 18_446_744_073_709_551_616.0;
        let mut ds = Dataset::new("d", GeometryType::None, vec![Field::new("x", FieldType::Double)]);
        for x in [TWO_63, TWO_64, -TWO_64] {
            ds.push(None, vec![Value::Float(x)]);
        }
        let ds = One(ds, Vec::new());
        let left = |values: Json| {
            let r = crate::run("setValuesToNull", &ds, &json!({"input": "d", "values": values})).unwrap();
            let Output::Table(out) = r.output else { panic!("a table gives a table") };
            column(&out, 0)
        };
        let all = [Value::Float(TWO_63), Value::Float(TWO_64), Value::Float(-TWO_64)];
        for values in [
            json!("9223372036854775809"),
            json!("18446744073709551615"),
            json!("18446744073709551615.0"),
            json!("-18446744073709551615"),
            json!(9_223_372_036_854_775_809_u64),
            json!(u64::MAX),
        ] {
            assert_eq!(left(values.clone()), all, "{values}");
        }
        for (values, row) in [
            (json!("9223372036854775808"), 0),
            (json!(9_223_372_036_854_775_808_u64), 0),
            (json!("18446744073709551616"), 1),
            (json!("1.8446744073709551616e19"), 1),
            (json!("-18446744073709551616"), 2),
        ] {
            let mut expected = all.clone();
            expected[row] = Value::Null;
            assert_eq!(left(values.clone()), expected, "{values}");
        }
    }

    #[test]
    fn every_spelling_of_a_whole_number_matches_the_same_decimal_cells() {
        // 2^53: the next whole number, ...993, is one no double holds.
        const HELD: f64 = 9_007_199_254_740_992.0;
        let mut ds = Dataset::new("d", GeometryType::None, vec![Field::new("x", FieldType::Double)]);
        ds.push(None, vec![Value::Float(HELD)]);
        let ds = One(ds, Vec::new());
        let left = |values: &str| {
            let r = crate::run("setValuesToNull", &ds, &json!({"input": "d", "values": values})).unwrap();
            let Output::Table(out) = r.output else { panic!("a table gives a table") };
            column(&out, 0)
        };
        for values in ["9007199254740993", "9007199254740993.0", "9.007199254740993e15"] {
            assert_eq!(left(values), [Value::Float(HELD)], "{values}");
        }
        for values in ["9007199254740992", "9007199254740992.0", "9.007199254740992e15"] {
            assert_eq!(left(values), [Value::Null], "{values}");
        }
    }

    #[test]
    fn a_decimal_or_exponent_spelling_of_a_whole_number_is_not_rounded_to_its_neighbour() {
        const EVEN: i64 = 10_000_000_000_000_000;
        const ODD: i64 = 10_000_000_000_000_001;
        let mut ds = Dataset::new("d", GeometryType::None, vec![Field::new("n", FieldType::Integer)]);
        for n in [EVEN, ODD] {
            ds.push(None, vec![Value::Int(n)]);
        }
        let ds = One(ds, Vec::new());
        let left = |values: Json| {
            let r = crate::run("setValuesToNull", &ds, &json!({"input": "d", "values": values})).unwrap();
            let Output::Table(out) = r.output else { panic!("a table gives a table") };
            column(&out, 0)
        };
        let odd_nulled = [Value::Int(EVEN), Value::Null];
        for values in [
            json!("10000000000000001.0"),
            json!("+1.0000000000000001e16"),
            json!("100000000000000010e-1"),
            json!("-5, 10000000000000001.00"),
            json!(["10000000000000001."]),
            json!(["-5", "1.0000000000000001E+16,-6"]),
            json!(ODD),
            json!([ODD]),
        ] {
            assert_eq!(left(values.clone()), odd_nulled, "{values}");
        }
        // Not whole, though the nearest double is.
        for values in ["10000000000000000.5", "1.00000000000000001e16", "1e-999999999999999999999"] {
            assert_eq!(left(json!(values)), [Value::Int(EVEN), Value::Int(ODD)], "{values}");
        }
        let long = format!("{ODD}.{}", "0".repeat(100_000));
        assert_eq!(left(json!(long)), odd_nulled);
        let long = format!("{}{ODD}e-0", "0".repeat(100_000));
        assert_eq!(left(json!(long)), odd_nulled);
    }

    #[test]
    fn a_number_too_small_for_a_double_matches_no_zero() {
        let mut ds = Dataset::new("d", GeometryType::None, vec![Field::new("x", FieldType::Double)]);
        for x in [0.0, 0.5] {
            ds.push(None, vec![Value::Float(x)]);
        }
        let ds = One(ds, Vec::new());
        let left = |values: &str| {
            let r = crate::run("setValuesToNull", &ds, &json!({"input": "d", "values": values})).unwrap();
            let Output::Table(out) = r.output else { panic!("a table gives a table") };
            column(&out, 0)
        };
        let tiny = format!("-0.{}1", "0".repeat(400));
        for values in ["1e-400", "-1.5E-999999999999999999999", tiny.as_str()] {
            assert_eq!(left(values), [Value::Float(0.0), Value::Float(0.5)], "{values}");
        }
        for values in ["0", "-0.0", "0.000", "0e-400"] {
            assert_eq!(left(values), [Value::Null, Value::Float(0.5)], "{values}");
        }
    }

    #[test]
    fn whole_numbers_are_read_from_text_up_to_the_ends_of_i64() {
        for (text, whole) in [
            ("9223372036854775807.0", Some(i64::MAX)),
            ("9223372036854775808.0", None),
            ("-9223372036854775808e0", Some(i64::MIN)),
            ("-9223372036854775809.0", None),
            ("-99997.000", Some(-99_997)),
            (".5e1", Some(5)),
            ("-0.0", Some(0)),
            ("0e999999999", Some(0)),
            ("1e300", None),
            ("1.5", None),
        ] {
            assert_eq!(Code::parse(text).unwrap().whole, whole, "{text}");
        }
        for text in ["1e999999999", "1e999999999999999999999", "inf"] {
            assert_eq!(Code::parse(text), None, "{text}");
        }
    }

    /// A table output of the input's name would take the input's place in the project.
    #[test]
    fn a_table_is_not_replaced_by_its_own_copy() {
        let e = nulled(json!({"values": -99997, "output": "d"})).unwrap_err();
        assert!(e.contains("'Output Name' is the input table's"), "{e}");
    }

    #[test]
    fn bad_parameters_are_refused() {
        let not_a_number = "Set Values To Null: 'abc' in 'Values' isn't a number";
        for (params, error) in [
            (json!({"values": ""}), "'Values' is required"),
            (json!({"values": " , "}), "'Values' holds no number"),
            (json!({"values": []}), "'Values' holds no number"),
            (json!({"values": "1,abc"}), not_a_number),
            (json!({"values": "1e400"}), "'1e400' in 'Values' isn't a number"),
            (json!({"values": "NaN"}), "'NaN' in 'Values' isn't a number"),
            (json!({"values": true}), "'Values' must be a number or a list of numbers"),
            (json!({"values": {}}), "'Values' must be a number or a list of numbers"),
            (json!({"values": [[1]]}), "'Values' must be a number or a list of numbers"),
            (json!({"values": vec![1; MAX_VALUES + 1]}), "'Values' takes at most 100 numbers"),
            (json!({"values": 1, "fields": "t"}), "Set Values To Null: 't' isn't a numeric field"),
            (json!({"values": 1, "fields": "nope"}), "no field named 'nope'"),
            (json!({"values": 1, "fields": 5}), "Field must be a field name or a list of them"),
        ] {
            let e = nulled(params.clone()).unwrap_err();
            assert!(e.contains(error), "{params}: {e}");
        }
        let text = Dataset::new("d", GeometryType::None, vec![Field::new("t", FieldType::Text)]);
        let e = crate::run("setValuesToNull", &One(text, Vec::new()), &json!({"input": "d", "values": 1})).unwrap_err();
        assert!(e.contains("'d' has no numeric field"), "{e}");
    }

    /// Past the rows looked at together, at their edges, in a layer whose ids don't start at 1.
    #[test]
    fn rows_found_a_piece_at_a_time_are_all_made_null_and_only_they() {
        let n = ROWS_AT_ONCE * 2 + 5;
        let code = |i: usize| i.is_multiple_of(7) || [ROWS_AT_ONCE - 1, ROWS_AT_ONCE, n - 1].contains(&i);
        let mut ds = Dataset::new("d", GeometryType::None, vec![Field::new("n", FieldType::Integer), Field::new("x", FieldType::Double)]);
        for i in 0..=n {
            // Every code in turn, so each is looked for from its own place in the order.
            let v = if i > 0 && code(i - 1) { -1000 - (i as i64 % 100) } else { i as i64 };
            ds.push(None, vec![Value::Int(v), Value::Float(if v < 0 { -0.0 } else { 1.0 })]);
        }
        ds.features.remove_row(0).unwrap();
        let mut values: Vec<i64> = (0..99).map(|i| -1000 - (i * 37) % 100).collect();
        values.push(-1000 - (99 * 37) % 100);
        let r = crate::run("setValuesToNull", &One(ds.clone(), Vec::new()), &json!({"input": "d", "values": values})).unwrap();
        let Output::Table(out) = r.output else { panic!("a table gives a table") };
        assert_eq!(out.features.len(), n);
        for (i, v) in out.features.column(0).enumerate() {
            assert_eq!(v.is_null(), code(i), "row {i}");
        }
        assert!(out.features.iter().map(|f| f.id).eq(1..=n as u64), "ids from 1, as a selection's copy has");
        // 0 finds the -0.0 cells too.
        let r = crate::run("setValuesToNull", &One(ds, Vec::new()), &json!({"input": "d", "fields": "x", "values": 0})).unwrap();
        let Output::Table(out) = r.output else { panic!("a table gives a table") };
        assert!(out.features.column(1).enumerate().all(|(i, v)| v.is_null() == code(i)));
    }

    #[test]
    fn a_layer_keeps_its_geometry_and_heights_and_only_the_selected_rows() {
        let mut ds = Dataset::new("d", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
        for i in 0..3 {
            ds.push(Some(Geometry::Point(Coord::new(10.0 + f64::from(i), 45.0))), vec![Value::Int(-99_997)]);
        }
        let geometry = ds.features.geometry(2).unwrap().into_owned();
        let zm = Zm::new(Some(vec![100.0]), None).unwrap();
        ds.features.set_shape(2, Some(Shape::with_zm(geometry, zm).unwrap()), &mut ZmDrops::default());
        let r = crate::run("setValuesToNull", &One(ds, vec![2]), &json!({"input": "d", "values": -99997})).unwrap();
        assert!(r.losses.is_empty(), "{:?}", r.losses);
        let Output::Layer(out) = r.output else { panic!("a layer gives a layer") };
        assert_eq!(column(&out, 0), [Value::Null]);
        assert_eq!(out.features.row(0).unwrap().zm().as_deref().and_then(Zm::z), Some([100.0].as_slice()));
    }
}
