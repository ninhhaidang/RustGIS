//! A source-wide attribute condition in ordinary MapLibre filters. A marker
//! distinguishes our conjunction from a filter supplied by the style author.

use super::{MAX_DEPTH, is_expression_filter};
use serde_json::{Value, json};

pub const MARK: &str = "rustgis:source-filter";
pub const OPERATORS: [&str; 6] = ["==", "!=", "<", "<=", ">", ">="];

#[derive(Clone, Debug, PartialEq)]
pub struct Condition {
    pub field: String,
    pub operator: &'static str,
    pub value: Value,
}

/// The extra `all` must not push an existing expression past the compiler's limit.
fn fits(v: &Value, depth: usize) -> bool {
    match v {
        Value::Array(a) => depth < MAX_DEPTH && a.iter().all(|v| fits(v, depth + 1)),
        Value::Object(o) => depth < MAX_DEPTH && o.values().all(|v| fits(v, depth + 1)),
        _ => true,
    }
}

fn of(rule: &Value, source: &str) -> bool {
    rule.get("source-layer").and_then(Value::as_str) == Some(source)
}

/// Inspect only a marked clause. Never detach a different predicate after a
/// script edits the filter, or let a new shape bypass a partially edited one.
fn read(rule: &Value) -> Option<Option<Condition>> {
    let mark = match rule.get("metadata") {
        None => None,
        Some(metadata) => metadata.as_object()?.get(MARK),
    };
    let Some(mark) = mark else {
        return fits(rule.get("filter").unwrap_or(&Value::Null), 1).then_some(None);
    };
    let parts = rule.get("filter")?.as_array()?;
    let [all, has, cmp, rest @ ..] = parts.as_slice() else { return None };
    let [op, key, value] = cmp.as_array()?.as_slice() else { return None };
    let [test, field] = has.as_array()?.as_slice() else { return None };
    let operator = OPERATORS.into_iter().find(|&s| op == s)?;
    if all != "all"
        || test != "has"
        || rest.len() > 1
        || !fits(parts.last()?, 1)
        || (!mark.as_bool()? && !rest.is_empty())
        || !matches!(value, Value::String(_) | Value::Bool(_) | Value::Number(_))
    {
        return None;
    }
    let field = field.as_str()?;
    if field.trim().is_empty() || matches!(field, "$type" | "$id") {
        return None;
    }
    let valid = if rest.first().is_none_or(|v| is_expression_filter(v, 0)) {
        matches!(key.as_array()?.as_slice(), [get, name] if get == "get" && name == field)
    } else {
        key == field
    };
    valid.then(|| Some(Condition { field: field.into(), operator, value: value.clone() }))
}

/// `None` when the source has no rules or they cannot be edited together.
/// `Some(None)` means no condition has been added yet.
pub fn current(rules: &[Value], source: &str) -> Option<Option<Condition>> {
    let mut matching = rules.iter().filter(|r| of(r, source));
    let first = read(matching.next()?)?;
    for rule in matching {
        if read(rule)? != first {
            return None;
        }
    }
    Some(first)
}

/// Replace just the editable condition, retaining any geometry, label or zoom
/// predicates. `current` checks all rules before the first one is touched.
pub fn set(rules: &mut [Value], source: &str, condition: Option<&Condition>) -> bool {
    let Some(before) = current(rules, source) else { return false };
    if let Some(c) = condition
        && (c.field.trim().is_empty()
            || matches!(c.field.as_str(), "$type" | "$id")
            || !OPERATORS.contains(&c.operator)
            || !matches!(c.value, Value::String(_) | Value::Bool(_) | Value::Number(_)))
    {
        return false;
    }
    for rule in rules.iter_mut().filter(|r| of(r, source)).filter_map(Value::as_object_mut) {
        if before.is_some() {
            let mut existed = false;
            if let Some(meta) = rule.get_mut("metadata").and_then(Value::as_object_mut) {
                existed = meta.remove(MARK) == Some(Value::Bool(true));
                if meta.is_empty() {
                    rule.remove("metadata");
                }
            }
            let mut filter = rule.remove("filter").unwrap_or_default();
            if existed {
                rule.insert("filter".into(), filter.get_mut(3).map(Value::take).unwrap_or_default());
            }
        }
        if let Some(c) = condition {
            let old = rule.remove("filter");
            // `all` chooses one syntax for every child. Never mix a legacy
            // $type test with an expression-style property lookup or vice versa.
            let key = match old.as_ref() {
                Some(f) if !f.is_null() && !is_expression_filter(f, 0) => json!(c.field),
                _ => json!(["get", c.field]),
            };
            let mut parts = vec![json!("all"), json!(["has", c.field]), json!([c.operator, key, c.value])];
            // A present but null filter and a missing filter draw alike, but
            // Clear should restore the distinction for a script editing the style.
            if let Some(meta) = rule.entry("metadata").or_insert_with(|| json!({})).as_object_mut() {
                meta.insert(MARK.into(), Value::Bool(old.is_some()));
            }
            if let Some(f) = old.filter(|f| !f.is_null()) {
                parts.push(f);
            }
            rule.insert("filter".into(), Value::Array(parts));
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mvt::{GeomKind, Value as Attribute};
    use crate::style::{FeatureCtx, StyleLayer};

    #[test]
    fn matching_features_must_pass_both_the_source_and_the_rule() {
        let mut rules = vec![
            json!({"source-layer":"land","type":"fill","filter":["==","$type","Polygon"]}),
            json!({"source-layer":"land","type":"symbol","filter":["==",["get","class"],"park"],"metadata":{"note":"keep"}}),
            json!({"source-layer":"land","type":"line"}),
            json!({"source-layer":"river","type":"line"}),
        ];
        let original = rules.clone();
        let mut condition = Condition { field: "rank".into(), operator: ">=", value: json!(3) };
        assert!(set(&mut rules, "land", Some(&condition)));
        assert_eq!(current(&rules, "land"), Some(Some(condition.clone())));
        let hits = |rules: &[Value], kind, rank, class: &str| {
            let props = [("rank".into(), Attribute::Number(rank)), ("class".into(), Attribute::String(class.into()))];
            let ctx = FeatureCtx { kind, props: &props, ..FeatureCtx::zoom_only(6.0) };
            rules.iter().map(|r| StyleLayer::parse(r).unwrap().matches(&ctx)).collect::<Vec<_>>()
        };
        assert_eq!(hits(&rules, GeomKind::Polygon, 3.0, "park"), [true, true, true, true]);
        assert_eq!(hits(&rules, GeomKind::Point, 3.0, "forest"), [false, false, true, true]);
        assert_eq!(hits(&rules, GeomKind::Polygon, 2.0, "park"), [false, false, false, true]);
        condition.operator = "!=";
        assert!(set(&mut rules, "land", Some(&condition)));
        assert_eq!(hits(&rules, GeomKind::Polygon, 2.0, "park"), [true, true, true, true]);
        assert!(!StyleLayer::parse(&rules[2]).unwrap().matches(&FeatureCtx::zoom_only(6.0)));
        assert!(set(&mut rules, "land", None));
        assert_eq!(original, rules);
    }

    #[test]
    fn do_not_strip_an_edited_clause_or_deepen_a_filter_past_the_limit() {
        let mut rules = vec![json!({"source-layer":"a"}), json!({"source-layer":"a"})];
        let condition = Condition { field: "name".into(), operator: "==", value: json!("A") };
        assert!(set(&mut rules, "a", Some(&condition)));
        rules[1]["filter"] = json!(["==", "name", "B"]);
        let changed = rules.clone();
        assert!(!set(&mut rules, "a", None));
        assert_eq!(rules, changed);
        let deep = (0..MAX_DEPTH).fold(Value::Bool(true), |v, _| json!(["all", v]));
        let mut rules = vec![json!({"source-layer":"a","filter":deep})];
        assert!(!set(&mut rules, "a", Some(&condition)));
        assert_eq!(rules[0]["filter"], deep);
    }

    #[test]
    fn a_forged_marker_is_refused_and_leaves_the_rule_alone() {
        let (has, cmp, own) = (json!(["has", "a"]), json!(["==", ["get", "a"], 1]), json!(["==", ["get", "b"], 2]));
        for (mark, filter) in [
            (json!(true), Value::Null),
            (json!(true), json!([])),
            (json!(true), json!("all")),
            (json!(true), own.clone()),
            (json!("yes"), json!(["all", has, cmp])),
            (json!(false), json!(["all", has, cmp, own])),
            (json!(true), json!(["any", has, cmp, own])),
            (json!(true), json!(["all", has, cmp, own, own])),
            (json!(true), json!(["all", ["has", "c"], cmp, own])),
            (json!(true), json!(["all", ["has", "$type"], ["==", "$type", "Point"]])),
            (json!(true), json!(["all", has, ["==", "a", 1], own])),
            (json!(true), json!(["all", has, ["==", ["get", "a"], ["get", "b"]], own])),
        ] {
            let mut rules = vec![json!({"source-layer":"s","filter":filter,"metadata":{MARK:mark}})];
            let before = rules.clone();
            let condition = Condition { field: "a".into(), operator: "==", value: json!(3) };
            assert!(!set(&mut rules, "s", Some(&condition)) && !set(&mut rules, "s", None), "{before:?}");
            assert_eq!(rules, before);
        }
    }
}
