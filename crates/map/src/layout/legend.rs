//! The legend's limits and columns.

use super::*;
use std::collections::BTreeSet;

/// The most layers a legend leaves out, and the most it orders (#3279).
pub const MAX_LEGEND_EXCLUDED: usize = 1000;

/// The most layers a legend labels.
pub const MAX_LEGEND_LABELS: usize = 1000;

/// The most characters of a legend's label for a layer.
pub const MAX_LEGEND_LABEL_CHARS: usize = 200;

/// The longest subtitle a legend keeps, in characters (#3324).
pub const MAX_LEGEND_SUBTITLE_CHARS: usize = 200;

/// The size of a legend's line and polygon patches at its default text size, in points (#3559):
/// the width and height they have always been drawn at, and what each may be set to. They grow and
/// shrink with the legend's text size, as its rows do.
pub const LEGEND_PATCH_WIDTH_PT: f64 = 16.0;
pub const LEGEND_PATCH_HEIGHT_PT: f64 = 9.0;
/// The narrowest and widest a legend's names and labels may be broken to, in mm (#3854).
pub const LEGEND_WRAP_RANGE: std::ops::RangeInclusive<f64> = 5.0..=2000.0;

pub const LEGEND_PATCH_WIDTH_RANGE: std::ops::RangeInclusive<f64> = 4.0..=100.0;
pub const LEGEND_PATCH_HEIGHT_RANGE: std::ops::RangeInclusive<f64> = 3.0..=100.0;

pub(super) fn legend_patch_width() -> f64 {
    LEGEND_PATCH_WIDTH_PT
}

pub(super) fn is_legend_patch_width(width: &f64) -> bool {
    *width == LEGEND_PATCH_WIDTH_PT
}

pub(super) fn legend_patch_height() -> f64 {
    LEGEND_PATCH_HEIGHT_PT
}

pub(super) fn is_legend_patch_height(height: &f64) -> bool {
    *height == LEGEND_PATCH_HEIGHT_PT
}

/// A legend's own labels for its layers' classes (#3187): by the layer's name (any case), the
/// label the layer gives a class, and the text this legend shows instead.
///
/// A file's value of another shape is read keeping its good entries and marked `damaged`, so the
/// read never fails; [`Layout::clamp`] clears the mark and counts the element.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClassLabels {
    pub by_layer: BTreeMap<String, BTreeMap<String, String>>,
    damaged: bool,
}

impl ClassLabels {
    /// No class labelled otherwise.
    pub const NONE: ClassLabels = ClassLabels { by_layer: BTreeMap::new(), damaged: false };

    pub fn is_empty(&self) -> bool {
        self.by_layer.is_empty()
    }

    /// The labels given for the classes of the layer named `name`, in any case.
    pub fn of(&self, name: &str) -> Option<&BTreeMap<String, String>> {
        self.by_layer.get(name).or_else(|| self.by_layer.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, c)| c))
    }

    /// Brought into range, as the layers' labels are: blank ones and layers left with none go,
    /// one entry per layer in any case, at most [`MAX_LEGEND_LABELS`] classes in all, each text
    /// cut to [`MAX_LEGEND_LABEL_CHARS`]. Whether anything was cut.
    pub(super) fn clamp(&mut self) -> bool {
        // Cleared, not counted here: `Layout::clamp` counts the element as adjusted because the
        // mark differs from the copy it took before.
        self.damaged = false;
        let mut cut = false;
        // Cut first: a text can be blank only once cut.
        let past = clamp_by_class(&mut self.by_layer, |text| {
            cut |= cut_text(text, MAX_LEGEND_LABEL_CHARS);
            !text.is_empty()
        });
        cut || past
    }
}

/// Cuts `text` to `most` characters, a blank one to nothing; whether it was longer.
fn cut_text(text: &mut String, most: usize) -> bool {
    let end = text.char_indices().nth(most).map_or(text.len(), |(i, _)| i);
    let cut = end < text.len();
    text.truncate(end);
    if text.trim().is_empty() {
        text.clear();
    }
    cut
}

/// What a legend gives its layers' classes, brought into range: the classes `keep` refuses and
/// layers left with none go, one entry per layer in any case, at most [`MAX_LEGEND_LABELS`]
/// classes in all. Whether a layer or class was cut.
fn clamp_by_class<T>(by_layer: &mut BTreeMap<String, BTreeMap<String, T>>, mut keep: impl FnMut(&mut T) -> bool) -> bool {
    let mut cut = false;
    let mut seen = std::collections::HashSet::new();
    let mut room = MAX_LEGEND_LABELS;
    by_layer.retain(|name, classes| {
        classes.retain(|_, given| keep(given));
        if classes.is_empty() {
            return false;
        }
        if room == 0 || !seen.insert(name.to_ascii_lowercase()) {
            cut = true;
            return false;
        }
        while classes.len() > room {
            classes.pop_last();
            cut = true;
        }
        room -= classes.len();
        true
    });
    cut
}

impl Serialize for ClassLabels {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.by_layer.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ClassLabels {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<ClassLabels, D::Error> {
        use serde_json::Value;
        let mut read = ClassLabels::default();
        match Value::deserialize(d)? {
            Value::Null => {}
            Value::Object(layers) => {
                for (layer, classes) in layers {
                    let Value::Object(classes) = classes else {
                        read.damaged = true;
                        continue;
                    };
                    let mut kept = BTreeMap::new();
                    for (class, text) in classes {
                        match text {
                            Value::String(text) => {
                                kept.insert(class, text);
                            }
                            _ => read.damaged = true,
                        }
                    }
                    read.by_layer.insert(layer, kept);
                }
            }
            _ => read.damaged = true,
        }
        Ok(read)
    }
}

/// The most characters of the code a legend writes in a class's patch (#5196).
pub const MAX_LEGEND_CODE_CHARS: usize = 20;

/// The most characters of the text a legend writes under a class's title (#5196).
pub const MAX_LEGEND_TEXT_CHARS: usize = 1000;

/// What a legend holds for a class (#5196), each empty when not given: a `code` written in its patch,
/// a `title` drawn in bold in place of its label, and a `text` written under either.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ClassDetail {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub code: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub text: String,
}

impl ClassDetail {
    /// The keys it takes, each with the most characters it holds.
    pub const KEYS: [(&'static str, usize); 3] =
        [("code", MAX_LEGEND_CODE_CHARS), ("title", MAX_LEGEND_LABEL_CHARS), ("text", MAX_LEGEND_TEXT_CHARS)];

    /// What it holds under one of its [`ClassDetail::KEYS`].
    pub fn part_mut(&mut self, key: &str) -> Option<&mut String> {
        match key {
            "code" => Some(&mut self.code),
            "title" => Some(&mut self.title),
            "text" => Some(&mut self.text),
            _ => None,
        }
    }

    /// Whether it writes nothing.
    pub fn is_blank(&self) -> bool {
        [&self.code, &self.title, &self.text].iter().all(|t| t.trim().is_empty())
    }

    /// Whether it has a text.
    pub fn has_text(&self) -> bool {
        !self.text.trim().is_empty()
    }

    /// Each part cut to its limit, a blank one emptied. Whether any was cut.
    pub fn clamp(&mut self) -> bool {
        let mut cut = false;
        for (key, most) in Self::KEYS {
            cut |= self.part_mut(key).is_some_and(|text| cut_text(text, most));
        }
        cut
    }
}

/// What a legend writes for its layers' classes (#5196): by the layer's name (any case) and the
/// label the layer gives each class, as [`ClassLabels`] names them.
///
/// A file's value of another shape is read keeping its good entries and marked `damaged`, so the
/// read never fails; [`Layout::clamp`] clears the mark and counts the element.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClassDetails {
    pub by_layer: BTreeMap<String, BTreeMap<String, ClassDetail>>,
    damaged: bool,
}

impl ClassDetails {
    pub fn is_empty(&self) -> bool {
        self.by_layer.is_empty()
    }

    /// Whether any class's details are as `is` says: what a layout file needs a newer reader for.
    pub fn any(&self, is: impl Fn(&ClassDetail) -> bool) -> bool {
        self.by_layer.values().flat_map(BTreeMap::values).any(is)
    }

    /// The details of the classes of the layer named `name`, in any case.
    pub fn of(&self, name: &str) -> Option<&BTreeMap<String, ClassDetail>> {
        self.by_layer.get(name).or_else(|| self.by_layer.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, c)| c))
    }

    /// Brought into range, as [`ClassLabels`] are, each part cut to its limit. Whether anything was
    /// cut.
    pub(super) fn clamp(&mut self) -> bool {
        self.damaged = false;
        let mut cut = false;
        let past = clamp_by_class(&mut self.by_layer, |detail| {
            cut |= detail.clamp();
            !detail.is_blank()
        });
        cut || past
    }
}

impl Serialize for ClassDetails {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.by_layer.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ClassDetails {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<ClassDetails, D::Error> {
        use serde_json::Value;
        let mut read = ClassDetails::default();
        // An object's entries; anything else is damage and holds none.
        let entries = |v: Value, damaged: &mut bool| match v {
            Value::Object(entries) => entries,
            _ => {
                *damaged = true;
                Default::default()
            }
        };
        let given = Value::deserialize(d)?;
        if given.is_null() {
            return Ok(read);
        }
        for (layer, classes) in entries(given, &mut read.damaged) {
            let mut kept = BTreeMap::new();
            for (class, parts) in entries(classes, &mut read.damaged) {
                let mut detail = ClassDetail::default();
                for (key, text) in entries(parts, &mut read.damaged) {
                    match (detail.part_mut(&key), text) {
                        (Some(part), Value::String(text)) => *part = text,
                        // An unknown key is left out of what is saved again, so it counts as damage too.
                        _ => read.damaged = true,
                    }
                }
                kept.insert(class, detail);
            }
            read.by_layer.insert(layer, kept);
        }
        Ok(read)
    }
}

/// The classes a legend leaves out though the map draws them (#3735): by the layer's name (any
/// case) and the label the layer gives each class, as [`ClassLabels`] names them.
///
/// A file's value of another shape is read keeping its good entries and marked `damaged`, so the
/// read never fails; [`Layout::clamp`] clears the mark and counts the element.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HiddenClasses {
    pub by_layer: BTreeMap<String, BTreeSet<String>>,
    damaged: bool,
}

impl HiddenClasses {
    /// No class left out.
    pub const NONE: HiddenClasses = HiddenClasses { by_layer: BTreeMap::new(), damaged: false };

    pub fn is_empty(&self) -> bool {
        self.by_layer.is_empty()
    }

    /// The classes left out of the layer named `name`, in any case.
    pub fn of(&self, name: &str) -> Option<&BTreeSet<String>> {
        self.by_layer.get(name).or_else(|| self.by_layer.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, c)| c))
    }

    /// Brought into range, as [`ClassLabels`] are: layers left with no class go, one entry per
    /// layer in any case, at most [`MAX_LEGEND_LABELS`] classes in all. A class's name is never
    /// cut: it would no longer match. Whether anything was cut.
    pub(super) fn clamp(&mut self) -> bool {
        // Cleared, not counted here: `Layout::clamp` counts the element as adjusted because the
        // mark differs from the copy it took before.
        self.damaged = false;
        let mut cut = false;
        let mut seen = std::collections::HashSet::new();
        let mut room = MAX_LEGEND_LABELS;
        self.by_layer.retain(|name, classes| {
            if classes.is_empty() {
                return false;
            }
            if room == 0 || !seen.insert(name.to_ascii_lowercase()) {
                cut = true;
                return false;
            }
            while classes.len() > room {
                classes.pop_last();
                cut = true;
            }
            room -= classes.len();
            true
        });
        cut
    }
}

impl Serialize for HiddenClasses {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.by_layer.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for HiddenClasses {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<HiddenClasses, D::Error> {
        use serde_json::Value;
        let mut read = HiddenClasses::default();
        match Value::deserialize(d)? {
            Value::Null => {}
            Value::Object(layers) => {
                for (layer, classes) in layers {
                    let Value::Array(classes) = classes else {
                        read.damaged = true;
                        continue;
                    };
                    let mut kept = BTreeSet::new();
                    for class in classes {
                        match class {
                            Value::String(class) => {
                                kept.insert(class);
                            }
                            _ => read.damaged = true,
                        }
                    }
                    read.by_layer.insert(layer, kept);
                }
            }
            _ => read.damaged = true,
        }
        Ok(read)
    }
}

/// The most headings a legend has (#5196).
pub const MAX_LEGEND_HEADINGS: usize = 100;

/// The longest text of a legend's heading, in characters (#5196).
pub const MAX_LEGEND_HEADING_CHARS: usize = 200;

/// A heading of a legend (#5196): it starts a block holding the `layers` it names (by name, any
/// case) and the `classes` of a layer it names, by the label the layer gives each, as
/// [`HiddenClasses`] names them. A class named here goes under it whichever heading names its layer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct LegendHeading {
    pub text: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub layers: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub classes: BTreeMap<String, Vec<String>>,
}

impl LegendHeading {
    /// How many layers and classes it names.
    pub fn names(&self) -> usize {
        self.layers.len() + self.classes.values().map(Vec::len).sum::<usize>()
    }
}

/// A legend's headings, in order (#5196). A file's value of another shape is read keeping its good
/// entries and marked `damaged`, so the read never fails; [`Layout::clamp`] clears the mark and
/// counts the element.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LegendHeadings {
    pub list: Vec<LegendHeading>,
    damaged: bool,
}

impl LegendHeadings {
    /// The headings `list`, as given.
    pub fn new(list: Vec<LegendHeading>) -> Self {
        LegendHeadings { list, damaged: false }
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// Brought into range: a text is cut to [`MAX_LEGEND_HEADING_CHARS`], and a heading whose text is
    /// then blank goes; a layer or class named twice is kept where it is named first (a legend puts
    /// it under one heading); at most [`MAX_LEGEND_HEADINGS`] headings naming at most
    /// [`MAX_LEGEND_LABELS`] layers and classes in all; a heading left naming nothing goes, as the
    /// commands refuse one. A name is never cut: it would no longer match. Whether anything was cut.
    pub(super) fn clamp(&mut self) -> bool {
        self.damaged = false;
        let given = self.list.len();
        let mut cut = false;
        for h in &mut self.list {
            let end = h.text.char_indices().nth(MAX_LEGEND_HEADING_CHARS).map_or(h.text.len(), |(i, _)| i);
            cut |= end < h.text.len();
            h.text.truncate(end);
        }
        self.list.retain(|h| !h.text.trim().is_empty());
        self.list.truncate(MAX_LEGEND_HEADINGS);
        let mut room = MAX_LEGEND_LABELS;
        let (mut layers_seen, mut classes_seen) = (std::collections::HashSet::new(), std::collections::HashSet::new());
        for h in &mut self.list {
            let before = h.names();
            h.layers.retain(|n| layers_seen.insert(n.to_ascii_lowercase()));
            for (layer, classes) in &mut h.classes {
                classes.retain(|c| classes_seen.insert((layer.to_ascii_lowercase(), c.clone())));
            }
            cut |= h.names() < before;
            h.classes.retain(|_, classes| !classes.is_empty());
            let named = h.names();
            if named > room {
                cut = true;
                h.layers.truncate(room);
                let mut left = room - h.layers.len();
                h.classes.retain(|_, classes| {
                    classes.truncate(left);
                    left -= classes.len();
                    !classes.is_empty()
                });
            }
            room -= h.names();
        }
        self.list.retain(|h| h.names() > 0);
        cut || self.list.len() < given
    }
}

impl Serialize for LegendHeadings {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.list.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for LegendHeadings {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<LegendHeadings, D::Error> {
        use serde_json::Value;
        let mut read = LegendHeadings::default();
        let names = |v: Value, damaged: &mut bool| -> Vec<String> {
            let Value::Array(names) = v else {
                *damaged = true;
                return Vec::new();
            };
            let mut out = Vec::new();
            for n in names {
                match n {
                    Value::String(n) => out.push(n),
                    _ => *damaged = true,
                }
            }
            out
        };
        match Value::deserialize(d)? {
            Value::Null => {}
            Value::Array(headings) => {
                for h in headings {
                    let Value::Object(mut h) = h else {
                        read.damaged = true;
                        continue;
                    };
                    let Some(Value::String(text)) = h.remove("text") else {
                        read.damaged = true;
                        continue;
                    };
                    let mut heading = LegendHeading { text, ..Default::default() };
                    if let Some(layers) = h.remove("layers") {
                        heading.layers = names(layers, &mut read.damaged);
                    }
                    match h.remove("classes") {
                        None => {}
                        Some(Value::Object(classes)) => {
                            for (layer, classes) in classes {
                                heading.classes.insert(layer, names(classes, &mut read.damaged));
                            }
                        }
                        Some(_) => read.damaged = true,
                    }
                    // An unknown key is left out of what is saved again, so it counts as damage too.
                    read.damaged |= !h.is_empty();
                    read.list.push(heading);
                }
            }
            _ => read.damaged = true,
        }
        Ok(read)
    }
}

/// The widest outline a legend's own patch takes, in points (#3735).
pub const LEGEND_PATCH_OUTLINE_MAX_PT: f64 = 20.0;

/// The form a legend's own patch gives a line or polygon row (#3735).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PatchForm {
    /// A polygon's patch: the legend's patch shape, filled and outlined.
    Box,
    /// A line, a zigzag or straight as the legend's own are ([`LegendLinePatch`]), in the outline's
    /// colour and width.
    Line,
}

impl PatchForm {
    /// `box` or `line` in any case, trimmed.
    pub fn from_name(s: &str) -> Option<PatchForm> {
        match s.trim().to_ascii_lowercase().as_str() {
            "box" => Some(PatchForm::Box),
            "line" => Some(PatchForm::Line),
            _ => None,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            PatchForm::Box => "box",
            PatchForm::Line => "line",
        }
    }
}

/// A legend's own patch for a layer or one of its classes (#3735): colours and a width in place of
/// its row's, each left out to keep what the row draws (a stacked line's or area's included,
/// #3736), and for a line or polygon row the form it is drawn in. A point marker keeps its shape
/// and size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LegendPatch {
    /// An area's or a point's fill.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<Rgba>,
    /// A line's colour, an area's or a point's outline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outline: Option<Rgba>,
    /// The width of the line or outline, in points, within 0 to [`LEGEND_PATCH_OUTLINE_MAX_PT`]; of
    /// a line's stacked strokes, the widest's, the others in proportion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<f64>,
    /// The form of a line or polygon row; none, its layer's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shape: Option<PatchForm>,
}

impl LegendPatch {
    /// The keys a patch takes.
    pub const KEYS: [&'static str; 4] = ["fill", "outline", "width", "shape"];

    /// Whether it changes nothing of the symbol.
    pub fn is_empty(&self) -> bool {
        *self == LegendPatch::default()
    }

    /// The symbol `s` with this patch's colours and width in place of its own.
    pub fn apply(&self, s: &crate::Symbol) -> crate::Symbol {
        let mut out = *s;
        if let Some(fill) = self.fill {
            out.fill = fill;
        }
        if let Some(outline) = self.outline {
            out.stroke = outline;
        }
        if let Some(width) = self.width {
            out.stroke_width = width as f32;
        }
        out
    }

    /// Its width brought into range, one not finite left out.
    fn clamp(&mut self) {
        self.width = self.width.filter(|w| w.is_finite()).map(|w| w.clamp(0.0, LEGEND_PATCH_OUTLINE_MAX_PT));
    }

    /// A patch read from a file's `v`, keeping what it can read; whether anything was not read.
    fn read(v: serde_json::Value) -> (LegendPatch, bool) {
        use serde_json::Value;
        let Value::Object(keys) = v else { return (LegendPatch::default(), true) };
        let mut damaged = false;
        let mut out = LegendPatch::default();
        for (key, value) in keys {
            let colour = |value: Value| -> Option<Rgba> {
                match value {
                    Value::String(hex) => Rgba::from_hex(&hex),
                    other => serde_json::from_value(other).ok(),
                }
            };
            let read = match key.as_str() {
                "fill" => colour(value).map(|c| out.fill = Some(c)).is_some(),
                "outline" => colour(value).map(|c| out.outline = Some(c)).is_some(),
                "width" => value.as_f64().map(|w| out.width = Some(w)).is_some(),
                "shape" => value.as_str().and_then(PatchForm::from_name).map(|f| out.shape = Some(f)).is_some(),
                _ => false,
            };
            damaged |= !read;
        }
        (out, damaged)
    }
}

/// What a legend's patches give one layer (#3735): one patch for all its rows, or a patch for each
/// of the classes named, by the label the layer gives the class, as [`ClassLabels`] names them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LayerPatches {
    Layer(LegendPatch),
    Classes(BTreeMap<String, LegendPatch>),
}

impl LayerPatches {
    /// How many patches it holds.
    pub fn count(&self) -> usize {
        match self {
            LayerPatches::Layer(_) => 1,
            LayerPatches::Classes(classes) => classes.len(),
        }
    }

    /// The patch for the row labelled `label` (as the layer labels it): the layer's, or the class's.
    pub fn for_row(&self, label: &str) -> Option<&LegendPatch> {
        match self {
            LayerPatches::Layer(patch) => Some(patch),
            LayerPatches::Classes(classes) => classes.get(label),
        }
    }
}

/// A legend's own patches for its layers and classes (#3735), by the layer's name (any case).
///
/// A file's value of another shape is read keeping its good entries and marked `damaged`, so the
/// read never fails; [`Layout::clamp`] clears the mark and counts the element.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LegendPatches {
    pub by_layer: BTreeMap<String, LayerPatches>,
    damaged: bool,
}

impl LegendPatches {
    /// No patch of its own.
    pub const NONE: LegendPatches = LegendPatches { by_layer: BTreeMap::new(), damaged: false };

    pub fn is_empty(&self) -> bool {
        self.by_layer.is_empty()
    }

    /// Whether any patch changes a row: what a layout file needs a newer reader for. Read before
    /// [`LegendPatches::clamp`], a layer of no patches or patches that change nothing doesn't.
    pub fn changes_any(&self) -> bool {
        self.by_layer.values().any(|p| match p {
            LayerPatches::Layer(p) => !p.is_empty(),
            LayerPatches::Classes(c) => c.values().any(|p| !p.is_empty()),
        })
    }

    /// The patches given the layer named `name`, in any case.
    pub fn of(&self, name: &str) -> Option<&LayerPatches> {
        self.by_layer.get(name).or_else(|| self.by_layer.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, c)| c))
    }

    /// How many patches it holds in all.
    pub fn count(&self) -> usize {
        self.by_layer.values().map(LayerPatches::count).sum()
    }

    /// Brought into range, as [`ClassLabels`] are: patches that change nothing and layers left with
    /// none go, one entry per layer in any case, at most [`MAX_LEGEND_LABELS`] patches in all, each
    /// width within range. Whether anything was cut: a layer or patches past the limit.
    pub(super) fn clamp(&mut self) -> bool {
        self.damaged = false;
        let mut cut = false;
        let mut seen = std::collections::HashSet::new();
        let mut room = MAX_LEGEND_LABELS;
        self.by_layer.retain(|name, patches| {
            match patches {
                LayerPatches::Layer(patch) => {
                    patch.clamp();
                    if patch.is_empty() {
                        return false;
                    }
                }
                LayerPatches::Classes(classes) => {
                    classes.retain(|_, patch| {
                        patch.clamp();
                        !patch.is_empty()
                    });
                    if classes.is_empty() {
                        return false;
                    }
                }
            }
            if room == 0 || !seen.insert(name.to_ascii_lowercase()) {
                cut = true;
                return false;
            }
            if let LayerPatches::Classes(classes) = patches {
                while classes.len() > room {
                    classes.pop_last();
                    cut = true;
                }
            }
            room -= patches.count();
            true
        });
        cut
    }
}

impl Serialize for LegendPatches {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.by_layer.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for LegendPatches {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<LegendPatches, D::Error> {
        use serde_json::Value;
        let mut read = LegendPatches::default();
        match Value::deserialize(d)? {
            Value::Null => {}
            Value::Object(layers) => {
                for (layer, patches) in layers {
                    let Value::Object(mut tagged) = patches else {
                        read.damaged = true;
                        continue;
                    };
                    if tagged.len() != 1 {
                        read.damaged = true;
                    }
                    if let Some(patch) = tagged.remove("layer") {
                        let (patch, damaged) = LegendPatch::read(patch);
                        read.damaged |= damaged;
                        read.by_layer.insert(layer, LayerPatches::Layer(patch));
                    } else if let Some(classes) = tagged.remove("classes") {
                        let Value::Object(classes) = classes else {
                            read.damaged = true;
                            continue;
                        };
                        let mut kept = BTreeMap::new();
                        for (class, patch) in classes {
                            let (patch, damaged) = LegendPatch::read(patch);
                            read.damaged |= damaged;
                            kept.insert(class, patch);
                        }
                        read.by_layer.insert(layer, LayerPatches::Classes(kept));
                    } else {
                        read.damaged = true;
                    }
                }
            }
            _ => read.damaged = true,
        }
        Ok(read)
    }
}

/// How a legend fits its rows into its box.
///
/// `Invalid` is what a file's unknown name or wrong kind of value is read as; it is never kept:
/// [`Layout::clamp`] sends it to the default and counts the element, and a save leaves it out, as
/// it does the default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LegendFit {
    /// Its columns and text size as set; what doesn't fit is said.
    #[default]
    Manual,
    /// Its text shrinks until its rows fit.
    AdjustSize,
    /// Columns are added, from those set, until its rows fit.
    AdjustColumns,
    /// Columns are added and its text shrinks until its rows fit.
    AdjustColumnsAndSize,
    /// A value read from a file that is not a name; repaired to the default on load.
    #[doc(hidden)]
    Invalid,
}

impl LegendFit {
    pub const ALL: [LegendFit; 4] = [LegendFit::Manual, LegendFit::AdjustSize, LegendFit::AdjustColumns, LegendFit::AdjustColumnsAndSize];

    pub fn code(self) -> &'static str {
        match self {
            LegendFit::Manual | LegendFit::Invalid => "manual",
            LegendFit::AdjustSize => "adjustSize",
            LegendFit::AdjustColumns => "adjustColumns",
            LegendFit::AdjustColumnsAndSize => "adjustColumnsAndSize",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            LegendFit::Manual | LegendFit::Invalid => "Manual",
            LegendFit::AdjustSize => "Shrink the text",
            LegendFit::AdjustColumns => "Add columns",
            LegendFit::AdjustColumnsAndSize => "Add columns, then shrink the text",
        }
    }

    /// `manual`, `adjustSize`, `adjustColumns` or `adjustColumnsAndSize` in any case, trimmed.
    pub fn from_name(s: &str) -> Option<LegendFit> {
        let s = s.trim();
        LegendFit::ALL.into_iter().find(|v| v.code().eq_ignore_ascii_case(s))
    }

    /// This value, or the default where it is [`LegendFit::Invalid`].
    pub fn kept(self) -> LegendFit {
        if self == LegendFit::Invalid { LegendFit::default() } else { self }
    }

    /// Whether a save leaves a legend's fit out: manual, or a value that is not a name
    /// ([`LegendFit::kept`]), which reads back as manual.
    pub fn is_manual(&self) -> bool {
        self.kept() == LegendFit::Manual
    }
}

impl Serialize for LegendFit {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.kept().code())
    }
}

impl<'de> Deserialize<'de> for LegendFit {
    /// A name as [`LegendFit::from_name`] reads it; null as the default; anything else (an
    /// unknown name, a number, a list) as `Invalid`, so the read never fails and `Layout::clamp`
    /// repairs and counts it.
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<LegendFit, D::Error> {
        let v: Option<serde_json::Value> = Deserialize::deserialize(d)?;
        Ok(match v {
            None | Some(serde_json::Value::Null) => LegendFit::default(),
            Some(serde_json::Value::String(s)) => LegendFit::from_name(&s).unwrap_or(LegendFit::Invalid),
            Some(_) => LegendFit::Invalid,
        })
    }
}

/// How a legend draws a point layer's rows of sizes (#3347).
///
/// `Invalid` is what a file's unknown name or wrong kind of value is read as; it is never kept:
/// [`Layout::clamp`] sends it to the default and counts the element, and a save leaves it out, as
/// it does the default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LegendSizes {
    /// A row each, its marker beside its value.
    #[default]
    Rows,
    /// One block: the markers one inside another on a common base, each led to its value.
    Nested,
    /// A value read from a file that is not a name; repaired to the default on load.
    #[doc(hidden)]
    Invalid,
}

impl LegendSizes {
    pub const ALL: [LegendSizes; 2] = [LegendSizes::Rows, LegendSizes::Nested];

    /// What the Format pane calls it.
    pub fn label(self) -> &'static str {
        match self {
            LegendSizes::Rows | LegendSizes::Invalid => "One row each",
            LegendSizes::Nested => "Nested on one base",
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            LegendSizes::Rows | LegendSizes::Invalid => "rows",
            LegendSizes::Nested => "nested",
        }
    }

    /// `rows` or `nested` in any case, trimmed.
    pub fn from_name(s: &str) -> Option<LegendSizes> {
        let s = s.trim();
        LegendSizes::ALL.into_iter().find(|v| v.code().eq_ignore_ascii_case(s))
    }

    /// This value, or the default where it is [`LegendSizes::Invalid`].
    pub fn kept(self) -> LegendSizes {
        if self == LegendSizes::Invalid { LegendSizes::default() } else { self }
    }

    /// Whether a save leaves it out: rows, or a value that is not a name, which reads back as rows.
    pub fn is_rows(&self) -> bool {
        self.kept() == LegendSizes::Rows
    }
}

impl Serialize for LegendSizes {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.kept().code())
    }
}

impl<'de> Deserialize<'de> for LegendSizes {
    /// A name as [`LegendSizes::from_name`] reads it; null as the default; anything else as
    /// `Invalid`, so the read never fails and `Layout::clamp` repairs and counts it.
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<LegendSizes, D::Error> {
        let v: Option<serde_json::Value> = Deserialize::deserialize(d)?;
        Ok(match v {
            None | Some(serde_json::Value::Null) => LegendSizes::default(),
            Some(serde_json::Value::String(s)) => LegendSizes::from_name(&s).unwrap_or(LegendSizes::Invalid),
            Some(_) => LegendSizes::Invalid,
        })
    }
}

/// The shape of the patch of a polygon, raster class or geometry-less row (#3835), within the
/// patch's width and height.
///
/// `Invalid` is what a file's unknown name or wrong kind of value is read as; it is never kept:
/// [`Layout::clamp`] sends it to the default and counts the element, and a save leaves it out, as
/// it does the default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LegendPatchShape {
    /// The whole patch.
    #[default]
    Rectangle,
    /// The whole patch, its corners rounded by a quarter of its shorter side.
    Rounded,
    /// A circle as wide as the patch's shorter side, in its middle.
    Circle,
    /// A value read from a file that is not a name; repaired to the default on load.
    #[doc(hidden)]
    Invalid,
}

impl LegendPatchShape {
    pub const ALL: [LegendPatchShape; 3] = [LegendPatchShape::Rectangle, LegendPatchShape::Rounded, LegendPatchShape::Circle];

    /// What the Format pane calls it.
    pub fn label(self) -> &'static str {
        match self {
            LegendPatchShape::Rectangle | LegendPatchShape::Invalid => "Rectangle",
            LegendPatchShape::Rounded => "Rounded",
            LegendPatchShape::Circle => "Circle",
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            LegendPatchShape::Rectangle | LegendPatchShape::Invalid => "rectangle",
            LegendPatchShape::Rounded => "rounded",
            LegendPatchShape::Circle => "circle",
        }
    }

    /// `rectangle`, `rounded` or `circle` in any case, trimmed.
    pub fn from_name(s: &str) -> Option<LegendPatchShape> {
        let s = s.trim();
        LegendPatchShape::ALL.into_iter().find(|v| v.code().eq_ignore_ascii_case(s))
    }

    /// This value, or the default where it is [`LegendPatchShape::Invalid`].
    pub fn kept(self) -> LegendPatchShape {
        if self == LegendPatchShape::Invalid { LegendPatchShape::default() } else { self }
    }

    /// Whether a save leaves it out: a rectangle, or a value that is not a name, which reads back
    /// as one.
    pub fn is_rectangle(&self) -> bool {
        self.kept() == LegendPatchShape::Rectangle
    }
}

impl Serialize for LegendPatchShape {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.kept().code())
    }
}

impl<'de> Deserialize<'de> for LegendPatchShape {
    /// A name as [`LegendPatchShape::from_name`] reads it; null as the default; anything else as
    /// `Invalid`, so the read never fails and `Layout::clamp` repairs and counts it.
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<LegendPatchShape, D::Error> {
        let v: Option<serde_json::Value> = Deserialize::deserialize(d)?;
        Ok(match v {
            None | Some(serde_json::Value::Null) => LegendPatchShape::default(),
            Some(serde_json::Value::String(s)) => LegendPatchShape::from_name(&s).unwrap_or(LegendPatchShape::Invalid),
            Some(_) => LegendPatchShape::Invalid,
        })
    }
}

/// How a legend draws the patch of a line row (#3736), within the patch's width and height.
///
/// `Invalid` is what a file's unknown name or wrong kind of value is read as; it is never kept:
/// [`Layout::clamp`] sends it to the default and counts the element, and a save leaves it out, as
/// it does the default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LegendLinePatch {
    /// Bent up and down within the patch's height.
    #[default]
    Zigzag,
    /// One horizontal stroke across the patch's width, at its middle.
    Straight,
    /// A value read from a file that is not a name; repaired to the default on load.
    #[doc(hidden)]
    Invalid,
}

impl LegendLinePatch {
    pub const ALL: [LegendLinePatch; 2] = [LegendLinePatch::Zigzag, LegendLinePatch::Straight];

    /// What the Format pane calls it.
    pub fn label(self) -> &'static str {
        match self {
            LegendLinePatch::Zigzag | LegendLinePatch::Invalid => "Zigzag",
            LegendLinePatch::Straight => "Straight",
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            LegendLinePatch::Zigzag | LegendLinePatch::Invalid => "zigzag",
            LegendLinePatch::Straight => "straight",
        }
    }

    /// `zigzag` or `straight` in any case, trimmed.
    pub fn from_name(s: &str) -> Option<LegendLinePatch> {
        let s = s.trim();
        LegendLinePatch::ALL.into_iter().find(|v| v.code().eq_ignore_ascii_case(s))
    }

    /// This value, or the default where it is [`LegendLinePatch::Invalid`].
    pub fn kept(self) -> LegendLinePatch {
        if self == LegendLinePatch::Invalid { LegendLinePatch::default() } else { self }
    }

    /// Whether a save leaves it out: a zigzag, or a value that is not a name, which reads back as
    /// one.
    pub fn is_zigzag(&self) -> bool {
        self.kept() == LegendLinePatch::Zigzag
    }
}

impl Serialize for LegendLinePatch {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.kept().code())
    }
}

impl<'de> Deserialize<'de> for LegendLinePatch {
    /// A name as [`LegendLinePatch::from_name`] reads it; null as the default; anything else as
    /// `Invalid`, so the read never fails and `Layout::clamp` repairs and counts it.
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<LegendLinePatch, D::Error> {
        let v: Option<serde_json::Value> = Deserialize::deserialize(d)?;
        Ok(match v {
            None | Some(serde_json::Value::Null) => LegendLinePatch::default(),
            Some(serde_json::Value::String(s)) => LegendLinePatch::from_name(&s).unwrap_or(LegendLinePatch::Invalid),
            Some(_) => LegendLinePatch::Invalid,
        })
    }
}

/// How many times their size a legend may draw its point symbols (#3736).
pub const LEGEND_POINT_SCALE: std::ops::RangeInclusive<f64> = 0.5..=4.0;

/// How many times the usual space a legend may leave between its rows (#3736).
pub const LEGEND_ROW_GAP: std::ops::RangeInclusive<f64> = 0.5..=3.0;

/// How large a legend draws its point symbols and how far apart its rows are (#3736).
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct LegendScaling {
    /// Its point symbols grow with its text, by its text size over [`LEGEND_TEXT_PT`]; else they
    /// keep the size the map draws them at.
    #[serde(skip_serializing_if = "is_default")]
    pub points_with_text: bool,
    /// How many times that size its point symbols are drawn at, within [`LEGEND_POINT_SCALE`].
    #[serde(skip_serializing_if = "is_once")]
    pub point_scale: f64,
    /// How many times the usual space its rows take, within [`LEGEND_ROW_GAP`].
    #[serde(skip_serializing_if = "is_once")]
    pub row_gap: f64,
    /// A value read from a file could not be read and was left as usual: [`Layout::clamp`] clears
    /// this, which counts the element as repaired.
    #[doc(hidden)]
    #[serde(skip)]
    pub damaged: bool,
}

fn is_once(times: &f64) -> bool {
    *times == 1.0
}

impl LegendScaling {
    pub const USUAL: LegendScaling = LegendScaling { points_with_text: false, point_scale: 1.0, row_gap: 1.0, damaged: false };

    /// These within their ranges, a value that is no number as usual.
    pub fn kept(self) -> LegendScaling {
        let within = |v: f64, r: std::ops::RangeInclusive<f64>| finite_or(v, 1.0).clamp(*r.start(), *r.end());
        LegendScaling {
            point_scale: within(self.point_scale, LEGEND_POINT_SCALE),
            row_gap: within(self.row_gap, LEGEND_ROW_GAP),
            damaged: false,
            ..self
        }
    }

    /// Whether a save leaves it out: it draws a legend as legends always were.
    pub fn is_usual(&self) -> bool {
        self.kept() == LegendScaling::USUAL
    }

    /// How many times the size the map draws them at its point symbols are drawn, in a legend whose
    /// text is `size` times the default.
    pub fn points(self, size: f32) -> f32 {
        self.point_scale as f32 * if self.points_with_text { size } else { 1.0 }
    }
}

impl Default for LegendScaling {
    fn default() -> Self {
        LegendScaling::USUAL
    }
}

/// A legend's scaling as a file holds it. What can't be read (a damaged file's) is as usual, so the
/// project opens, and marks it [`LegendScaling::damaged`].
pub(super) fn de_legend_scaling<'de, D: serde::Deserializer<'de>>(d: D) -> Result<LegendScaling, D::Error> {
    use serde_json::Value;
    let mut scaling = LegendScaling::USUAL;
    let mut values = match Value::deserialize(d)? {
        Value::Null => return Ok(scaling),
        Value::Object(values) => values,
        _ => return Ok(LegendScaling { damaged: true, ..scaling }),
    };
    match values.remove("points_with_text") {
        None | Some(Value::Null) => {}
        Some(Value::Bool(with)) => scaling.points_with_text = with,
        Some(_) => scaling.damaged = true,
    }
    for (key, times) in [("point_scale", &mut scaling.point_scale), ("row_gap", &mut scaling.row_gap)] {
        match values.remove(key).filter(|v| !v.is_null()).map(|v| v.as_f64()) {
            None => {}
            Some(Some(v)) => *times = v,
            Some(None) => scaling.damaged = true,
        }
    }
    scaling.damaged |= !values.is_empty();
    Ok(scaling)
}

/// Whether a legend shows each layer's name over the layer's classes.
///
/// `Invalid` is what a file's value that is not `true` or `false` is read as; it is never kept:
/// [`Layout::clamp`] sends it to the default and counts the element, and a save leaves it out, as
/// it does the default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LayerNames {
    /// Each layer's name over its classes.
    #[default]
    Shown,
    /// No name over a layer's classes.
    Hidden,
    /// A value read from a file that is not `true` or `false`; repaired to the default on load.
    #[doc(hidden)]
    Invalid,
}

impl LayerNames {
    /// Whether the names are shown: unless hidden, so a value that is neither reads as shown.
    pub fn shown(self) -> bool {
        self != LayerNames::Hidden
    }

    /// This value, or the default where it is [`LayerNames::Invalid`].
    pub fn kept(self) -> LayerNames {
        if self == LayerNames::Invalid { LayerNames::default() } else { self }
    }

    /// Whether a save leaves a legend's layer names out: shown, or a value that is not `true` or
    /// `false` ([`LayerNames::kept`]), which reads back as shown.
    pub fn is_shown(&self) -> bool {
        self.kept().shown()
    }

    pub fn from_shown(shown: bool) -> LayerNames {
        if shown { LayerNames::Shown } else { LayerNames::Hidden }
    }
}

impl Serialize for LayerNames {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bool(self.kept().shown())
    }
}

impl<'de> Deserialize<'de> for LayerNames {
    /// `true` or `false`; null as the default; anything else (a name, a number, a list) as
    /// `Invalid`, so the read never fails and `Layout::clamp` repairs and counts it.
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<LayerNames, D::Error> {
        let v: Option<serde_json::Value> = Deserialize::deserialize(d)?;
        Ok(match v {
            None | Some(serde_json::Value::Null) => LayerNames::default(),
            Some(serde_json::Value::Bool(shown)) => LayerNames::from_shown(shown),
            Some(_) => LayerNames::Invalid,
        })
    }
}

/// Whether a legend ends its rows in the number of features each stands for (#3237).
///
/// `Invalid` is what a file's value that is not `true` or `false` is read as; it is never kept:
/// [`Layout::clamp`] sends it to the default and counts the element, and a save leaves it out, as
/// it does the default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FeatureCounts {
    /// No numbers.
    #[default]
    Hidden,
    /// Each class row, and a one-symbol layer's row, ends in its number.
    Shown,
    /// A value read from a file that is not `true` or `false`; repaired to the default on load.
    #[doc(hidden)]
    Invalid,
}

impl FeatureCounts {
    /// Whether the numbers are shown: a value that is neither reads as hidden.
    pub fn shown(self) -> bool {
        self == FeatureCounts::Shown
    }

    /// This value, or the default where it is [`FeatureCounts::Invalid`].
    pub fn kept(self) -> FeatureCounts {
        if self == FeatureCounts::Invalid { FeatureCounts::default() } else { self }
    }

    /// Whether a save leaves a legend's counts out: hidden, or a value that is not `true` or
    /// `false`, which reads back as hidden.
    pub fn is_hidden(&self) -> bool {
        !self.shown()
    }

    /// The setting a `"showCounts"` of `shown` gives: on, or off, which a save leaves out.
    pub fn from_shown(shown: bool) -> FeatureCounts {
        if shown { FeatureCounts::Shown } else { FeatureCounts::Hidden }
    }
}

impl Serialize for FeatureCounts {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bool(self.shown())
    }
}

impl<'de> Deserialize<'de> for FeatureCounts {
    /// `true` or `false`; null as the default; anything else (a name, a number, a list) as
    /// `Invalid`, so the read never fails and `Layout::clamp` repairs and counts it.
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<FeatureCounts, D::Error> {
        let v: Option<serde_json::Value> = Deserialize::deserialize(d)?;
        Ok(match v {
            None | Some(serde_json::Value::Null) => FeatureCounts::default(),
            Some(serde_json::Value::Bool(shown)) => FeatureCounts::from_shown(shown),
            Some(_) => FeatureCounts::Invalid,
        })
    }
}

/// The most columns a legend lays its rows in.
pub const MAX_LEGEND_COLUMNS: usize = 6;

/// The most columns a reader without `layout-legend-fit` lays a legend in.
pub const LEGEND_COLUMNS_BEFORE_FIT: usize = 3;

pub(super) fn one_column() -> usize {
    1
}

/// A legend's columns as they are drawn and kept: 1 to [`MAX_LEGEND_COLUMNS`]. The one reader for
/// the range, so a layout's repair, its capability check and the drawing agree.
pub fn legend_columns_in_range(columns: usize) -> usize {
    columns.clamp(1, MAX_LEGEND_COLUMNS)
}

pub(super) fn is_one_column(columns: &usize) -> bool {
    *columns == 1
}
