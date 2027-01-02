//! Count label-setting and diagram losses, and reference scales left out, while skipping feature
//! data and retaining no moved-label arrays or diagrams.

use std::fmt;

use serde::Deserialize;
use serde::de::{IgnoredAny, MapAccess, SeqAccess, Visitor};

use crate::Project;
use crate::notice_text::NoticeText;
use crate::project::{ReadNotice, ReadPart};
use rustgis_data::loss::LossCode;

#[derive(Default)]
struct MoveCount(usize);

impl<'de> Deserialize<'de> for MoveCount {
    /// Counts raw records without retaining their values, including damaged non-array settings.
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Count;
        impl<'de> serde::de::Visitor<'de> for Count {
            type Value = MoveCount;
            /// Describes the optional project setting consumed by this visitor.
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("moved-label settings")
            }
            /// Counts entries using IgnoredAny so even an oversized list has bounded memory.
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut count = 0usize;
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {
                    count = count.saturating_add(1);
                }
                Ok(MoveCount(count))
            }
            /// Skips a damaged object and counts its discarded setting once.
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                while map.next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?.is_some() {}
                Ok(MoveCount(1))
            }
            /// A boolean is one discarded move setting.
            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(MoveCount(1))
            }
            /// A signed number is one discarded move setting.
            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(MoveCount(1))
            }
            /// An unsigned number is one discarded move setting.
            fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(MoveCount(1))
            }
            /// A fractional number is one discarded move setting.
            fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(MoveCount(1))
            }
            /// Text is one discarded move setting.
            fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Self::Value, E> {
                Ok(MoveCount(1))
            }
            /// Null expresses no moved-label records and causes no loss notice.
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(MoveCount(0))
            }
        }
        d.deserialize_any(Count)
    }
}

/// The expressions a label class sets by feature (text, size, color, angle): a positional list
/// holds this many, and one longer doesn't read as a class at all.
const LABEL_BY_LEN: usize = 4;

/// Counts what the reader drops from a label class's `by` expressions without keeping their
/// text: the project's own bytes already hold it once, and a second tree is not needed.
#[derive(Default)]
struct LongExpressions {
    /// Expressions past the reader's length bound.
    long: usize,
    /// Expressions within the bound that go with a positional list of more than four entries,
    /// which doesn't read as a class at all (#4053).
    listed: usize,
}

impl<'de> Deserialize<'de> for LongExpressions {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(ExpressionMap)
    }
}

struct ExpressionMap;

impl<'de> Visitor<'de> for ExpressionMap {
    type Value = LongExpressions;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("label expressions by feature")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        // The reader takes `by` through `serde_json::Value`, which keeps the last value for a
        // repeated key: keep the latest result too, so a duplicated expression is counted once.
        let mut latest = [false; LABEL_BY_LEN];
        while let Some(key) = map.next_key::<String>()? {
            let slot = match key.as_str() {
                "text" => Some(0),
                "size" => Some(1),
                "color" => Some(2),
                "angle" => Some(3),
                _ => None,
            };
            if let Some(slot) = slot {
                latest[slot] = map.next_value::<LongExpression>()?.over;
            } else {
                let _: IgnoredAny = map.next_value()?;
            }
        }
        Ok(LongExpressions { long: latest.into_iter().filter(|over| *over).count(), listed: 0 })
    }

    fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
        Ok(LongExpressions::default())
    }
    fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
        Ok(LongExpressions::default())
    }
    fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self::Value, E> {
        Ok(LongExpressions::default())
    }
    fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> {
        Ok(LongExpressions::default())
    }
    fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Self::Value, E> {
        Ok(LongExpressions::default())
    }
    fn visit_borrowed_str<E: serde::de::Error>(self, _: &'de str) -> Result<Self::Value, E> {
        Ok(LongExpressions::default())
    }
    fn visit_string<E: serde::de::Error>(self, _: String) -> Result<Self::Value, E> {
        Ok(LongExpressions::default())
    }
    fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
        Ok(LongExpressions::default())
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        // Serde also reads `LabelBy` from a positional array (text, size, color, angle). More than
        // four elements don't read as a class at all, and the reader drops every expression in
        // it: each over-long one is counted here as `long`, each other expression in a list that
        // long as `listed`, and the rest are consumed so the project still parses.
        let mut latest = [false; LABEL_BY_LEN];
        let mut n = 0usize;
        let mut extra = 0usize;
        let mut usable = 0usize;
        while let Some(value) = seq.next_element::<LongExpression>()? {
            if let Some(slot) = latest.get_mut(n) {
                *slot = value.over;
            } else if value.over {
                extra = extra.saturating_add(1);
            }
            if value.usable {
                usable = usable.saturating_add(1);
            }
            n = n.saturating_add(1);
        }
        Ok(LongExpressions {
            long: latest.into_iter().filter(|over| *over).count().saturating_add(extra),
            listed: if n > LABEL_BY_LEN { usable } else { 0 },
        })
    }
}

/// What one `by` value is: a non-blank expression past the reader's length bound (`over`), or a
/// non-blank one within it (`usable`); anything else is neither.
#[derive(Default)]
struct LongExpression {
    over: bool,
    usable: bool,
}

impl<'de> Deserialize<'de> for LongExpression {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(ExpressionValue)
    }
}

struct ExpressionValue;

impl<'de> Visitor<'de> for ExpressionValue {
    type Value = LongExpression;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a label expression")
    }

    fn visit_str<E: serde::de::Error>(self, s: &str) -> Result<Self::Value, E> {
        let named = !s.trim().is_empty();
        let over = named && rustgis_map::label_by::over_bound(s);
        Ok(LongExpression { over, usable: named && !over })
    }
    fn visit_borrowed_str<E: serde::de::Error>(self, s: &'de str) -> Result<Self::Value, E> {
        self.visit_str(s)
    }
    fn visit_string<E: serde::de::Error>(self, s: String) -> Result<Self::Value, E> {
        self.visit_str(&s)
    }
    fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
        Ok(LongExpression::default())
    }
    fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
        Ok(LongExpression::default())
    }
    fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self::Value, E> {
        Ok(LongExpression::default())
    }
    fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> {
        Ok(LongExpression::default())
    }
    fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
        Ok(LongExpression::default())
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(LongExpression::default())
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
        Ok(LongExpression::default())
    }
}

/// A label class as written: an object, read as [`Class`], or a positional list, of which only
/// its name (first) is read and which is counted as `listed`, its settings not checked (said with
/// a count). The reader takes a list in `LabelClass`'s own field order (name, visible, where,
/// field, size, ...), which isn't [`Class`]'s: read by [`Class`]'s it would say settings that
/// aren't there, and read by its own the audit would follow every change to it. RustGIS writes
/// classes as objects.
#[derive(Default)]
struct ClassEntry {
    class: Class,
    listed: bool,
}

impl std::ops::Deref for ClassEntry {
    type Target = Class;
    fn deref(&self) -> &Class {
        &self.class
    }
}

impl<'de> Deserialize<'de> for ClassEntry {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Entry;
        impl<'de> Visitor<'de> for Entry {
            type Value = ClassEntry;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a label class")
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                Class::deserialize(serde::de::value::MapAccessDeserializer::new(map)).map(|class| ClassEntry { class, listed: false })
            }
            /// Its name, the first entry; the rest consumed without being kept.
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let name = seq.next_element::<serde_json::Value>()?;
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(ClassEntry { class: Class { name, ..Class::default() }, listed: true })
            }
        }
        d.deserialize_any(Entry)
    }
}

#[derive(Default, Deserialize)]
struct Class {
    /// The class's name as written (a missing one is "Default", as the reader takes it).
    #[serde(default)]
    name: Option<serde_json::Value>,
    /// The class's expressions by feature, as written, to count those a reader drops for length.
    #[serde(default)]
    by: LongExpressions,
    #[serde(default)]
    moved: MoveCount,
    #[serde(default)]
    callout: Option<serde_json::Value>,
    #[serde(default)]
    callout_from: Option<serde_json::Value>,
    #[serde(default)]
    square_to: Option<serde_json::Value>,
    #[serde(default)]
    guide: Option<serde_json::Value>,
    #[serde(default)]
    line_offset: Option<serde_json::Value>,
    #[serde(default)]
    overrun: Option<serde_json::Value>,
    #[serde(default)]
    show_all: Option<serde_json::Value>,
    #[serde(default)]
    slide: Option<serde_json::Value>,
    #[serde(default)]
    weight: Option<serde_json::Value>,
    #[serde(default)]
    clearance: Option<serde_json::Value>,
    #[serde(default)]
    remove_duplicates: Option<serde_json::Value>,
    #[serde(default)]
    stretch: Option<serde_json::Value>,
    #[serde(default)]
    stack: Option<serde_json::Value>,
    #[serde(default)]
    min_size: Option<serde_json::Value>,
    #[serde(default)]
    repel: Option<serde_json::Value>,
    #[serde(default)]
    priority: Option<serde_json::Value>,
    #[serde(default)]
    priority_reversed: Option<serde_json::Value>,
    #[serde(default)]
    line_style: Option<serde_json::Value>,
    #[serde(default)]
    callout_dot: Option<serde_json::Value>,
}

#[derive(Default, Deserialize)]
struct Labels {
    /// The Default class's name as written.
    #[serde(default)]
    name: Option<serde_json::Value>,
    /// The Default class's expressions by feature, as written.
    #[serde(default)]
    by: LongExpressions,
    #[serde(default)]
    moved: MoveCount,
    #[serde(default)]
    callout: Option<serde_json::Value>,
    #[serde(default)]
    callout_from: Option<serde_json::Value>,
    #[serde(default)]
    line_offset: Option<serde_json::Value>,
    #[serde(default)]
    overrun: Option<serde_json::Value>,
    #[serde(default)]
    show_all: Option<serde_json::Value>,
    #[serde(default)]
    slide: Option<serde_json::Value>,
    #[serde(default)]
    weight: Option<serde_json::Value>,
    #[serde(default)]
    clearance: Option<serde_json::Value>,
    #[serde(default)]
    remove_duplicates: Option<serde_json::Value>,
    #[serde(default)]
    square_to: Option<serde_json::Value>,
    #[serde(default)]
    guide: Option<serde_json::Value>,
    #[serde(default)]
    stretch: Option<serde_json::Value>,
    #[serde(default)]
    obstacle_weight: Option<serde_json::Value>,
    #[serde(default)]
    stack: Option<serde_json::Value>,
    #[serde(default)]
    min_size: Option<serde_json::Value>,
    #[serde(default)]
    repel: Option<serde_json::Value>,
    #[serde(default)]
    priority: Option<serde_json::Value>,
    #[serde(default)]
    priority_reversed: Option<serde_json::Value>,
    #[serde(default)]
    line_style: Option<serde_json::Value>,
    #[serde(default)]
    callout_dot: Option<serde_json::Value>,
    #[serde(default)]
    classes: Vec<ClassEntry>,
}

#[derive(Deserialize)]
struct Layer {
    #[serde(default)]
    id: Option<serde_json::Value>,
    #[serde(default)]
    name: String,
    #[serde(default)]
    labels: Labels,
    #[serde(default)]
    reference_scale: Option<serde_json::Value>,
    #[serde(default)]
    diagram: rustgis_map::diagram::DiagramAudit,
}

#[derive(Default, Deserialize)]
struct Map {
    #[serde(default)]
    layers: Vec<Layer>,
}

#[derive(Deserialize)]
struct Offline {
    data: Map,
}

#[derive(Deserialize)]
pub(super) struct File {
    maps: Vec<Map>,
    #[serde(default)]
    offline_areas: Vec<Offline>,
    #[serde(default)]
    styles: Vec<Layer>,
}

/// Zero, false and null explicitly disable callouts; other lengths must fit the supported range.
fn adjusted_callout(value: Option<&serde_json::Value>) -> bool {
    value.is_some_and(|v| {
        !v.is_null()
            && v.as_bool() != Some(false)
            && v.as_f64().is_none_or(|n| n != 0.0 && !rustgis_map::symbology::CALLOUT_REACH.contains(&n))
    })
}

/// A callout line's two fields (#4558) that don't read: not two names. Dropped, so its labels draw
/// no line; null is none.
fn dropped_callout_from(value: Option<&serde_json::Value>) -> bool {
    value.is_some_and(|v| {
        !v.is_null() && !v.as_array().is_some_and(|a| a.len() == 2 && a.iter().all(|n| n.as_str().is_some_and(|n| !n.trim().is_empty())))
    })
}

/// A distance from the line (#1187) that isn't a number (read as on the line) or is out of its
/// range (held to it); null is on the line.
fn adjusted_line_offset(value: Option<&serde_json::Value>) -> bool {
    value.is_some_and(|v| !v.is_null() && v.as_f64().is_none_or(|n| !rustgis_map::symbology::LABEL_OFFSET.contains(&n)))
}

/// An overrun that isn't a number (read as unset) or is out of its range (held to it); null is
/// unset.
fn adjusted_overrun(value: Option<&serde_json::Value>) -> bool {
    value.is_some_and(|v| !v.is_null() && v.as_f64().is_none_or(|n| !rustgis_map::symbology::LABEL_OVERRUN.contains(&n)))
}

/// A label weight (#2803) that isn't a whole number from 0 to 10 (held to it and rounded, or 5
/// when it isn't a number); null is 5.
fn adjusted_weight(value: Option<&serde_json::Value>) -> bool {
    value.is_some_and(|v| !v.is_null() && v.as_f64().is_none_or(|n| n.fract() != 0.0 || !rustgis_map::symbology::LABEL_WEIGHT.contains(&n)))
}

/// A label clearance (#2828) that isn't a number from 0 to 100 (held to it, or 2 when it isn't a
/// number); null is 2.
fn adjusted_clearance(value: Option<&serde_json::Value>) -> bool {
    value.is_some_and(|v| !v.is_null() && v.as_f64().is_none_or(|n| !rustgis_map::symbology::LABEL_CLEARANCE.contains(&n)))
}

/// A distance to remove duplicate labels within (#2847) that isn't a number from 1 to 2000 (held to
/// it, or off when it isn't a number); null and false are off, as the command has them.
fn adjusted_duplicates(value: Option<&serde_json::Value>) -> bool {
    value.is_some_and(|v| {
        !matches!(v, serde_json::Value::Null | serde_json::Value::Bool(false))
            && v.as_f64().is_none_or(|n| !rustgis_map::symbology::LABEL_DUPLICATES.contains(&n))
    })
}

/// A smallest label size (#3898) that isn't a number from 4 to 72 (held to it, or off when it isn't
/// a number); null is off.
fn adjusted_min_size(value: Option<&serde_json::Value>) -> bool {
    value.is_some_and(|v| !v.is_null() && v.as_f64().is_none_or(|n| !rustgis_map::symbology::LABEL_SIZE.contains(&n)))
}

/// How many of a repel's (#4528) settings don't read: one for a repel that isn't settings (read as
/// off), or each of its settings that doesn't read (left at its default, as
/// [`rustgis_map::LabelRepel::read`] has it); null is off.
fn unread_repel(value: Option<&serde_json::Value>) -> usize {
    match value {
        None | Some(serde_json::Value::Null) => 0,
        Some(serde_json::Value::Object(o)) => rustgis_map::LabelRepel::read(o).1,
        Some(_) => 1,
    }
}

/// How many of the settings of a class's callout lines (#4825) don't read: a style that isn't one
/// (read as simple) and a dot that isn't true or false, or with no fields (`from`) for its line to
/// start at (read as none; for fields that don't read it goes with the line, said as that).
fn unread_line(style: Option<&serde_json::Value>, dot: Option<&serde_json::Value>, from: Option<&serde_json::Value>) -> usize {
    let unknown =
        |v: &serde_json::Value| !v.is_null() && serde_json::from_value::<rustgis_map::symbology::CalloutStyle>(v.clone()).is_err();
    let alone = dot.and_then(serde_json::Value::as_bool) == Some(true) && from.is_none_or(serde_json::Value::is_null);
    usize::from(style.is_some_and(unknown)) + usize::from(damaged_flag(dot) || alone)
}

/// How many of a class's priority settings (#4826) don't read: an expression that isn't text (read
/// as none; one too long is counted with the expressions) and an order that isn't true or false.
fn unread_priority(by: Option<&serde_json::Value>, reversed: Option<&serde_json::Value>) -> usize {
    usize::from(by.is_some_and(|v| !v.is_null() && !v.is_string())) + usize::from(damaged_flag(reversed))
}

/// Whether a class's priority is longer than the reader takes.
fn long_priority(by: Option<&serde_json::Value>) -> bool {
    by.and_then(serde_json::Value::as_str).is_some_and(|t| !t.trim().is_empty() && rustgis_map::label_by::over_bound(t))
}

/// How much of its line a fitted label is spread over (#2265) that isn't a number (read as the
/// default) or is out of its range (held to it); null is the default.
fn adjusted_stretch(value: Option<&serde_json::Value>) -> bool {
    value.is_some_and(|v| {
        !v.is_null() && v.as_f64().is_none_or(|n| !n.is_finite() || !rustgis_map::symbology::LABEL_STRETCH.contains(&(n as f32)))
    })
}

/// A perpendicular label's line (#2263) that doesn't read or names no layer (dropped: labelled as
/// auto), or whose distance or side isn't one (held to its range, or away); null is none.
fn adjusted_square_to(value: Option<&serde_json::Value>) -> bool {
    value.is_some_and(|v| {
        !v.is_null()
            && (v.get("layer").and_then(serde_json::Value::as_str).is_none_or(|n| n.trim().is_empty())
                || v.get("within").is_some_and(|w| w.as_f64().is_none_or(|n| !rustgis_map::symbology::SQUARE_WITHIN.contains(&n)))
                || v.get("side").is_some_and(|s| serde_json::from_value::<rustgis_map::SquareSide>(s.clone()).is_err()))
    })
}

/// A label guide (#2262) that doesn't read, names no layer or gives a field that isn't a name:
/// dropped, its labels placed as without one; null is none.
fn dropped_guide(value: Option<&serde_json::Value>) -> bool {
    value.is_some_and(|v| {
        !v.is_null()
            && (v.get("layer").and_then(serde_json::Value::as_str).is_none_or(|n| n.trim().is_empty())
                || v.get("field").is_some_and(|f| !f.is_null() && !f.is_string()))
    })
}

/// Whether a "Show all labels" setting is something other than true or false (null is none).
fn damaged_flag(value: Option<&serde_json::Value>) -> bool {
    value.is_some_and(|v| !v.is_boolean() && !v.is_null())
}

/// What reading a layer's label classes drops or cuts (see `From<LabelingFile> for Labeling`).
#[derive(Default)]
struct ClassLosses {
    /// Class names longer than [`rustgis_map::symbology::MAX_LABEL_CLASS_NAME`], cut to it.
    cut: usize,
    /// Classes past [`rustgis_map::symbology::MAX_LABEL_CLASSES`], dropped.
    excess: usize,
    /// Classes with no name, or the name of an earlier class or of Default, dropped.
    unnamed_or_repeated: usize,
    /// Expressions past the reader's length bound in the classes kept.
    expressions: usize,
    /// Expressions in the classes kept whose positional list holds more than four entries.
    listed: usize,
}

impl ClassLosses {
    /// Replays the reader's class rules on one layer's raw labels and adds what they drop or cut,
    /// returning which kept classes were written as lists (empty when none were).
    fn add(&mut self, labels: &Labels) -> Vec<bool> {
        use rustgis_map::symbology::{DEFAULT_LABEL_CLASS, MAX_LABEL_CLASS_NAME, MAX_LABEL_CLASSES, label_class_name};
        let raw_name = |n: &Option<serde_json::Value>| match n {
            None => DEFAULT_LABEL_CLASS.to_string(),
            Some(v) => v.as_str().unwrap_or_default().to_string(),
        };
        let mut cut = |raw: &str| {
            if raw.trim().chars().count() > MAX_LABEL_CLASS_NAME {
                self.cut = self.cut.saturating_add(1);
            }
        };
        let raw_default = raw_name(&labels.name);
        cut(&raw_default);
        let mut default = label_class_name(&raw_default);
        if default.is_empty() {
            default = DEFAULT_LABEL_CLASS.into();
        }
        self.expressions = self.expressions.saturating_add(labels.by.long + usize::from(long_priority(labels.priority.as_ref())));
        self.listed = self.listed.saturating_add(labels.by.listed);
        let mut kept: Vec<String> = Vec::new();
        let mut listed = Vec::new();
        for class in &labels.classes {
            if kept.len() >= MAX_LABEL_CLASSES {
                self.excess = self.excess.saturating_add(1);
                continue;
            }
            let raw = raw_name(&class.name);
            cut(&raw);
            let name = label_class_name(&raw);
            let same = |n: &str| n.eq_ignore_ascii_case(&name);
            if name.is_empty() || same(&default) || kept.iter().any(|o| same(o)) {
                self.unnamed_or_repeated = self.unnamed_or_repeated.saturating_add(1);
            } else {
                self.expressions = self.expressions.saturating_add(class.by.long + usize::from(long_priority(class.priority.as_ref())));
                self.listed = self.listed.saturating_add(class.by.listed);
                kept.push(name);
                if class.listed {
                    listed.resize(kept.len(), false);
                    if let Some(slot) = listed.last_mut() {
                        *slot = true;
                    }
                }
            }
        }
        listed
    }
}

/// The raw and retained feature layers Import Styles takes, matched by id (and by name when a
/// hand-written file has none): normalization may reorder layers and names need not be unique.
fn pairs_for_styles<'a>(raw: &'a [Layer], retained: &'a [rustgis_map::Layer]) -> Vec<(&'a Layer, &'a rustgis_map::Layer)> {
    let mut used = vec![false; raw.len()];
    retained
        .iter()
        .filter(|l| !l.is_raster() && l.geometry_type() != rustgis_data::GeometryType::None)
        .filter_map(|l| {
            // Each raw layer is taken once: a hand-edited file may repeat an id, so the id with
            // the name comes first, then the id alone, then the name alone.
            let id = |r: &Layer| r.id.as_ref().and_then(serde_json::Value::as_u64) == Some(u64::from(l.id));
            let free = |i: &usize| used.get(*i).copied() == Some(false);
            let found = (0..raw.len())
                .filter(free)
                .find(|&i| raw.get(i).is_some_and(|r| id(r) && r.name == l.name))
                .or_else(|| (0..raw.len()).filter(free).find(|&i| raw.get(i).is_some_and(id)))
                .or_else(|| (0..raw.len()).filter(free).find(|&i| raw.get(i).is_some_and(|r| r.name == l.name)))?;
            if let Some(u) = used.get_mut(found) {
                *u = true;
            }
            Some((raw.get(found)?, l))
        })
        .collect()
}

/// Match every raw layer in `raw` to its read layer in `retained` across three identity passes
/// (id and name, id alone, name alone), so normalization reordering a group's layers keeps each
/// raw layer with its own read labels and generated layers (such as converted COG rasters) stay
/// unpaired without consuming another layer's raw entry.
fn pair_all_layers<'a>(
    raw: &'a [Layer],
    retained: &'a [rustgis_map::Layer],
) -> Vec<(&'a Layer, Option<&'a rustgis_map::symbology::Labeling>)> {
    let mut matched: Vec<Option<usize>> = vec![None; raw.len()];
    let mut used = vec![false; retained.len()];
    let same_id = |r: &Layer, l: &rustgis_map::Layer| r.id.as_ref().and_then(serde_json::Value::as_u64) == Some(u64::from(l.id));
    let mut assign = |pred: &dyn Fn(&Layer, &rustgis_map::Layer) -> bool| {
        for (ri, r) in raw.iter().enumerate() {
            if matched.get(ri).copied().flatten().is_some() {
                continue;
            }
            if let Some(j) = (0..retained.len()).find(|&j| used.get(j) == Some(&false) && retained.get(j).is_some_and(|l| pred(r, l))) {
                if let Some(m) = matched.get_mut(ri) {
                    *m = Some(j);
                }
                if let Some(u) = used.get_mut(j) {
                    *u = true;
                }
            }
        }
    };
    assign(&|r, l| same_id(r, l) && r.name == l.name);
    assign(&same_id);
    assign(&|r, l| r.name == l.name);
    raw.iter().enumerate().map(|(ri, r)| (r, matched.get(ri).copied().flatten().and_then(|j| retained.get(j)).map(|l| &l.labels))).collect()
}

/// Count what the raw layers hold against what the read labels kept; one notice per kind, each
/// naming the item read (`name`) and what it was (`what`: "the project", "the map file", ...).
fn count<'a>(
    pairs: impl Iterator<Item = (&'a Layer, Option<&'a rustgis_map::symbology::Labeling>)>,
    name: &str,
    what: &'static str,
) -> Vec<(ReadPart, ReadNotice)> {
    let name = crate::project::short_name(name);
    let mut classes = ClassLosses::default();
    let (mut moves, mut callouts, mut offsets, mut flags, mut squares, mut stretches) = (0usize, 0usize, 0usize, 0usize, 0usize, 0usize);
    let (mut guides, mut weights, mut clearances, mut duplicates) = (0usize, 0usize, 0usize, 0usize);
    let (mut obstacles, mut stacks, mut least, mut overruns, mut repels) = (0usize, 0usize, 0usize, 0usize, 0usize);
    let (mut callout_lines, mut priorities, mut line_styles) = (0usize, 0usize, 0usize);
    // Kept classes written as lists, whose settings past the name aren't checked.
    let mut listed = 0usize;
    let mut slide = 0usize;
    let mut diagrams = rustgis_map::diagram::DiagramAudit::default();
    let mut retained_moves = 0usize;
    for (layer, kept_labels) in pairs {
        diagrams = diagrams.plus(layer.diagram);
        let labels = &layer.labels;
        let listed_classes = classes.add(labels);
        listed = listed.saturating_add(listed_classes.iter().filter(|l| **l).count());
        moves = moves.saturating_add(labels.moved.0);
        callouts = callouts.saturating_add(usize::from(adjusted_callout(labels.callout.as_ref())));
        callout_lines = callout_lines.saturating_add(usize::from(dropped_callout_from(labels.callout_from.as_ref())));
        offsets = offsets.saturating_add(usize::from(adjusted_line_offset(labels.line_offset.as_ref())));
        overruns = overruns.saturating_add(usize::from(adjusted_overrun(labels.overrun.as_ref())));
        flags = flags.saturating_add(usize::from(damaged_flag(labels.show_all.as_ref())));
        slide = slide.saturating_add(usize::from(damaged_flag(labels.slide.as_ref())));
        stacks = stacks.saturating_add(usize::from(damaged_flag(labels.stack.as_ref())));
        least = least.saturating_add(usize::from(adjusted_min_size(labels.min_size.as_ref())));
        repels = repels.saturating_add(unread_repel(labels.repel.as_ref()));
        priorities = priorities.saturating_add(unread_priority(labels.priority.as_ref(), labels.priority_reversed.as_ref()));
        line_styles =
            line_styles.saturating_add(unread_line(labels.line_style.as_ref(), labels.callout_dot.as_ref(), labels.callout_from.as_ref()));
        weights = weights.saturating_add(usize::from(adjusted_weight(labels.weight.as_ref())));
        // An obstacle weight (#3526) is held to the same whole numbers.
        obstacles = obstacles.saturating_add(usize::from(adjusted_weight(labels.obstacle_weight.as_ref())));
        clearances = clearances.saturating_add(usize::from(adjusted_clearance(labels.clearance.as_ref())));
        duplicates = duplicates.saturating_add(usize::from(adjusted_duplicates(labels.remove_duplicates.as_ref())));
        squares = squares.saturating_add(usize::from(adjusted_square_to(labels.square_to.as_ref())));
        guides = guides.saturating_add(usize::from(dropped_guide(labels.guide.as_ref())));
        stretches = stretches.saturating_add(usize::from(adjusted_stretch(labels.stretch.as_ref())));
        for class in &labels.classes {
            moves = moves.saturating_add(class.moved.0);
            callouts = callouts.saturating_add(usize::from(adjusted_callout(class.callout.as_ref())));
            callout_lines = callout_lines.saturating_add(usize::from(dropped_callout_from(class.callout_from.as_ref())));
            offsets = offsets.saturating_add(usize::from(adjusted_line_offset(class.line_offset.as_ref())));
            overruns = overruns.saturating_add(usize::from(adjusted_overrun(class.overrun.as_ref())));
            flags = flags.saturating_add(usize::from(damaged_flag(class.show_all.as_ref())));
            slide = slide.saturating_add(usize::from(damaged_flag(class.slide.as_ref())));
            stacks = stacks.saturating_add(usize::from(damaged_flag(class.stack.as_ref())));
            least = least.saturating_add(usize::from(adjusted_min_size(class.min_size.as_ref())));
            repels = repels.saturating_add(unread_repel(class.repel.as_ref()));
            priorities = priorities.saturating_add(unread_priority(class.priority.as_ref(), class.priority_reversed.as_ref()));
            line_styles =
                line_styles.saturating_add(unread_line(class.line_style.as_ref(), class.callout_dot.as_ref(), class.callout_from.as_ref()));
            weights = weights.saturating_add(usize::from(adjusted_weight(class.weight.as_ref())));
            clearances = clearances.saturating_add(usize::from(adjusted_clearance(class.clearance.as_ref())));
            duplicates = duplicates.saturating_add(usize::from(adjusted_duplicates(class.remove_duplicates.as_ref())));
            squares = squares.saturating_add(usize::from(adjusted_square_to(class.square_to.as_ref())));
            guides = guides.saturating_add(usize::from(dropped_guide(class.guide.as_ref())));
            stretches = stretches.saturating_add(usize::from(adjusted_stretch(class.stretch.as_ref())));
        }
        // Leave out list-form classes' retained moves too, since their raw moves aren't read:
        // otherwise their kept entries would offset a real drop in an audited class.
        if let Some(kept_labels) = kept_labels {
            retained_moves = retained_moves.saturating_add(kept_labels.default.moved.len());
            for (i, c) in kept_labels.classes.iter().take(rustgis_map::symbology::MAX_LABEL_CLASSES).enumerate() {
                if !listed_classes.get(i).copied().unwrap_or(false) {
                    retained_moves = retained_moves.saturating_add(c.moved.len());
                }
            }
        }
    }
    let dropped = moves.saturating_sub(retained_moves);
    // What reading changed or cleared, said as `changed.repaired` (#4599): settings adjusted or
    // that didn't read, and entries and classes it couldn't use (invalid or repeated, counted with
    // moved labels past the cap, as `dropped` doesn't tell them apart). What it cuts, or leaves out
    // past a limit on its own, goes in `coded` with its own code.
    let mut messages = Vec::new();
    if dropped > 0 {
        messages.push(format!("{name}: {dropped} invalid, duplicate or excess moved-label entry/setting(s) ignored while opening {what}"));
    }
    if callouts > 0 {
        messages.push(format!("{name}: {callouts} callout length setting(s) adjusted or disabled while opening {what}"));
    }
    if offsets > 0 {
        messages
            .push(format!("{name}: {offsets} label distance(s) from the line out of range or not a number adjusted while opening {what}"));
    }
    if overruns > 0 {
        messages.push(format!("{name}: {overruns} label overrun(s) out of range or not a number adjusted while opening {what}"));
    }
    if flags > 0 {
        messages
            .push(format!("{name}: {flags} \"show all labels\" setting(s) that were not true or false read as off while opening {what}"));
    }
    if stacks > 0 {
        messages.push(format!("{name}: {stacks} label stacking setting(s) that were not true or false read as off while opening {what}"));
    }
    if least > 0 {
        messages.push(format!("{name}: {least} label minimum size(s) not a number from 4 to 72 adjusted while opening {what}"));
    }
    if weights > 0 {
        messages.push(format!("{name}: {weights} label weight(s) not a whole number from 0 to 10 adjusted while opening {what}"));
    }
    if obstacles > 0 {
        messages
            .push(format!("{name}: {obstacles} label obstacle weight(s) not a whole number from 0 to 10 adjusted while opening {what}"));
    }
    if clearances > 0 {
        messages.push(format!("{name}: {clearances} label clearance(s) not a number from 0 to 100 points adjusted while opening {what}"));
    }
    if duplicates > 0 {
        messages.push(format!(
            "{name}: {duplicates} label duplicate distance(s) not a number from 1 to 2000 points adjusted or turned off while opening {what}"
        ));
    }
    if squares > 0 {
        messages.push(format!(
            "{name}: {squares} perpendicular label line setting(s) dropped (labelled as auto) or adjusted while opening {what}"
        ));
    }
    if guides > 0 {
        messages.push(format!("{name}: {guides} label guide setting(s) that didn't read dropped while opening {what}"));
    }
    // Not a loss: settings left unchecked, said as a plain notice.
    let mut unchecked = Vec::new();
    if listed > 0 {
        unchecked.push(format!(
            "{name}: {listed} label class(es) written as a list, their settings past the name not checked for what reading them changed while opening {what}"
        ));
    }
    if stretches > 0 {
        messages.push(format!("{name}: {stretches} label stretch setting(s) out of range or not a number adjusted while opening {what}"));
    }
    let mut coded = Vec::new();
    if slide > 0 {
        coded.push((
            ReadPart::Labels,
            ReadNotice::loss(
                LossCode::ChangedRepaired,
                NoticeText::format(
                    "{name}: {n} \"slide along the line\" label setting(s) that were not true or false read as off while opening {what}",
                    [("name", name.clone().into()), ("n", slide.to_string().into()), ("what", NoticeText::term(what))],
                ),
            ),
        ));
    }
    if repels > 0 {
        coded.push((
            ReadPart::Labels,
            ReadNotice::loss(
                LossCode::ChangedRepaired,
                format!(
                    "{name}: {repels} label repel setting(s) that didn't read turned off or left at their defaults while opening {what}"
                )
                .into(),
            ),
        ));
    }
    if line_styles > 0 {
        coded.push((
            ReadPart::Labels,
            ReadNotice::loss(
                LossCode::ChangedRepaired,
                NoticeText::format(
                    "{name}: {n} setting(s) of how a label's callout line is drawn that didn't read, or had no line to go with, set to the usual ones while opening {what}",
                    [("name", name.clone().into()), ("n", line_styles.to_string().into()), ("what", NoticeText::term(what))],
                ),
            ),
        ));
    }
    if priorities > 0 {
        coded.push((
            ReadPart::Labels,
            ReadNotice::loss(
                LossCode::ChangedRepaired,
                NoticeText::format(
                    "{name}: {n} label priority setting(s) that didn't read turned off while opening {what}",
                    [("name", name.clone().into()), ("n", priorities.to_string().into()), ("what", NoticeText::term(what))],
                ),
            ),
        ));
    }
    if classes.expressions > 0 {
        coded.push((
            ReadPart::Labels,
            ReadNotice::loss(
                LossCode::DroppedOverLimit,
                NoticeText::format(
                    "{name}: {n} label expression(s) longer than {max} characters dropped while opening {what}; shorten each to {max} characters or fewer",
                    [
                        ("name", name.clone().into()),
                        ("n", classes.expressions.to_string().into()),
                        ("max", rustgis_data::query::MAX_LEN.to_string().into()),
                        ("what", NoticeText::term(what)),
                    ],
                ),
            ),
        ));
    }
    if callout_lines > 0 {
        coded.push((
            ReadPart::Labels,
            ReadNotice::loss(
                LossCode::DroppedCalloutLine,
                NoticeText::format(
                    "{name}: {n} callout line setting(s) that didn't read dropped while opening {what}",
                    [("name", name.clone().into()), ("n", callout_lines.to_string().into()), ("what", NoticeText::term(what))],
                ),
            ),
        ));
    }
    if classes.listed > 0 {
        coded.push((
            ReadPart::Labels,
            ReadNotice::loss(
                LossCode::DroppedOverLimit,
                NoticeText::format(
                    "{name}: {n} label expression(s) in a list of more than {max} entries dropped while opening {what}; cut each list to {max} entries or fewer",
                    [
                        ("name", name.clone().into()),
                        ("n", classes.listed.to_string().into()),
                        ("max", LABEL_BY_LEN.to_string().into()),
                        ("what", NoticeText::term(what)),
                    ],
                ),
            ),
        ));
    }
    if classes.cut > 0 {
        let text = format!(
            "{name}: {} label class name(s) longer than {} characters cut to that length while opening {what}",
            classes.cut,
            rustgis_map::symbology::MAX_LABEL_CLASS_NAME
        );
        coded.push((ReadPart::Labels, ReadNotice::loss(LossCode::ChangedCut, text.into())));
    }
    if classes.excess > 0 {
        let text = format!(
            "{name}: {} label class(es) past the {} a layer holds dropped while opening {what}",
            classes.excess,
            rustgis_map::symbology::MAX_LABEL_CLASSES
        );
        coded.push((ReadPart::Labels, ReadNotice::loss(LossCode::DroppedOverLimit, text.into())));
    }
    if classes.unnamed_or_repeated > 0 {
        messages.push(format!(
            "{name}: {} label class(es) with no name, or the name of an earlier class or of Default, dropped while opening {what}",
            classes.unnamed_or_repeated
        ));
    }
    let mut messages: Vec<(ReadPart, ReadNotice)> =
        messages.into_iter().map(|m| (ReadPart::Labels, ReadNotice::loss(LossCode::ChangedRepaired, m.into()))).collect();
    messages.extend(coded);
    messages.extend(unchecked.into_iter().map(|m| (ReadPart::Labels, ReadNotice::from(m))));
    let mut found = Vec::new();
    diagram_messages(diagrams, &name, what, &mut found);
    messages.extend(found.into_iter().map(|m| (ReadPart::Diagrams, ReadNotice::from(m))));
    messages
}

/// [`hidden`], [`refused_reference_scales`] and [`unfollowed_guides`] reports as read notices.
fn as_notices(notices: Vec<(ReadPart, String)>) -> Vec<(ReadPart, ReadNotice)> {
    notices.into_iter().map(|(part, text)| (part, text.into())).collect()
}

/// One notice per kind (aggregated points, extruded polygons) with a count and the first few layer
/// names, for the layers read whose diagram won't show (#1596), as `layer.diagram` says when it
/// is set.
pub(crate) fn hidden<'a>(layers: impl Iterator<Item = &'a rustgis_map::Layer>) -> Vec<(ReadPart, String)> {
    let all: Vec<&rustgis_map::Layer> = layers.collect();
    let (mut binned, mut extruded) = (Vec::new(), Vec::new());
    for l in all.iter().copied().filter(|l| crate::cmd::diagram::hidden_text(l).is_some()) {
        if l.geometry_type() == rustgis_data::GeometryType::Point { binned.push(&l.name) } else { extruded.push(&l.name) }
    }
    let mut notices = Vec::new();
    if !binned.is_empty() {
        notices.push(format!(
            "{} layer(s) ({}): the diagram doesn't show while the points are aggregated into bins or drawn as a heat map; turn Aggregation off to see it",
            binned.len(),
            names(&binned)
        ));
    }
    // A heat map edited by hand out of range is drawn with its radius held to the range, and a
    // fixed maximum that isn't above 0 gives way to the densest place; each is said on its own,
    // and kept as saved until the heat map is next changed. A weight that doesn't read weighs
    // nothing (#882 piece 8b).
    let (mut radius_held, mut max_dropped, mut unweighed, mut unchecked) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    // Only point layers draw a heat map; another layer's (its source changed) draws nothing from it.
    for l in all.iter().filter(|l| l.geometry_type() == rustgis_data::GeometryType::Point) {
        let Some(h) = l.aggregation.as_ref().and_then(|a| a.heat.as_ref()) else { continue };
        if h.drawn_radius().to_bits() != h.radius.to_bits() {
            radius_held.push(&l.name);
        }
        if h.max.is_some() && h.drawn_max().is_none() {
            max_dropped.push(&l.name);
        }
        use crate::cmd::effects::Weighing;
        let weighing = h.weight.as_deref().map_or(Weighing::Weighs, |w| match rustgis_data::query::parse_fields(w, &l.dataset) {
            Err(_) => Weighing::Nothing(String::new()),
            Ok(e) => crate::cmd::effects::weighs_nothing(w, &e, &l.dataset),
        });
        match weighing {
            Weighing::Weighs => {}
            Weighing::Nothing(_) => unweighed.push(&l.name),
            Weighing::Unchecked(..) => unchecked.push(&l.name),
        }
    }
    let mut heat_notes = Vec::new();
    if !radius_held.is_empty() {
        heat_notes.push(format!(
            "{} layer(s) ({}): the heat map's radius is out of range, so it is drawn with the radius held to its range (the next change to the heat map keeps that radius)",
            radius_held.len(),
            names(&radius_held)
        ));
    }
    if !max_dropped.is_empty() {
        heat_notes.push(format!(
            "{} layer(s) ({}): the heat map's fixed maximum isn't a number above 0, so the densest place in the view is its maximum (the next change to the heat map saves that)",
            max_dropped.len(),
            names(&max_dropped)
        ));
    }
    if !unweighed.is_empty() {
        heat_notes.push(format!(
            "{} layer(s) ({}): the heat map's weight doesn't read against the layer's fields, or reads a field that holds no numbers, so nothing is drawn; set the weight again under Style › Aggregation › Heat Map",
            unweighed.len(),
            names(&unweighed)
        ));
    }
    if !unchecked.is_empty() {
        heat_notes.push(format!(
            "{} layer(s) ({}): the heat map's weight gives no number for the points read to check it (a layer this large isn't read whole for this), so the map may draw nothing; check the weight under Style › Aggregation › Heat Map",
            unchecked.len(),
            names(&unchecked)
        ));
    }
    if !extruded.is_empty() {
        notices.push(format!(
            "{} layer(s) ({}): while the polygons are extruded, the diagram doesn't show when a flat map is tilted (it shows untilted, and on the globe)",
            extruded.len(),
            names(&extruded)
        ));
    }
    notices
        .into_iter()
        .map(|m| (ReadPart::HiddenDiagrams, m))
        .chain(heat_notes.into_iter().map(|m| (ReadPart::HiddenDiagrams, m)))
        .collect()
}

/// One notice a kind, each a `changed.repaired` loss, for the drawing effects of `layers` not
/// drawn as saved: a drop shadow or outer glow (#3734), point clusters or displaced points (#882
/// piece 8c) edited by hand out of range, drawn held to it and kept as saved until next changed,
/// a drop shadow or outer glow saved with a raster layer, which casts none, and a tone (#5200) out
/// of range or saved with a feature layer.
pub(crate) fn effect_notices<'a>(
    layers: impl Iterator<Item = &'a rustgis_map::Layer>,
) -> Vec<(rustgis_data::loss::LossCode, crate::notice_text::NoticeText)> {
    let (mut held, mut raster, mut clusters, mut displaced) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut glow_held, mut glow_raster) = (Vec::new(), Vec::new());
    let (mut tone_held, mut tone_features) = (Vec::new(), Vec::new());
    let (mut unread_lines, mut unread_priorities) = (Vec::new(), Vec::new());
    for l in layers {
        match l.shadow {
            Some(_) if l.is_raster() => raster.push(&l.name),
            Some(sh) if sh.check().is_err() => held.push(&l.name),
            _ => {}
        }
        match l.glow {
            Some(_) if l.is_raster() => glow_raster.push(&l.name),
            Some(g) if g.check().is_err() => glow_held.push(&l.name),
            _ => {}
        }
        match &l.tone {
            Some(_) if !l.is_raster() => tone_features.push(&l.name),
            Some(t) if t.check().is_err() => tone_held.push(&l.name),
            _ => {}
        }
        // Only what is drawn: not under a heat map, nor a displacement under clusters.
        if l.clusters().is_some_and(|c| c.check().is_err()) {
            clusters.push(&l.name);
        }
        if l.displacement().is_some_and(|d| d.check().is_err()) {
            displaced.push(&l.name);
        }
        // Callout lines that start at fields the layer doesn't give as numbers (a project written
        // by hand, or fields a source lost): kept, and drawn without a line until they return. A
        // layer whose fields come later from its source, and labels that are off draw nothing, so
        // neither says anything (#4558).
        if l.labels.enabled && !l.fields_come_later() && !l.labels.callout_lines_unread(&l.dataset).is_empty() {
            unread_lines.push(&l.name);
        }
        // Nor a priority by a field the layer doesn't have (#4826), in the same way.
        if l.labels.enabled && !l.fields_come_later() && l.labels.priorities_unread(&l.dataset) > 0 {
            unread_priorities.push(&l.name);
        }
    }
    use crate::notice_text::NoticeText;
    // The count and the names as arguments, so the sentence is translated.
    let say = |key: &'static str, list: &[&String]| {
        let text = NoticeText::format(key, [("n", list.len().to_string().into()), ("names", names_text(list))]);
        (rustgis_data::loss::LossCode::ChangedRepaired, text)
    };
    let mut notices = Vec::new();
    if !held.is_empty() {
        notices.push(say(
            "{n} layer(s) ({names}): the drop shadow's offset, blur or opacity is out of range, so it is drawn held to its range (the next change to the shadow keeps that)",
            &held,
        ));
    }
    if !raster.is_empty() {
        notices.push(say(
            "{n} layer(s) ({names}): a raster layer casts no drop shadow, so the one saved with it isn't drawn (layer.shadow with \"off\": true clears it)",
            &raster,
        ));
    }
    if !glow_held.is_empty() {
        notices.push(say(
            "{n} layer(s) ({names}): the outer glow's spread, blur or opacity is out of range, so it is drawn held to its range (the next change to the glow keeps that)",
            &glow_held,
        ));
    }
    if !glow_raster.is_empty() {
        notices.push(say(
            "{n} layer(s) ({names}): a raster layer casts no outer glow, so the one saved with it isn't drawn (layer.glow with \"off\": true clears it)",
            &glow_raster,
        ));
    }
    if !tone_held.is_empty() {
        notices.push(say(
            "{n} layer(s) ({names}): the tone's saturation, brightness, contrast or mask feather is out of range, so it is drawn held to its range (the next change to the tone keeps that)",
            &tone_held,
        ));
    }
    if !tone_features.is_empty() {
        notices.push(say(
            "{n} layer(s) ({names}): a feature layer takes no tone, so the one saved with it isn't drawn (layer.tone with \"reset\": true clears it)",
            &tone_features,
        ));
    }
    if !clusters.is_empty() {
        notices.push(say(
            "{n} layer(s) ({names}): the clusters' distance or symbol size is out of range, so they are drawn with it held to its range (the next change to the clusters keeps that)",
            &clusters,
        ));
    }
    if !displaced.is_empty() {
        notices.push(say(
            "{n} layer(s) ({names}): the displacement's distance, ring width, gap or center size is out of range, so it is drawn with them held to their ranges (the next change to the displacement keeps that)",
            &displaced,
        ));
    }
    if !unread_lines.is_empty() {
        let text = NoticeText::format(
            "{n} layer(s) ({names}): callout lines of label classes start at fields the layer doesn't give as numbers, so their labels are drawn without a line until the fields return",
            [("n", unread_lines.len().to_string().into()), ("names", names_text(&unread_lines))],
        );
        notices.push((rustgis_data::loss::LossCode::DroppedCalloutLine, text));
    }
    if !unread_priorities.is_empty() {
        let text = NoticeText::format(
            "{n} layer(s) ({names}): the priority of label classes doesn't read on the layer's fields, or gives dates, so labels it gives no number come after any it gives one",
            [("n", unread_priorities.len().to_string().into()), ("names", names_text(&unread_priorities))],
        );
        notices.push((rustgis_data::loss::LossCode::DroppedLabelPriority, text));
    }
    notices
}

/// The layers a notice names; the rest are counted.
const MAX_NAMED: usize = 3;

/// The layers and tile layers of `maps` whose tone is masked (#5200) by a layer that isn't a polygon
/// layer of their map, as in a file edited by hand, so the tone covers them whole: one loss. The mask
/// is kept, and applies once there is such a layer; one not read from its source yet may be it.
pub(crate) fn unmasked_tones<'a>(
    maps: impl Iterator<Item = &'a rustgis_map::Map>,
) -> Option<(rustgis_data::loss::LossCode, crate::notice_text::NoticeText)> {
    let (mut toned, mut masks) = (Vec::new(), Vec::new());
    for m in maps {
        let layers = m.layers.iter().filter(|l| l.is_raster()).map(|l| (&l.name, l.tone.as_ref()));
        for (name, tone) in layers.chain(m.tiles.iter().map(|t| (&t.name, t.tone.as_ref()))) {
            let Some(mask) = tone.and_then(|t| t.mask.as_ref()) else { continue };
            let unread = m.layers.iter().any(|l| l.name.eq_ignore_ascii_case(&mask.layer) && l.fields_come_later() && !l.is_raster());
            if !unread && m.mask_polygon_layer(&mask.layer).is_none() {
                toned.push(name);
                masks.push(&mask.layer);
            }
        }
    }
    masks.sort_unstable();
    masks.dedup();
    let text = format!(
        "{} layer(s) ({}): the tone is masked by {}, not a polygon layer of the map, so it covers the whole layer",
        toned.len(),
        names(&toned),
        names(&masks)
    );
    (!toned.is_empty()).then(|| (rustgis_data::loss::LossCode::DroppedMask, text.into()))
}

/// The first few layer names, quoted, and how many more.
fn names(names: &[&String]) -> String {
    let shown: Vec<String> = names.iter().take(MAX_NAMED).map(|n| format!("'{}'", crate::project::short_name(n))).collect();
    match names.len().saturating_sub(MAX_NAMED) {
        0 => shown.join(", "),
        more => format!("{} and {more} more", shown.join(", ")),
    }
}

/// [`names`] as notice text: the names stay literal, and "and N more" is translated.
fn names_text(list: &[&String]) -> crate::notice_text::NoticeText {
    let shown = names(list.get(..MAX_NAMED).unwrap_or(list));
    match list.len().saturating_sub(MAX_NAMED) {
        0 => shown.into(),
        more => crate::notice_text::NoticeText::format("{names} and {n} more", [("names", shown.into()), ("n", more.to_string().into())]),
    }
}

/// One notice with a count and the first few names, for the raw layers whose saved reference
/// scale is out of [`rustgis_map::REFERENCE_SCALES`], which reading the layer leaves out.
fn refused_reference_scales<'a>(raw: impl Iterator<Item = &'a Layer>) -> Vec<(ReadPart, ReadNotice)> {
    let (least, most) = rustgis_map::REFERENCE_SCALES;
    let refused: Vec<&String> = raw
        .filter(|l| l.reference_scale.as_ref().and_then(serde_json::Value::as_f64).is_some_and(|r| !(least..=most).contains(&r)))
        .map(|l| &l.name)
        .collect();
    if refused.is_empty() {
        return Vec::new();
    }
    let text = format!(
        "{} layer(s) with a reference scale out of range (1:{least} to 1:{most}) opened without one ({})",
        refused.len(),
        names(&refused)
    );
    vec![(ReadPart::Maps, ReadNotice::loss(LossCode::DroppedValue, text.into()))]
}

/// The notices of the parts asked for.
fn only(notices: Vec<(ReadPart, ReadNotice)>, diagrams: bool) -> Vec<ReadNotice> {
    notices
        .into_iter()
        .filter(|(part, _)| diagrams || !matches!(part, ReadPart::Diagrams | ReadPart::HiddenDiagrams))
        .map(|(_, notice)| notice)
        .collect()
}

/// One notice per kind of change reading the layers' diagrams made.
fn diagram_messages(d: rustgis_map::diagram::DiagramAudit, name: &str, what: &str, messages: &mut Vec<String>) {
    let name = crate::project::short_name(name);
    if d.dropped > 0 {
        messages.push(format!("{name}: {} diagram(s) that could not be read or named no field removed while opening {what}", d.dropped));
    }
    if d.categories_removed > 0 {
        messages.push(format!(
            "{name}: {} diagram category(ies) with a blank field name or beyond the {} a diagram holds removed while opening {what}",
            d.categories_removed,
            rustgis_map::diagram::MAX_CATEGORIES
        ));
    }
    if d.repeated_fields > 0 {
        messages.push(format!(
            "{name}: {} diagram category(ies) repeating an earlier field kept while opening {what}; each draws its own slice or bar",
            d.repeated_fields
        ));
    }
    if d.adjusted > 0 {
        messages.push(format!(
            "{name}: {} diagram(s) with a size, data range or outline width out of range or out of order adjusted while opening {what}",
            d.adjusted
        ));
    }
}

/// Compare the raw label records of `file` (the maps as the project file holds them) with retained
/// state, including offline snapshots; one notice per kind.
pub(super) fn notices_for_file(file: File, project: &Project, maps_only: bool, styles_only: bool) -> Vec<(ReadPart, ReadNotice)> {
    if styles_only {
        // Import Styles takes the feature layers' labels alone, not `styles` or offline snapshots;
        // it does take their guides, so a guide the map can't follow is still said.
        let pairs: Vec<(&Layer, &rustgis_map::Layer)> = file
            .maps
            .iter()
            .take(project.maps.len())
            .zip(project.maps.iter())
            .flat_map(|(raw_map, map)| pairs_for_styles(&raw_map.layers, &map.layers))
            .collect();
        let mut notices = count(pairs.iter().map(|(raw, l)| (*raw, Some(&l.labels))), &project.name, "the imported styles");
        let labelled = project.maps.iter().flat_map(|m| {
            m.layers
                .iter()
                .filter(|l| !l.is_raster() && l.geometry_type() != rustgis_data::GeometryType::None)
                .map(move |l| (m.layers.as_slice(), l))
        });
        notices.extend(as_notices(unfollowed_guides_of(labelled)));
        return notices;
    }
    if maps_only {
        let pairs = file
            .maps
            .iter()
            .take(project.maps.len())
            .zip(project.maps.iter())
            .flat_map(|(raw_map, map)| pair_all_layers(&raw_map.layers, &map.layers));
        let mut notices = count(pairs, &project.name, "the imported maps");
        notices.extend(refused_reference_scales(file.maps.iter().take(project.maps.len()).flat_map(|m| &m.layers)));
        notices.extend(as_notices(hidden(project.maps.iter().flat_map(|m| &m.layers))));
        notices.extend(as_notices(unfollowed_guides(project.maps.iter())));
        return notices;
    }
    let pairs = file
        .maps
        .iter()
        .zip(project.maps.iter())
        .chain(file.offline_areas.iter().map(|a| &a.data).zip(project.offline_areas.iter().map(|a| &a.data)))
        .flat_map(|(raw_map, map)| pair_all_layers(&raw_map.layers, &map.layers))
        .chain(file.styles.iter().enumerate().map(|(i, r)| (r, project.styles.get(i).map(|s| &s.labels))));
    let mut notices = count(pairs, &project.name, "the project");
    notices.extend(refused_reference_scales(file.maps.iter().chain(file.offline_areas.iter().map(|a| &a.data)).flat_map(|m| &m.layers)));
    // Offline snapshots say so when `offline.open` opens them as maps.
    notices.extend(as_notices(hidden(project.maps.iter().flat_map(|m| &m.layers))));
    notices.extend(as_notices(unfollowed_guides(project.maps.iter())));
    notices
}

/// The same audit for a map file read on its own; unreadable label settings give no notice
/// (the map itself was read, so its labels were too). Diagram and reference scale notices only
/// with `diagrams` (an import that takes the layers whole, not only their styles).
pub(crate) fn map_notices(text: &str, map: &rustgis_map::Map, diagrams: bool, styles_only: bool) -> Vec<ReadNotice> {
    // The layers' own state still says whether a diagram is hidden when the audit can't read them.
    let Ok(raw) = serde_json::from_str::<Map>(text) else {
        return if styles_only { Vec::new() } else { only(as_notices(hidden(map.layers.iter())), diagrams) };
    };
    if styles_only {
        let pairs = pairs_for_styles(&raw.layers, &map.layers);
        let mut notices = count(pairs.iter().map(|(raw, l)| (*raw, Some(&l.labels))), &map.name, "the map file");
        notices.extend(as_notices(unfollowed_guides_of(pairs.iter().map(|(_, l)| (map.layers.as_slice(), *l)))));
        return only(notices, false);
    }
    let mut notices = count(pair_all_layers(&raw.layers, &map.layers).into_iter(), &map.name, "the map file");
    if diagrams {
        notices.extend(refused_reference_scales(raw.layers.iter()));
    }
    notices.extend(as_notices(hidden(map.layers.iter())));
    notices.extend(as_notices(unfollowed_guides(std::iter::once(map))));
    only(notices, diagrams)
}

/// One notice a kind, with a count and the first few names, for the label guides (#2262) of a file
/// that its labels can't follow as written, which `labels.placement` refuses when they are set:
/// along a layer read in place from its file (only a view's window of it at hand), or one that
/// isn't there or has no lines (placed as without it), by a field one of the two layers lacks
/// (matched by place, not by value), or on a perpendicular label (square to its line where one is
/// near).
fn unfollowed_guides<'a>(maps: impl Iterator<Item = &'a rustgis_map::Map>) -> Vec<(ReadPart, String)> {
    unfollowed_guides_of(maps.flat_map(|m| m.layers.iter().map(move |l| (m.layers.as_slice(), l))))
}

/// [`unfollowed_guides`] for the layers `labelled`, each with the layers of the map (or group
/// file) it is in, among which its guides are looked for.
fn unfollowed_guides_of<'a>(labelled: impl Iterator<Item = (&'a [rustgis_map::Layer], &'a rustgis_map::Layer)>) -> Vec<(ReadPart, String)> {
    use rustgis_data::GeometryType;
    let (mut streamed, mut missing, mut fields, mut square) = (Vec::new(), Vec::new(), Vec::new(), 0usize);
    for (layers, labelled) in labelled {
        for (c, g) in labelled.labels.in_order().filter_map(|c| Some((c, c.guide.as_ref()?))) {
            match layers.iter().find(|l| l.name.eq_ignore_ascii_case(&g.layer)) {
                Some(l) if l.source.is_some() => streamed.push(&g.layer),
                Some(l) if l.has_geometry(GeometryType::Polyline) => {
                    if let Some(f) = g.field.as_ref().filter(|f| [l, labelled].iter().any(|l| l.dataset.field_index(f).is_none())) {
                        fields.push(f);
                    }
                }
                _ => missing.push(&g.layer),
            }
            square += usize::from(c.placement == rustgis_map::LabelPlacement::Perpendicular);
        }
    }
    let named = |mut v: Vec<&String>| {
        let n = v.len();
        v.sort_unstable();
        v.dedup();
        (n, names(&v))
    };
    let mut notices = Vec::new();
    if !streamed.is_empty() {
        let (n, names) = named(streamed);
        notices.push(format!(
            "{n} label guide(s) along {names}, read in place from its file, are placed as without it: Load All Features (layer.loadAll) to guide them"
        ));
    }
    if !missing.is_empty() {
        let (n, names) = named(missing);
        notices.push(format!("{n} label guide(s) along {names}, not a line layer of the map, are placed as without it"));
    }
    if !fields.is_empty() {
        let (n, names) = named(fields);
        notices.push(format!(
            "{n} label guide field(s) {names} that aren't a field of both layers: matched to guide lines by place, not by value"
        ));
    }
    if square > 0 {
        notices.push(format!(
            "{square} perpendicular label class(es) with a guide: square to their line where one is near, guided only where none is"
        ));
    }
    notices.into_iter().map(|m| (ReadPart::Labels, m)).collect()
}

/// What the label guides of the layers `ids`, just added to `map` from a layer file holding a
/// group (#2870), can't follow there, as a map file's are audited.
pub(crate) fn added_guide_notices(map: &rustgis_map::Map, ids: &[u32]) -> Vec<String> {
    let labelled = ids.iter().filter_map(|id| map.layer(*id)).map(|l| (map.layers.as_slice(), l));
    unfollowed_guides_of(labelled).into_iter().map(|(_, m)| m).collect()
}

/// The same audit for a layer file holding a group (#2870), whose `layers` are read as a map
/// file's are; `name` is the group's.
pub(crate) fn group_file_notices(
    text: &str,
    layers: &[rustgis_map::Layer],
    name: &str,
    diagrams: bool,
    styles_only: bool,
) -> Vec<ReadNotice> {
    let Ok(raw) = serde_json::from_str::<Map>(text) else {
        return if styles_only { Vec::new() } else { only(as_notices(hidden(layers.iter())), diagrams) };
    };
    if styles_only {
        let pairs = pairs_for_styles(&raw.layers, layers);
        let mut notices = count(pairs.iter().map(|(raw, l)| (*raw, Some(&l.labels))), name, "the layer file");
        notices.extend(as_notices(unfollowed_guides_of(pairs.iter().map(|(_, l)| (layers, *l)))));
        return only(notices, false);
    }
    let mut notices = count(pair_all_layers(&raw.layers, layers).into_iter(), name, "the layer file");
    if diagrams {
        notices.extend(refused_reference_scales(raw.layers.iter()));
    }
    notices.extend(as_notices(hidden(layers.iter())));
    only(notices, diagrams)
}

/// The same audit for a layer file read on its own.
pub(crate) fn layer_notices(text: &str, layer: &rustgis_map::Layer, diagrams: bool, styles_only: bool) -> Vec<ReadNotice> {
    let Ok(raw) = serde_json::from_str::<Layer>(text) else {
        return if styles_only { Vec::new() } else { only(as_notices(hidden(std::iter::once(layer))), diagrams) };
    };
    if styles_only {
        if layer.is_raster() || layer.geometry_type() == rustgis_data::GeometryType::None {
            return Vec::new();
        }
        return only(count(std::iter::once((&raw, Some(&layer.labels))), &layer.name, "the layer file"), false);
    }
    let mut notices = count(std::iter::once((&raw, Some(&layer.labels))), &layer.name, "the layer file");
    if diagrams {
        notices.extend(refused_reference_scales(std::iter::once(&raw)));
    }
    notices.extend(as_notices(hidden(std::iter::once(layer))));
    only(notices, diagrams)
}

/// The same audit for a style file (`style.add`), its styles a bare list or under `styles`, as
/// a project's own `styles` are audited (#4706): only the styles `added` marks, in the file's
/// order, as `styles` are; `name` names the notices. If the audit still can't read the file, it
/// says the label settings couldn't be checked.
pub(crate) fn style_file_notices(text: &str, styles: &[crate::project::StyleItem], added: &[bool], name: &str) -> Vec<ReadNotice> {
    /// A style as the audit reads it: its labels alone, from a style written as an object. A style
    /// holds no layer members, and the reader ignores any a file has, so the audit doesn't read
    /// them either: an odd one can't stop it. A style written as a list (name, geometry, renderer,
    /// labels, ...) is counted as `listed`, its label settings not checked (said with a count), as
    /// a class written as a list is.
    #[derive(Default)]
    struct Style {
        labels: Labels,
        listed: bool,
    }
    impl<'de> Deserialize<'de> for Style {
        fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            #[derive(Deserialize)]
            struct Object {
                #[serde(default)]
                labels: Labels,
            }
            struct Entry;
            impl<'de> Visitor<'de> for Entry {
                type Value = Style;
                fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    f.write_str("a style")
                }
                fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Style, A::Error> {
                    Object::deserialize(serde::de::value::MapAccessDeserializer::new(map))
                        .map(|o| Style { labels: o.labels, listed: false })
                }
                fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Style, A::Error> {
                    while seq.next_element::<IgnoredAny>()?.is_some() {}
                    Ok(Style { listed: true, ..Style::default() })
                }
            }
            d.deserialize_any(Entry)
        }
    }
    #[derive(Deserialize)]
    struct StyleFile {
        styles: Vec<Style>,
    }
    let raw = if text.trim_start().starts_with('[') {
        serde_json::from_str::<Vec<Style>>(text)
    } else {
        serde_json::from_str::<StyleFile>(text).map(|file| file.styles)
    };
    let Ok(raw) = raw else {
        // The styles were read, so this is the audit's limit, not the file's: said, not passed over.
        return vec![ReadNotice::from(format!(
            "{}: the label settings of the style file couldn't be checked for what reading them changed",
            crate::project::short_name(name)
        ))];
    };
    // The styles added and read as objects are audited; those added as lists are only counted.
    let added_listed: Vec<bool> = raw.iter().map(|s| s.listed).collect();
    let is_listed = |i: &usize| added_listed.get(*i).copied().unwrap_or(false);
    let is_added = |i: &usize| added.get(*i).copied().unwrap_or(false);
    let listed = (0..raw.len()).filter(|i| is_added(i) && is_listed(i)).count();
    let audited = |i: &usize| is_added(i) && !is_listed(i);
    let raw: Vec<Layer> = raw
        .into_iter()
        .map(|s| Layer {
            id: None,
            name: String::new(),
            labels: s.labels,
            reference_scale: None,
            diagram: rustgis_map::diagram::DiagramAudit::default(),
        })
        .collect();
    let pairs = raw.iter().enumerate().filter(|(i, _)| audited(i)).map(|(i, l)| (l, styles.get(i).map(|s| &s.labels)));
    let mut notices = only(count(pairs, name, "the style file"), false);
    if listed > 0 {
        notices.push(ReadNotice::from(format!(
            "{}: {listed} style(s) written as a list, their label settings not checked for what reading them changed while opening the style file",
            crate::project::short_name(name)
        )));
    }
    notices
}
