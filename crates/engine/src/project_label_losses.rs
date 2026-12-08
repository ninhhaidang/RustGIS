//! Count label-setting and diagram losses, and reference scales left out, while skipping feature
//! data and retaining no moved-label arrays or diagrams.

use serde::Deserialize;

use crate::Project;
use crate::project::ReadPart;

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

#[derive(Default, Deserialize)]
struct Class {
    /// The class's name as written (a missing one is "Default", as the reader takes it).
    #[serde(default)]
    name: Option<serde_json::Value>,
    #[serde(default)]
    moved: MoveCount,
    #[serde(default)]
    callout: Option<serde_json::Value>,
    #[serde(default)]
    square_to: Option<serde_json::Value>,
    #[serde(default)]
    guide: Option<serde_json::Value>,
    #[serde(default)]
    line_offset: Option<serde_json::Value>,
    #[serde(default)]
    show_all: Option<serde_json::Value>,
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
}

#[derive(Default, Deserialize)]
struct Labels {
    /// The Default class's name as written.
    #[serde(default)]
    name: Option<serde_json::Value>,
    #[serde(default)]
    moved: MoveCount,
    #[serde(default)]
    callout: Option<serde_json::Value>,
    #[serde(default)]
    line_offset: Option<serde_json::Value>,
    #[serde(default)]
    show_all: Option<serde_json::Value>,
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
    classes: Vec<Class>,
}

#[derive(Deserialize)]
struct Layer {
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
struct File {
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

/// A distance from the line (#1187) that isn't a number (read as on the line) or is out of its
/// range (held to it); null is on the line.
fn adjusted_line_offset(value: Option<&serde_json::Value>) -> bool {
    value.is_some_and(|v| !v.is_null() && v.as_f64().is_none_or(|n| !rustgis_map::symbology::LABEL_OFFSET.contains(&n)))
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
}

impl ClassLosses {
    /// Replays the reader's class rules on one layer's raw labels and adds what they drop or cut.
    fn add(&mut self, labels: &Labels) {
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
        let mut kept: Vec<String> = Vec::new();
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
                kept.push(name);
            }
        }
    }
}

/// Count what the raw layers hold against what the read labels kept; one notice per kind, each
/// naming the item read (`name`) and what it was (`what`: "the project", "the map file", ...).
fn count<'a>(
    raw: impl Iterator<Item = &'a Layer>,
    retained: impl Iterator<Item = &'a rustgis_map::symbology::Labeling>,
    name: &str,
    what: &str,
) -> Vec<(ReadPart, String)> {
    let name = crate::project::short_name(name);
    let mut classes = ClassLosses::default();
    let (mut moves, mut callouts, mut offsets, mut flags, mut squares, mut stretches) = (0usize, 0usize, 0usize, 0usize, 0usize, 0usize);
    let (mut guides, mut weights, mut clearances, mut duplicates) = (0usize, 0usize, 0usize, 0usize);
    let (mut obstacles, mut stacks, mut least) = (0usize, 0usize, 0usize);
    let mut diagrams = rustgis_map::diagram::DiagramAudit::default();
    for layer in raw {
        diagrams = diagrams.plus(layer.diagram);
        let labels = &layer.labels;
        classes.add(labels);
        moves = moves.saturating_add(labels.moved.0);
        callouts = callouts.saturating_add(usize::from(adjusted_callout(labels.callout.as_ref())));
        offsets = offsets.saturating_add(usize::from(adjusted_line_offset(labels.line_offset.as_ref())));
        flags = flags.saturating_add(usize::from(damaged_flag(labels.show_all.as_ref())));
        stacks = stacks.saturating_add(usize::from(damaged_flag(labels.stack.as_ref())));
        least = least.saturating_add(usize::from(adjusted_min_size(labels.min_size.as_ref())));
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
            offsets = offsets.saturating_add(usize::from(adjusted_line_offset(class.line_offset.as_ref())));
            flags = flags.saturating_add(usize::from(damaged_flag(class.show_all.as_ref())));
            stacks = stacks.saturating_add(usize::from(damaged_flag(class.stack.as_ref())));
            least = least.saturating_add(usize::from(adjusted_min_size(class.min_size.as_ref())));
            weights = weights.saturating_add(usize::from(adjusted_weight(class.weight.as_ref())));
            clearances = clearances.saturating_add(usize::from(adjusted_clearance(class.clearance.as_ref())));
            duplicates = duplicates.saturating_add(usize::from(adjusted_duplicates(class.remove_duplicates.as_ref())));
            squares = squares.saturating_add(usize::from(adjusted_square_to(class.square_to.as_ref())));
            guides = guides.saturating_add(usize::from(dropped_guide(class.guide.as_ref())));
            stretches = stretches.saturating_add(usize::from(adjusted_stretch(class.stretch.as_ref())));
        }
    }
    let retained = retained.flat_map(|labels| labels.in_order()).map(|c| c.moved.len()).fold(0usize, usize::saturating_add);
    let dropped = moves.saturating_sub(retained);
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
    if stretches > 0 {
        messages.push(format!("{name}: {stretches} label stretch setting(s) out of range or not a number adjusted while opening {what}"));
    }
    if classes.cut > 0 {
        messages.push(format!(
            "{name}: {} label class name(s) longer than {} characters cut to that length while opening {what}",
            classes.cut,
            rustgis_map::symbology::MAX_LABEL_CLASS_NAME
        ));
    }
    if classes.excess > 0 {
        messages.push(format!(
            "{name}: {} label class(es) past the {} a layer holds dropped while opening {what}",
            classes.excess,
            rustgis_map::symbology::MAX_LABEL_CLASSES
        ));
    }
    if classes.unnamed_or_repeated > 0 {
        messages.push(format!(
            "{name}: {} label class(es) with no name, or the name of an earlier class or of Default, dropped while opening {what}",
            classes.unnamed_or_repeated
        ));
    }
    let mut messages: Vec<(ReadPart, String)> = messages.into_iter().map(|m| (ReadPart::Labels, m)).collect();
    let mut found = Vec::new();
    diagram_messages(diagrams, &name, what, &mut found);
    messages.extend(found.into_iter().map(|m| (ReadPart::Diagrams, m)));
    messages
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
/// and a drop shadow or outer glow saved with a raster layer, which casts none.
pub(crate) fn effect_notices<'a>(
    layers: impl Iterator<Item = &'a rustgis_map::Layer>,
) -> Vec<(rustgis_data::loss::LossCode, crate::notice_text::NoticeText)> {
    let (mut held, mut raster, mut clusters, mut displaced) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut glow_held, mut glow_raster) = (Vec::new(), Vec::new());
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
        // Only what is drawn: not under a heat map, nor a displacement under clusters.
        if l.clusters().is_some_and(|c| c.check().is_err()) {
            clusters.push(&l.name);
        }
        if l.displacement().is_some_and(|d| d.check().is_err()) {
            displaced.push(&l.name);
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
    notices
}

/// The layers a notice names; the rest are counted.
const MAX_NAMED: usize = 3;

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
fn refused_reference_scales<'a>(raw: impl Iterator<Item = &'a Layer>) -> Vec<(ReadPart, String)> {
    let (least, most) = rustgis_map::REFERENCE_SCALES;
    let refused: Vec<&String> = raw
        .filter(|l| l.reference_scale.as_ref().and_then(serde_json::Value::as_f64).is_some_and(|r| !(least..=most).contains(&r)))
        .map(|l| &l.name)
        .collect();
    if refused.is_empty() {
        return Vec::new();
    }
    vec![(
        ReadPart::Maps,
        format!(
            "{} layer(s) with a reference scale out of range (1:{least} to 1:{most}) opened without one ({})",
            refused.len(),
            names(&refused)
        ),
    )]
}

/// The notices of the parts asked for.
fn only(notices: Vec<(ReadPart, String)>, diagrams: bool) -> Vec<String> {
    notices
        .into_iter()
        .filter(|(part, _)| diagrams || !matches!(part, ReadPart::Diagrams | ReadPart::HiddenDiagrams))
        .map(|(_, m)| m)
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

/// Compare raw record counts with retained state, including offline snapshots; one notice per kind.
pub(super) fn notices_for_maps(text: &str, project: &Project, maps_only: bool) -> Result<Vec<(ReadPart, String)>, String> {
    let file: File = serde_json::from_str(text).map_err(|e| format!("could not read project label settings: {e}"))?;
    if maps_only {
        let raw = file.maps.iter().take(project.maps.len()).flat_map(|m| &m.layers);
        let retained = project.maps.iter().flat_map(|m| &m.layers).map(|l| &l.labels);
        let mut notices = count(raw, retained, &project.name, "the imported maps");
        notices.extend(refused_reference_scales(file.maps.iter().take(project.maps.len()).flat_map(|m| &m.layers)));
        notices.extend(hidden(project.maps.iter().flat_map(|m| &m.layers)));
        notices.extend(unfollowed_guides(project.maps.iter()));
        return Ok(notices);
    }
    let raw = file.maps.iter().chain(file.offline_areas.iter().map(|a| &a.data)).flat_map(|m| &m.layers).chain(file.styles.iter());
    let retained = project
        .maps
        .iter()
        .chain(project.offline_areas.iter().map(|a| &a.data))
        .flat_map(|m| &m.layers)
        .map(|l| &l.labels)
        .chain(project.styles.iter().map(|s| &s.labels));
    let mut notices = count(raw, retained, &project.name, "the project");
    notices.extend(refused_reference_scales(file.maps.iter().chain(file.offline_areas.iter().map(|a| &a.data)).flat_map(|m| &m.layers)));
    // Offline snapshots say so when `offline.open` opens them as maps.
    notices.extend(hidden(project.maps.iter().flat_map(|m| &m.layers)));
    notices.extend(unfollowed_guides(project.maps.iter()));
    Ok(notices)
}

/// The same audit for a map file read on its own; unreadable label settings give no notice
/// (the map itself was read, so its labels were too). Diagram and reference scale notices only
/// with `diagrams` (an import that takes the layers whole, not only their styles).
pub(crate) fn map_notices(text: &str, map: &rustgis_map::Map, diagrams: bool) -> Vec<String> {
    // The layers' own state still says whether a diagram is hidden when the audit can't read them.
    let Ok(raw) = serde_json::from_str::<Map>(text) else { return only(hidden(map.layers.iter()), diagrams) };
    let mut notices = count(raw.layers.iter(), map.layers.iter().map(|l| &l.labels), &map.name, "the map file");
    if diagrams {
        notices.extend(refused_reference_scales(raw.layers.iter()));
    }
    notices.extend(hidden(map.layers.iter()));
    notices.extend(unfollowed_guides(std::iter::once(map)));
    only(notices, diagrams)
}

/// One notice a kind, with a count and the first few names, for the label guides (#2262) of a file
/// that its labels can't follow as written, which `labels.placement` refuses when they are set:
/// along a layer read in place from its file (only a view's window of it at hand), or one that
/// isn't there or has no lines (placed as without it), by a field one of the two layers lacks
/// (matched by place, not by value), or on a perpendicular label (square to its line where one is
/// near).
fn unfollowed_guides<'a>(maps: impl Iterator<Item = &'a rustgis_map::Map>) -> Vec<(ReadPart, String)> {
    unfollowed_guides_of(maps.flat_map(|m| m.layers.iter().map(move |l| (m, l))))
}

/// [`unfollowed_guides`] for the layers `labelled`, each with the map it is in.
fn unfollowed_guides_of<'a>(labelled: impl Iterator<Item = (&'a rustgis_map::Map, &'a rustgis_map::Layer)>) -> Vec<(ReadPart, String)> {
    use rustgis_data::GeometryType;
    let (mut streamed, mut missing, mut fields, mut square) = (Vec::new(), Vec::new(), Vec::new(), 0usize);
    for (map, labelled) in labelled {
        for (c, g) in labelled.labels.in_order().filter_map(|c| Some((c, c.guide.as_ref()?))) {
            match map.layer_by_name(&g.layer) {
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
    let labelled = ids.iter().filter_map(|id| map.layer(*id)).map(|l| (map, l));
    unfollowed_guides_of(labelled).into_iter().map(|(_, m)| m).collect()
}

/// The same audit for a layer file holding a group (#2870), whose `layers` are read as a map
/// file's are; `name` is the group's.
pub(crate) fn group_file_notices(text: &str, layers: &[rustgis_map::Layer], name: &str, diagrams: bool) -> Vec<String> {
    let Ok(raw) = serde_json::from_str::<Map>(text) else { return only(hidden(layers.iter()), diagrams) };
    let mut notices = count(raw.layers.iter(), layers.iter().map(|l| &l.labels), name, "the layer file");
    if diagrams {
        notices.extend(refused_reference_scales(raw.layers.iter()));
    }
    notices.extend(hidden(layers.iter()));
    only(notices, diagrams)
}

/// The same audit for a layer file read on its own.
pub(crate) fn layer_notices(text: &str, layer: &rustgis_map::Layer, diagrams: bool) -> Vec<String> {
    let Ok(raw) = serde_json::from_str::<Layer>(text) else { return only(hidden(std::iter::once(layer)), diagrams) };
    let mut notices = count(std::iter::once(&raw), std::iter::once(&layer.labels), &layer.name, "the layer file");
    if diagrams {
        notices.extend(refused_reference_scales(std::iter::once(&raw)));
    }
    notices.extend(hidden(std::iter::once(layer)));
    only(notices, diagrams)
}
