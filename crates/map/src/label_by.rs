//! A label class's text, size, colour and angle per feature by expressions
//! ([`crate::LabelClass::by`]), in the language of [`rustgis_data::query`]: a text such as
//! `"name" || ' (' || round("pop" / 1e6, 1) || ' M)'`, a size by `scale_linear(…)`, a colour by
//! `CASE WHEN … END`. Stored as text and compiled against the layer's fields once per drawing
//! ([`LabelExprs::new`]), as [`crate::symbol_by`] is for symbols.

use crate::Rgba;
use crate::symbology::LABEL_SIZE;
use rustgis_data::query::{self, Env, Expr};
use rustgis_data::{Dataset, Value};
use serde::{Deserialize, Serialize};

/// The most characters of a label's text by expression kept.
pub const MAX_LABEL_TEXT: usize = 1000;

/// Expressions setting a label class's labels per feature; none set: its field, size, colour and
/// placement's angle alone.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LabelBy {
    /// The label's text, in place of the class's field: a feature it gives null for isn't labelled.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_text")]
    pub text: Option<String>,
    /// The text's size in points (within [`LABEL_SIZE`]).
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_text")]
    pub size: Option<String>,
    /// The text's colour: `'#rrggbb'`, a CSS colour or `'r,g,b[,a]'`.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_text")]
    pub color: Option<String>,
    /// A point's or polygon's label turned by this angle in degrees clockwise about its centre,
    /// kept upright: one past 90° reads from its other end (labels placed along lines keep the
    /// line's).
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_text")]
    pub angle: Option<String>,
}

impl LabelBy {
    pub fn is_empty(&self) -> bool {
        self.text.is_none() && self.size.is_none() && self.color.is_none() && self.angle.is_none()
    }
}

/// Reads one expression leniently: text up to [`query::MAX_LEN`], blank or anything else none.
pub(crate) fn de_text<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(match serde_json::Value::deserialize(d)? {
        serde_json::Value::String(s) if !s.trim().is_empty() && !over_bound(&s) => Some(s),
        _ => None,
    })
}

/// Whether an expression is longer than a label class reads ([`query::MAX_LEN`] characters), so
/// it is read as none: the reader and the audit that says what it dropped share this rule.
pub fn over_bound(expression: &str) -> bool {
    expression.chars().count() > query::MAX_LEN
}

/// Reads a class's expressions leniently: a crafted file's that aren't are none, and the rest of
/// the class still reads.
pub fn de_label_by<'de, D: serde::Deserializer<'de>>(d: D) -> Result<LabelBy, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value(v).unwrap_or_default())
}

/// A class's expressions compiled against a layer's fields for one drawing.
#[derive(Clone, Debug)]
pub struct LabelExprs {
    text: Option<Expr>,
    size: Option<Expr>,
    color: Option<Expr>,
    angle: Option<Expr>,
    env: Env,
}

impl LabelExprs {
    /// None where nothing parses against the dataset (an expression naming a field since removed
    /// labels as if it weren't set). `map_scale`: the scale (1:N) the map is drawn at, if any.
    pub fn new(by: &LabelBy, ds: &Dataset, map_scale: Option<f64>) -> Option<LabelExprs> {
        Self::with_env(by, ds, Env::default().at_scale(map_scale))
    }

    /// Compiles label properties for the drawing scale and page.
    pub fn with_env(by: &LabelBy, ds: &Dataset, env: Env) -> Option<Self> {
        if by.is_empty() {
            return None;
        }
        let one = |t: &Option<String>| t.as_deref().and_then(|t| query::parse_fields(t, ds).ok());
        let e = LabelExprs { text: one(&by.text), size: one(&by.size), color: one(&by.color), angle: one(&by.angle), env };
        (e.text.is_some() || e.size.is_some() || e.color.is_some() || e.angle.is_some()).then_some(e)
    }

    /// Whether the text comes from the expression, not the class's field.
    pub fn has_text(&self) -> bool {
        self.text.is_some()
    }

    fn number(&self, e: &Option<Expr>, ds: &Dataset, row: usize) -> Option<f64> {
        query::value(e.as_ref()?, ds, row, &self.env).as_f64().filter(|v| v.is_finite())
    }

    /// The row's text: `None` without a text expression, `Some(None)` where it gives null or
    /// nothing but blanks (no label).
    pub fn text(&self, ds: &Dataset, row: usize) -> Option<Option<String>> {
        self.text_cut(ds, row).map(|t| t.map(|(t, _)| t))
    }

    /// [`LabelExprs::text`], and whether it was cut to [`MAX_LABEL_TEXT`] characters.
    pub fn text_cut(&self, ds: &Dataset, row: usize) -> Option<Option<(String, bool)>> {
        let e = self.text.as_ref()?;
        let v = query::value(e, ds, row, &self.env);
        if v.is_null() {
            return Some(None);
        }
        let mut t = v.to_string();
        let cut = t.char_indices().nth(MAX_LABEL_TEXT).map(|(at, _)| at);
        if let Some(at) = cut {
            t.truncate(at);
        }
        Some(Some((t, cut.is_some())).filter(|(t, _)| !t.trim().is_empty()))
    }

    /// The row's size in points, none where the expression gives no number.
    pub fn size(&self, ds: &Dataset, row: usize) -> Option<f32> {
        self.number(&self.size, ds, row).map(|v| v.clamp(*LABEL_SIZE.start(), *LABEL_SIZE.end()) as f32)
    }

    /// The row's colour, none where the expression gives no colour.
    pub fn color(&self, ds: &Dataset, row: usize) -> Option<Rgba> {
        match query::value(self.color.as_ref()?, ds, row, &self.env) {
            Value::Text(t) => rustgis_data::color::parse_value(&t).map(Rgba),
            _ => None,
        }
    }

    /// The row's angle in degrees clockwise (0 to 360), none where the expression gives no number.
    pub fn angle(&self, ds: &Dataset, row: usize) -> Option<f32> {
        self.number(&self.angle, ds, row).map(|v| v.rem_euclid(360.0) as f32)
    }
}

/// A class's priority ([`crate::LabelClass::priority`], #4826) compiled against a layer's fields for
/// one drawing.
#[derive(Clone, Debug)]
pub struct LabelRank {
    by: Expr,
    reversed: bool,
    env: Env,
}

impl LabelRank {
    /// None for a class with no priority, or one that doesn't read on the dataset (a field since
    /// removed): its labels are ordered as without it.
    pub fn with_env(class: &crate::LabelClass, ds: &Dataset, env: Env) -> Option<Self> {
        let by = query::parse_fields(class.priority.as_deref()?, ds).ok()?;
        Some(LabelRank { by, reversed: class.priority_reversed, env })
    }

    /// The row's rank: the greater is placed first. [`Rank::NONE`] where the priority gives no
    /// number, reversed or not.
    pub fn of(&self, ds: &Dataset, row: usize) -> Rank {
        let v = query::value(&self.by, ds, row, &self.env);
        let Some(number) = v.as_f64().filter(|v| v.is_finite()) else { return Rank::NONE };
        let Rank(number, whole) = if let Value::Int(whole) = v { Rank(number, whole) } else { number.into() };
        // (`+ 0.0`: 0 and -0 are one rank.)
        if self.reversed { Rank(-number + 0.0, !whole) } else { Rank(number, whole) }
    }
}

/// A label's rank in its class: the number its priority gives, and that number whole, which tells
/// apart integers past 2^53 that are one `f64`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rank(f64, i64);

impl Rank {
    /// The rank of a label without one: below any number's.
    pub const NONE: Rank = Rank(f64::NEG_INFINITY, 0);

    pub fn total_cmp(&self, other: &Rank) -> std::cmp::Ordering {
        self.0.total_cmp(&other.0).then(self.1.cmp(&other.1))
    }
}

impl From<f64> for Rank {
    fn from(v: f64) -> Rank {
        Rank(v + 0.0, v as i64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_data::{Field, FieldType, Geometry, GeometryType};
    use rustgis_geom::Coord;

    fn places() -> Dataset {
        let fields = vec![Field::new("name", FieldType::Text), Field::new("pop", FieldType::Double), Field::new("deg", FieldType::Double)];
        let mut ds = Dataset::new("p", GeometryType::Point, fields);
        for (name, pop, deg) in [(Value::Text("Bern".into()), 1.4e5, 30.0), (Value::Null, 2e7, -90.0)] {
            ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![name, Value::Float(pop), Value::Float(deg)]);
        }
        ds
    }

    #[test]
    fn expressions_give_each_labels_text_size_colour_and_angle() {
        let ds = places();
        let by = LabelBy {
            text: Some(r#""name" || ' (' || round("pop" / 1e6, 1) || ' M)'"#.into()),
            size: Some("scale_linear(pop, 0, 2e7, 8, 20)".into()),
            color: Some("if(pop > 1e6, '#ff0000', 'nocolour')".into()),
            angle: Some("deg".into()),
        };
        let e = LabelExprs::new(&by, &ds, None).unwrap();
        assert!(e.has_text());
        assert_eq!(e.text(&ds, 0), Some(Some("Bern (0.1 M)".into())));
        // A null name joins to null: no label.
        assert_eq!(e.text(&ds, 1), Some(None));
        assert_eq!(e.size(&ds, 1), Some(20.0));
        assert_eq!((e.color(&ds, 0), e.color(&ds, 1)), (None, Some(Rgba([255, 0, 0, 255]))));
        assert_eq!((e.angle(&ds, 0), e.angle(&ds, 1)), (Some(30.0), Some(270.0)));
        // Sizes are kept to the label sizes; a long text is cut.
        let big = LabelBy { size: Some("1e9".into()), text: Some("concat(name, name)".into()), ..Default::default() };
        let e = LabelExprs::new(&big, &ds, None).unwrap();
        assert_eq!(e.size(&ds, 0), Some(*LABEL_SIZE.end() as f32));
        let long = LabelBy { text: Some(format!("'{}'", "x".repeat(5000))), ..Default::default() };
        let e = LabelExprs::new(&long, &ds, None).unwrap();
        assert_eq!(e.text(&ds, 0).flatten().map(|t| t.chars().count()), Some(MAX_LABEL_TEXT));
    }

    #[test]
    fn what_no_longer_parses_labels_as_unset() {
        let ds = places();
        assert!(LabelExprs::new(&LabelBy::default(), &ds, None).is_none());
        let gone = LabelBy { text: Some("gone || 'x'".into()), size: Some("(".into()), ..Default::default() };
        assert!(LabelExprs::new(&gone, &ds, None).is_none());
        // A size alone leaves the text to the field.
        let e = LabelExprs::new(&LabelBy { size: Some("@map_scale / 1000".into()), ..Default::default() }, &ds, Some(12_000.0)).unwrap();
        assert!(!e.has_text() && e.text(&ds, 0).is_none());
        assert_eq!(e.size(&ds, 0), Some(12.0));
    }

    #[test]
    fn kept_in_a_project_and_read_leniently() {
        let by = LabelBy { text: Some("upper(name)".into()), angle: Some("45".into()), ..Default::default() };
        let v = serde_json::to_value(&by).unwrap();
        assert_eq!(v, serde_json::json!({"text": "upper(name)", "angle": "45"}));
        let back: LabelBy = serde_json::from_value(v).unwrap();
        assert_eq!(back, by);
        #[derive(Deserialize)]
        struct Holder {
            #[serde(default, deserialize_with = "de_label_by")]
            by: LabelBy,
        }
        for junk in [serde_json::json!(5), serde_json::json!("text"), serde_json::json!({"text": 3, "size": ["x"]})] {
            let h: Holder = serde_json::from_value(serde_json::json!({ "by": junk })).unwrap();
            assert!(h.by.is_empty(), "{junk}");
        }
        let h: Holder = serde_json::from_value(serde_json::json!({"by": {"text": "", "color": "'red'", "angle": 4}})).unwrap();
        assert_eq!(h.by, LabelBy { color: Some("'red'".into()), ..Default::default() });
    }

    /// A priority (#4826) ranks the higher number first, or the lower reversed; a null, text that is
    /// no number and an infinite value rank after every number either way, and 0 and -0 alike.
    #[test]
    fn a_priority_ranks_rows_and_those_without_a_number_last() {
        let mut ds = Dataset::new("p", GeometryType::Point, vec![Field::new("rank", FieldType::Text)]);
        for v in [
            Value::Int(3),
            Value::Float(-1e300),
            Value::Null,
            Value::Text("big".into()),
            Value::Text(" 12 ".into()),
            Value::Float(f64::INFINITY),
        ] {
            ds.push(None, vec![v]);
        }
        let mut class = crate::LabelClass::default_for(&ds);
        let rank = |class: &crate::LabelClass| LabelRank::with_env(class, &ds, Env::default());
        assert!(rank(&class).is_none(), "no priority");
        class.priority = Some("\"gone\"".into());
        assert!(rank(&class).is_none(), "a field the layer hasn't");
        let order = |class: &crate::LabelClass| {
            let r = rank(class).unwrap();
            let mut rows: Vec<usize> = (0..ds.features.len()).collect();
            rows.sort_by(|a, b| r.of(&ds, *b).total_cmp(&r.of(&ds, *a)));
            rows
        };
        class.priority = Some("\"rank\"".into());
        assert_eq!(order(&class), [4, 0, 1, 2, 3, 5]);
        class.priority_reversed = true;
        assert_eq!(order(&class), [1, 0, 4, 2, 3, 5]);
        // 0 and -0 are one rank; whole numbers past 2^53 are two.
        for reversed in [true, false] {
            class.priority_reversed = reversed;
            let mut of = |priority: &str| {
                class.priority = Some(priority.into());
                rank(&class).unwrap().of(&ds, 0)
            };
            assert!(of("0").total_cmp(&of("0 * -1.5")).is_eq());
            // True and false rank as 1 and 0, so a clause can be a priority.
            assert!(of("1 = 1").total_cmp(&of("1")).is_eq() && of("1 = 2").total_cmp(&of("0")).is_eq());
            let (more, less) = (of("9007199254740993"), of("9007199254740992"));
            assert_eq!(more.total_cmp(&less).is_lt(), reversed, "{more:?} {less:?}");
        }
    }

    /// The bound counts characters, as the parser's does: 4,000 CJK characters (12,000 bytes)
    /// read back; one past the bound in characters is still none.
    #[test]
    fn the_length_bound_counts_characters_not_bytes() {
        let cjk = format!("'{}'", "地".repeat(4000));
        assert!(cjk.len() > query::MAX_LEN);
        let by = LabelBy { text: Some(cjk), ..Default::default() };
        let back: LabelBy = serde_json::from_value(serde_json::to_value(&by).unwrap()).unwrap();
        assert_eq!(back, by);
        let over: LabelBy = serde_json::from_value(serde_json::json!({"text": "地".repeat(query::MAX_LEN + 1), "angle": "45"})).unwrap();
        assert_eq!(over, LabelBy { angle: Some("45".into()), ..Default::default() });
    }
}
