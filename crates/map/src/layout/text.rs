//! Text options: alignment, font, case, spacing and the usual sizes.

use super::*;

/// How far a layout element's halo reaches beyond its letters unless set, in points.
pub const TEXT_HALO_PT: f64 = 1.0;

/// The halo behind a layout element's text (#3633), as a map label's. Off, it keeps its colour
/// and width.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct TextHalo {
    pub on: bool,
    /// None picks one that stands out from the text ([`crate::symbology::auto_halo`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<Rgba>,
    /// Points beyond the letters, within [`crate::symbology::HALO_WIDTH`].
    pub width: f64,
    /// A value read from a file could not be read and was left at its default, or was a width
    /// brought into range: [`Layout::clamp`] clears this and counts the element in
    /// [`LayoutRepairs::halos_unread`].
    #[doc(hidden)]
    #[serde(skip)]
    pub damaged: bool,
}

impl Default for TextHalo {
    fn default() -> Self {
        TextHalo { on: false, color: None, width: TEXT_HALO_PT, damaged: false }
    }
}

impl TextHalo {
    /// The colour and width drawn behind text of colour `text`; `None` when nothing shows. Clear
    /// text takes none, rather than showing as a halo alone.
    pub fn drawn(&self, text: Rgba) -> Option<(Rgba, f64)> {
        let color = self.color.unwrap_or_else(|| crate::symbology::auto_halo(text));
        (self.on && self.width > 0.0 && color.a() > 0 && text.a() > 0).then_some((color, self.width))
    }
}

/// An element's halo as a file holds it. What can't be read (a damaged file's) is left at its
/// default and a width past its range brought into it, so the project opens, and marks it
/// [`TextHalo::damaged`].
pub(super) fn de_text_halo<'de, D: serde::Deserializer<'de>>(d: D) -> Result<TextHalo, D::Error> {
    de_halo_over(d, TextHalo::default())
}

/// [`de_text_halo`] for an element whose halo is `base` unless the file says otherwise.
pub(super) fn de_halo_over<'de, D: serde::Deserializer<'de>>(d: D, base: TextHalo) -> Result<TextHalo, D::Error> {
    use serde_json::Value;
    let mut halo = base;
    let mut values = match Value::deserialize(d)? {
        Value::Null => return Ok(halo),
        Value::Object(values) => values,
        _ => return Ok(TextHalo { damaged: true, ..halo }),
    };
    match values.remove("on") {
        None | Some(Value::Null) => {}
        Some(Value::Bool(on)) => halo.on = on,
        Some(_) => halo.damaged = true,
    }
    // "" is the automatic colour, as the commands take it.
    if let Some(color) = values.remove("color").filter(|c| !c.is_null() && c.as_str().is_none_or(|c| !c.trim().is_empty())) {
        halo.color = serde_json::from_value(color).ok();
        halo.damaged |= halo.color.is_none();
    }
    if let Some(width) = values.remove("width").filter(|w| !w.is_null()) {
        let range = crate::symbology::HALO_WIDTH;
        match width.as_f64() {
            Some(width) => {
                halo.width = width.clamp(*range.start(), *range.end());
                halo.damaged |= halo.width != width;
            }
            None => halo.damaged = true,
        }
    }
    // An unknown key is left out of what is saved again, so it counts as damage too.
    halo.damaged |= !values.is_empty();
    Ok(halo)
}

/// How one level of a legend's texts is drawn (#3676); unset, as that level always has been.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct LegendLevel {
    /// None keeps the level's own weight: bold for the title and the names over classes, regular
    /// for a one-symbol layer's name and for the class labels.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bold: Option<bool>,
    /// None draws it in the legend's ink.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<Rgba>,
    /// How many times its usual size it is drawn at, within [`LEGEND_LEVEL_SIZE`]; None once.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<f64>,
}

/// The sizes a legend's level may be drawn at, in times its usual one (#3676).
pub const LEGEND_LEVEL_SIZE: std::ops::RangeInclusive<f64> = 0.5..=3.0;

impl LegendLevel {
    /// The size a level keeps for `size` times its usual one: none for 1, which is the usual.
    pub fn own_size(size: f64) -> Option<f64> {
        (size != 1.0).then_some(size)
    }

    /// How many times its usual size the level's text is drawn at.
    pub fn factor(self) -> f32 {
        self.size.map_or(1.0, |s| s as f32)
    }

    /// How many times its usual height the level's rows take: a larger text's grow with it, a
    /// smaller one's keep theirs.
    pub fn row_factor(self) -> f32 {
        self.factor().max(1.0)
    }
}

/// A legend's levels of text (#3676): its title, its layers' names and its classes' labels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct LegendStyles {
    #[serde(skip_serializing_if = "is_default")]
    pub title: LegendLevel,
    #[serde(skip_serializing_if = "is_default")]
    pub layer: LegendLevel,
    #[serde(skip_serializing_if = "is_default")]
    pub label: LegendLevel,
    /// A value read from a file could not be read and was left unset: [`Layout::clamp`] clears
    /// this and counts the legend in [`LayoutRepairs::styles_unread`].
    #[doc(hidden)]
    #[serde(skip)]
    pub damaged: bool,
}

impl LegendStyles {
    /// Brings each level's size into [`LEGEND_LEVEL_SIZE`].
    pub(super) fn clamp_sizes(&mut self) {
        for level in [&mut self.title, &mut self.layer, &mut self.label] {
            level.size = level.size.map(|s| s.clamp(*LEGEND_LEVEL_SIZE.start(), *LEGEND_LEVEL_SIZE.end()));
        }
    }
}

/// A legend's levels as a file holds them. What can't be read (a damaged file's) is unset, so the
/// project opens, and marks them [`LegendStyles::damaged`].
pub(super) fn de_legend_styles<'de, D: serde::Deserializer<'de>>(d: D) -> Result<LegendStyles, D::Error> {
    use serde_json::Value;
    let mut styles = LegendStyles::default();
    let levels = match Value::deserialize(d)? {
        Value::Null => return Ok(styles),
        Value::Object(levels) => levels,
        _ => return Ok(LegendStyles { damaged: true, ..styles }),
    };
    let LegendStyles { title, layer, label, damaged } = &mut styles;
    let named = [("title", title), ("layer", layer), ("label", label)];
    // A key not read here, at either depth, is a value left out too: the file's own count of
    // unknown keys doesn't look under a value read as this one is.
    *damaged |= levels.keys().any(|k| named.iter().all(|(key, _)| key != k));
    for (key, level) in named {
        let mut values = match levels.get(key) {
            None | Some(Value::Null) => continue,
            Some(Value::Object(values)) => values.clone(),
            Some(_) => {
                *damaged = true;
                continue;
            }
        };
        match values.remove("bold") {
            None | Some(Value::Null) => {}
            Some(Value::Bool(bold)) => level.bold = Some(bold),
            Some(_) => *damaged = true,
        }
        if let Some(size) = values.remove("size").filter(|s| !s.is_null()) {
            match size.as_f64() {
                Some(size) => level.size = LegendLevel::own_size(size),
                None => *damaged = true,
            }
        }
        if let Some(color) = values.remove("color").filter(|c| !c.is_null()) {
            level.color = serde_json::from_value(color).ok();
            *damaged |= level.color.is_none();
        }
        *damaged |= !values.is_empty();
    }
    Ok(styles)
}

/// Where a text element's lines sit across it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TextAlign {
    #[default]
    Left,
    Center,
    Right,
}

impl TextAlign {
    pub const ALL: [TextAlign; 3] = [TextAlign::Left, TextAlign::Center, TextAlign::Right];

    pub fn code(self) -> &'static str {
        match self {
            TextAlign::Left => "left",
            TextAlign::Center => "center",
            TextAlign::Right => "right",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            TextAlign::Left => "Left",
            TextAlign::Center => "Center",
            TextAlign::Right => "Right",
        }
    }

    pub fn from_name(s: &str) -> Option<TextAlign> {
        let s = s.trim();
        TextAlign::ALL
            .into_iter()
            .find(|v| v.code().eq_ignore_ascii_case(s))
            .or(s.eq_ignore_ascii_case("centre").then_some(TextAlign::Center))
    }
}

/// The family a text element is drawn in (#517): a generic one, not a file, so a project opens
/// anywhere and each machine draws it in a face it has.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FontFamily {
    /// The interface's sans-serif. Saved as the other layout enums are (`Sans`, as `TextAlign`
    /// saves `Center`); the command's lowercase names are read too, so a layout written by hand
    /// with `"font": "sans"` imports.
    #[default]
    #[serde(alias = "sans", alias = "sans-serif")]
    Sans,
    /// An installed serif (Georgia, Times, Noto Serif…); the sans where there is none.
    #[serde(alias = "serif")]
    Serif,
}

impl FontFamily {
    pub const ALL: [FontFamily; 2] = [FontFamily::Sans, FontFamily::Serif];

    pub fn code(self) -> &'static str {
        match self {
            FontFamily::Sans => "sans",
            FontFamily::Serif => "serif",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            FontFamily::Sans => "Sans-serif",
            FontFamily::Serif => "Serif",
        }
    }

    /// `sans` or `serif` (`sans-serif` too), in any case.
    pub fn from_name(s: &str) -> Option<FontFamily> {
        let s = s.trim();
        FontFamily::ALL
            .into_iter()
            .find(|v| v.code().eq_ignore_ascii_case(s))
            .or(s.eq_ignore_ascii_case("sans-serif").then_some(FontFamily::Sans))
    }
}

pub(super) fn is_sans(f: &FontFamily) -> bool {
    *f == FontFamily::Sans
}

/// The most letter spacing a text element takes, either way (points).
pub const MAX_LETTER_SPACING: f64 = 50.0;
pub const MIN_LETTER_SPACING: f64 = -5.0;

pub(super) fn is_left(a: &TextAlign) -> bool {
    *a == TextAlign::Left
}

/// Where a text element's block of lines sits down its box.
///
/// `Invalid` is what a file's unknown name or wrong kind of value is read as; it is never kept:
/// [`Layout::clamp`] sends it to the default and counts the element, and a save writes the
/// default's name for it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextVAlign {
    /// From the top of the box.
    #[default]
    Top,
    /// Centred in the box.
    Middle,
    /// Down to the bottom of the box.
    Bottom,
    /// A value read from a file that is not a name; repaired to the default on load.
    #[doc(hidden)]
    Invalid,
}

impl TextVAlign {
    pub const ALL: [TextVAlign; 3] = [TextVAlign::Top, TextVAlign::Middle, TextVAlign::Bottom];

    pub fn code(self) -> &'static str {
        match self {
            TextVAlign::Top | TextVAlign::Invalid => "top",
            TextVAlign::Middle => "middle",
            TextVAlign::Bottom => "bottom",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            TextVAlign::Top | TextVAlign::Invalid => "Top",
            TextVAlign::Middle => "Middle",
            TextVAlign::Bottom => "Bottom",
        }
    }

    /// `top`, `middle` or `bottom` in any case, trimmed; `center` and `centre` read as middle.
    pub fn from_name(s: &str) -> Option<TextVAlign> {
        let s = s.trim();
        TextVAlign::ALL
            .into_iter()
            .find(|v| v.code().eq_ignore_ascii_case(s))
            .or((s.eq_ignore_ascii_case("centre") || s.eq_ignore_ascii_case("center")).then_some(TextVAlign::Middle))
    }

    /// This value, or the default where it is [`TextVAlign::Invalid`].
    pub fn kept(self) -> TextVAlign {
        if self == TextVAlign::Invalid { TextVAlign::default() } else { self }
    }
}

impl Serialize for TextVAlign {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.kept().code())
    }
}

impl<'de> Deserialize<'de> for TextVAlign {
    /// A name as [`TextVAlign::from_name`] reads it; null as the default; anything else (an
    /// unknown name, a number, a list) as `Invalid`, so the read never fails and `Layout::clamp`
    /// repairs and counts it.
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<TextVAlign, D::Error> {
        let v: Option<serde_json::Value> = Deserialize::deserialize(d)?;
        Ok(match v {
            None | Some(serde_json::Value::Null) => TextVAlign::default(),
            Some(serde_json::Value::String(s)) => TextVAlign::from_name(&s).unwrap_or(TextVAlign::Invalid),
            Some(_) => TextVAlign::Invalid,
        })
    }
}

/// Whether a save leaves a text's block alignment out: the top, or a value that is not a name
/// ([`TextVAlign::kept`]), which reads back as the top.
pub(super) fn is_top(v: &TextVAlign) -> bool {
    v.kept() == TextVAlign::Top
}

/// The case a text element is drawn in.
///
/// `Invalid` is what a file's unknown name or wrong kind of value is read as; it is never kept:
/// [`Layout::clamp`] sends it to the default and counts the element, and a save writes the
/// default's name for it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextCase {
    /// As typed.
    #[default]
    None,
    /// All upper case.
    Upper,
    /// All lower case.
    Lower,
    /// A value read from a file that is not a name; repaired to the default on load.
    #[doc(hidden)]
    Invalid,
}

impl TextCase {
    pub const ALL: [TextCase; 3] = [TextCase::None, TextCase::Upper, TextCase::Lower];

    pub fn code(self) -> &'static str {
        match self {
            TextCase::None | TextCase::Invalid => "none",
            TextCase::Upper => "upper",
            TextCase::Lower => "lower",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            TextCase::None | TextCase::Invalid => "As typed",
            TextCase::Upper => "Upper case",
            TextCase::Lower => "Lower case",
        }
    }

    /// `none`, `upper` or `lower` in any case, trimmed.
    pub fn from_name(s: &str) -> Option<TextCase> {
        let s = s.trim();
        TextCase::ALL.into_iter().find(|v| v.code().eq_ignore_ascii_case(s))
    }

    /// This value, or the default where it is [`TextCase::Invalid`].
    pub fn kept(self) -> TextCase {
        if self == TextCase::Invalid { TextCase::default() } else { self }
    }

    /// `s` in this case (full Unicode case mapping: `ß` is `SS` in upper case).
    pub fn apply(self, s: String) -> String {
        match self.kept() {
            TextCase::Upper => s.to_uppercase(),
            TextCase::Lower => s.to_lowercase(),
            _ => s,
        }
    }
}

impl Serialize for TextCase {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.kept().code())
    }
}

impl<'de> Deserialize<'de> for TextCase {
    /// A name as [`TextCase::from_name`] reads it; null as the default; anything else as
    /// `Invalid`, so the read never fails and `Layout::clamp` repairs and counts it.
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<TextCase, D::Error> {
        let v: Option<serde_json::Value> = Deserialize::deserialize(d)?;
        Ok(match v {
            None | Some(serde_json::Value::Null) => TextCase::default(),
            Some(serde_json::Value::String(s)) => TextCase::from_name(&s).unwrap_or(TextCase::Invalid),
            Some(_) => TextCase::Invalid,
        })
    }
}

/// Whether a save leaves a text's case out: as typed, or a value that is not a name
/// ([`TextCase::kept`]), which reads back as typed.
pub(super) fn is_no_case(v: &TextCase) -> bool {
    v.kept() == TextCase::None
}

/// The widths a layout text's outline may have, in points (#3459).
pub const TEXT_OUTLINE_WIDTH: std::ops::RangeInclusive<f64> = 0.1..=5.0;

/// The width of a layout text's outline unless set, in points (#3459).
pub const TEXT_OUTLINE_PT: f64 = 0.5;

/// The line drawn along the edge of each of a layout text's letters (#3459), centred on it with
/// round joins.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct TextOutline {
    pub color: Rgba,
    /// In points, within [`TEXT_OUTLINE_WIDTH`].
    pub width: f64,
    /// A file's colour that couldn't be read ([`de_text_outline`]): [`Layout::clamp`] gives the
    /// outline its text's colour and counts the element.
    #[doc(hidden)]
    #[serde(skip)]
    pub color_unread: bool,
}

impl TextOutline {
    pub fn new(color: Rgba, width: f64) -> TextOutline {
        TextOutline { color, width, color_unread: false }
    }

    /// This outline with its width brought into [`TEXT_OUTLINE_WIDTH`]; one that isn't a number
    /// takes [`TEXT_OUTLINE_PT`].
    pub fn in_range(self) -> TextOutline {
        let width = if self.width.is_finite() { self.width } else { TEXT_OUTLINE_PT };
        TextOutline { width: width.clamp(*TEXT_OUTLINE_WIDTH.start(), *TEXT_OUTLINE_WIDTH.end()), ..self }
    }
}

/// A text's outline as a file holds it, so a damaged one doesn't stop the project opening: a
/// colour that can't be read is marked [`TextOutline::color_unread`], and a width that isn't a
/// number is read as NaN, both repaired by [`Layout::clamp`]. Anything but an object or `null` is
/// an outline whose colour and width are both unread.
pub(super) fn de_text_outline<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<TextOutline>, D::Error> {
    use serde_json::Value;
    let values = match Value::deserialize(d)? {
        Value::Null => return Ok(None),
        Value::Object(values) => values,
        _ => serde_json::Map::new(),
    };
    let color = values.get("color").and_then(|c| Rgba::deserialize(c).ok());
    let width = values.get("width").and_then(Value::as_f64).unwrap_or(f64::NAN);
    Ok(Some(TextOutline { color: color.unwrap_or(Rgba::rgb(0, 0, 0)), width, color_unread: color.is_none() }))
}

/// The spacings a layout text's hatch may have between its lines' centres, in points (#3459).
pub const TEXT_HATCH_SPACING: std::ops::RangeInclusive<f64> = 0.1..=20.0;

/// The widths a layout text's hatch lines may have, in points (#3459).
pub const TEXT_HATCH_WIDTH: std::ops::RangeInclusive<f64> = 0.05..=5.0;

/// Parallel lines in a layout text's colour inside each of its letters (#3459), as a copper plate
/// shades engraved capitals.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct TextHatch {
    /// Degrees from the baseline, counter-clockwise: 0 is level, 45 rises to the right. Kept in
    /// 0 to 180, the lines being the same either way round.
    pub angle: f64,
    /// Points between the lines' centres; unset, 0.9 at 30 points and in step with the text's size.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spacing: Option<f64>,
    /// The lines' width in points; unset, 0.35 at 30 points and in step with the text's size.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<f64>,
}

impl TextHatch {
    /// The spacing and width drawn at `size` points, each the set one or the one in step with the
    /// size, in range; the spacing never under the width, which would fill the letters.
    pub fn drawn(self, size: f64) -> (f64, f64) {
        let pick = |set: Option<f64>, at30: f64, range: &std::ops::RangeInclusive<f64>| {
            set.filter(|v| v.is_finite()).unwrap_or(at30 * size / 30.0).clamp(*range.start(), *range.end())
        };
        let width = pick(self.width, 0.35, &TEXT_HATCH_WIDTH);
        (pick(self.spacing, 0.9, &TEXT_HATCH_SPACING).max(width), width)
    }

    /// This hatch as a file may give it, made good for a text of `size` points: an angle that
    /// isn't a number level, any other turned into 0 to 180; a spacing or width that isn't a
    /// number unset, any other brought into range; and a spacing under the width raised to it.
    pub fn in_range(self, size: f64) -> TextHatch {
        let angle = if self.angle.is_finite() { TextHatch::turned(self.angle) } else { 0.0 };
        let kept = |v: Option<f64>, range: &std::ops::RangeInclusive<f64>| {
            v.filter(|v| v.is_finite()).map(|v| v.clamp(*range.start(), *range.end()))
        };
        let hatch = TextHatch { angle, spacing: kept(self.spacing, &TEXT_HATCH_SPACING), width: kept(self.width, &TEXT_HATCH_WIDTH) };
        let (spacing, width) = hatch.drawn(size);
        // `drawn` raised a spacing under the width: kept so, as it is drawn.
        let under = hatch.spacing.unwrap_or(0.9 * size / 30.0).clamp(*TEXT_HATCH_SPACING.start(), *TEXT_HATCH_SPACING.end()) < width;
        TextHatch { spacing: if under { Some(spacing) } else { hatch.spacing }, ..hatch }
    }

    /// The angle `degrees` (a number) any way round, turned into 0 to 180: 180 itself, as a tiny
    /// negative one rounds to, is 0.
    pub fn turned(degrees: f64) -> f64 {
        let a = degrees.rem_euclid(180.0);
        if a >= 180.0 { 0.0 } else { a }
    }

    /// A hatch as a file holds it: what can't be read is marked so [`Layout::clamp`] repairs and
    /// counts it (an angle that isn't a number as NaN, a spacing or width as `Some(NaN)`).
    fn read(values: &serde_json::Map<String, serde_json::Value>) -> TextHatch {
        let number = |k: &str| values.get(k).filter(|v| !v.is_null()).map(|v| v.as_f64().unwrap_or(f64::NAN));
        TextHatch { angle: number("angle").unwrap_or(0.0), spacing: number("spacing"), width: number("width") }
    }
}

/// Whether a layout text of `color`, filled as `fill`, with `outline` puts anything on the page:
/// its letters' ink when they are filled, or an outline round them that shows.
pub fn text_shows(color: Rgba, fill: TextFill, outline: Option<TextOutline>) -> bool {
    (fill != TextFill::None && color.a() > 0) || outline.is_some_and(|o| o.color.a() > 0)
}

/// What fills a layout text's letters (#3459).
///
/// `Invalid` is what a file's unknown name or wrong kind of value is read as; it is never kept:
/// [`Layout::clamp`] sends it to the default and counts the element, and a save writes the
/// default's name for it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum TextFill {
    /// The text's colour.
    #[default]
    Solid,
    /// Nothing: only the outline shows.
    None,
    /// Lines in the text's colour inside the letters.
    Hatch(TextHatch),
    /// A value read from a file that is not a name; repaired to the default on load.
    #[doc(hidden)]
    Invalid,
}

impl TextFill {
    pub const ALL: [TextFill; 3] = [TextFill::Solid, TextFill::None, TextFill::Hatch(TextHatch { angle: 0.0, spacing: None, width: None })];

    pub fn code(self) -> &'static str {
        match self {
            TextFill::Solid | TextFill::Invalid => "solid",
            TextFill::None => "none",
            TextFill::Hatch(_) => "hatch",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            TextFill::Solid | TextFill::Invalid => "Solid",
            TextFill::None => "None",
            TextFill::Hatch(_) => "Hatch",
        }
    }

    /// `solid`, `none` or `hatch` (a level hatch in step with the text's size) in any case,
    /// trimmed.
    pub fn from_name(s: &str) -> Option<TextFill> {
        let s = s.trim();
        TextFill::ALL.into_iter().find(|v| v.code().eq_ignore_ascii_case(s))
    }

    /// This value, or the default where it is [`TextFill::Invalid`].
    pub fn kept(self) -> TextFill {
        if self == TextFill::Invalid { TextFill::default() } else { self }
    }
}

impl Serialize for TextFill {
    /// A name, or a hatch as `{"hatch": {"angle", "spacing", "width"}}`.
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            TextFill::Hatch(h) => {
                use serde::ser::SerializeMap;
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry("hatch", h)?;
                map.end()
            }
            f => serializer.serialize_str(f.kept().code()),
        }
    }
}

impl<'de> Deserialize<'de> for TextFill {
    /// A name as [`TextFill::from_name`] reads it; null as the default; `{"hatch": {...}}` as a
    /// hatch, read as far as it can be; anything else as `Invalid`, so the read never fails and
    /// `Layout::clamp` repairs and counts it.
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<TextFill, D::Error> {
        let v: Option<serde_json::Value> = Deserialize::deserialize(d)?;
        Ok(match v {
            None | Some(serde_json::Value::Null) => TextFill::default(),
            Some(serde_json::Value::String(s)) => TextFill::from_name(&s).unwrap_or(TextFill::Invalid),
            Some(serde_json::Value::Object(o)) => match (o.len(), o.get("hatch")) {
                // A key a hatch doesn't have makes it `Invalid`, repaired and counted, not dropped unsaid.
                (1, Some(serde_json::Value::Object(h))) if h.keys().all(|k| matches!(k.as_str(), "angle" | "spacing" | "width")) => {
                    TextFill::Hatch(TextHatch::read(h))
                }
                (1, Some(serde_json::Value::Null)) => TextFill::Hatch(TextHatch::default()),
                _ => TextFill::Invalid,
            },
            Some(_) => TextFill::Invalid,
        })
    }
}

/// Whether a save leaves a text's fill out: solid, or a value that is not a name
/// ([`TextFill::kept`]), which reads back as solid.
pub(super) fn is_solid_fill(v: &TextFill) -> bool {
    v.kept() == TextFill::Solid
}

/// The usual spacing between a text's lines, as a multiple of it.
pub const LINE_SPACING: f64 = 1.0;
/// The tightest and widest a text's line spacing may be, as multiples of the usual.
pub const MIN_LINE_SPACING: f64 = 0.5;
pub const MAX_LINE_SPACING: f64 = 3.0;

pub(super) fn line_spacing() -> f64 {
    LINE_SPACING
}

/// Whether a save leaves a text's line spacing out: the usual, or one not finite, which
/// [`line_spacing_in_range`] reads as the usual.
pub(super) fn is_line_spacing(v: &f64) -> bool {
    !v.is_finite() || *v == LINE_SPACING
}

/// A text's line spacing as it is drawn and kept: the usual one ([`LINE_SPACING`]) when it is not
/// a finite number, else clamped to [`MIN_LINE_SPACING`]..=[`MAX_LINE_SPACING`]. The one reader
/// for the range, so a layout's repair, its capability check and the page agree.
pub fn line_spacing_in_range(v: f64) -> f64 {
    finite_or(v, LINE_SPACING).clamp(MIN_LINE_SPACING, MAX_LINE_SPACING)
}

/// A text's line spacing as a file holds it: a number as it is (out of range is for
/// `Layout::clamp`), null as the usual, anything else (a string, a flag, a list, an object) as NaN,
/// which `Layout::clamp` brings back to the usual and counts.
pub(super) fn de_line_spacing<'de, D: serde::Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    let v: Option<serde_json::Value> = Deserialize::deserialize(d)?;
    Ok(match v {
        None | Some(serde_json::Value::Null) => LINE_SPACING,
        Some(serde_json::Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(_) => f64::NAN,
    })
}

/// A legend's text size until it is set (#2581), in points: its layers' names, as legends have
/// always drawn them. Its classes' labels and subtitle are drawn at 17/18 of it (#4210).
pub const LEGEND_TEXT_PT: f64 = 9.0;
/// A scale bar's labels' size until it is set (#2581), in points, as scale bars have always
/// drawn them.
pub const SCALE_BAR_TEXT_PT: f64 = 8.0;
/// A grid's labels' size until it is set (#2581), in points, as grids have always drawn them.
pub const GRID_LABEL_PT: f64 = 8.0;
/// The sizes a legend's, a scale bar's or a grid's text takes, in points (#2581).
pub const LAYOUT_TEXT_SIZE: std::ops::RangeInclusive<f64> = 4.0..=100.0;

/// A legend's, scale bar's or grid's text size kept within [`LAYOUT_TEXT_SIZE`], its `default`
/// when it is no number: what a layout opened and the drawing take, so they agree (a command
/// refuses one out of range).
pub fn layout_text_in_range(pt: f64, default: f64) -> f64 {
    finite_or(pt, default).clamp(*LAYOUT_TEXT_SIZE.start(), *LAYOUT_TEXT_SIZE.end())
}

/// How many times its `default` a text of `pt` points is drawn, `pt` brought into range as
/// [`layout_text_in_range`] does: what a legend's rows, a scale bar's or a grid's labels and
/// their room are scaled by (#2581).
pub fn layout_text_scale(pt: f64, default: f64) -> f64 {
    layout_text_in_range(pt, default) / default
}

pub(super) fn legend_text_pt() -> f64 {
    LEGEND_TEXT_PT
}

pub(super) fn is_legend_text_pt(size: &f64) -> bool {
    *size == LEGEND_TEXT_PT
}

/// A table's text, in points, unless set.
pub const TABLE_TEXT_PT: f64 = 8.0;

/// A table's columns' width, in layout points, at [`TABLE_TEXT_PT`]; in proportion at another size.
pub const TABLE_COLUMN_PT: f64 = 90.0;

/// A table column's width in millimetres at text size `pt`, held within a layout's text sizes.
pub fn table_column_mm(pt: f64) -> f64 {
    TABLE_COLUMN_PT * layout_text_in_range(pt, TABLE_TEXT_PT) / TABLE_TEXT_PT / super::PT_PER_MM
}

pub(super) fn table_text_pt() -> f64 {
    TABLE_TEXT_PT
}

pub(super) fn is_table_text_pt(size: &f64) -> bool {
    *size == TABLE_TEXT_PT
}

/// A colorbar's labels, in points, unless set.
pub const COLORBAR_TEXT_PT: f64 = 8.0;

pub(super) fn colorbar_text_pt() -> f64 {
    COLORBAR_TEXT_PT
}

pub(super) fn is_colorbar_text_pt(size: &f64) -> bool {
    *size == COLORBAR_TEXT_PT
}

pub(super) fn scale_bar_text_pt() -> f64 {
    SCALE_BAR_TEXT_PT
}

pub(super) fn is_scale_bar_text_pt(size: &f64) -> bool {
    *size == SCALE_BAR_TEXT_PT
}

pub(super) fn grid_label_pt() -> f64 {
    GRID_LABEL_PT
}

pub(super) fn is_grid_label_pt(size: &f64) -> bool {
    *size == GRID_LABEL_PT
}

/// The most characters a layout text holds: a longer one is cut when a layout is read.
pub const MAX_TEXT_CHARS: usize = 5000;

/// The most characters the title of a legend, a colour bar or a chart holds: a command refuses a
/// longer one, and one in a file is cut when a layout is read.
pub const MAX_TITLE_CHARS: usize = 200;

/// `text` cut to its first `most` characters; whether it was longer.
pub(super) fn cut_to(text: &mut String, most: usize) -> bool {
    let end = text.char_indices().nth(most).map_or(text.len(), |(i, _)| i);
    let cut = end < text.len();
    text.truncate(end);
    cut
}

/// Simple unit-square ring. Keep the invariant for file and command input alike.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(transparent)]
pub struct FlowPolygon(Vec<(f64, f64)>);

impl FlowPolygon {
    pub const MAX: usize = 128;

    pub fn new(mut p: Vec<(f64, f64)>) -> Result<Self, &'static str> {
        if p.len() > 3 && p.first() == p.last() {
            p.pop();
        }
        if p.len() > Self::MAX || !flow_valid(&p) {
            return Err("flowPolygon needs 3 to 128 distinct [u,v] corners in 0..1 forming a simple polygon without crossings");
        }
        Ok(Self(p))
    }

    pub(super) fn contains(&self, (x, y): (f64, f64)) -> bool {
        flow_edges(&self.0).filter(|&(a, b)| (a.1 > y) != (b.1 > y) && x < a.0 + (b.0 - a.0) * ((y - a.1) / (b.1 - a.1))).count() % 2 == 1
    }

    pub fn points(&self) -> &[(f64, f64)] {
        &self.0
    }
}

impl<'de> serde::Deserialize<'de> for FlowPolygon {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Ring;
        impl<'de> serde::de::Visitor<'de> for Ring {
            type Value = FlowPolygon;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a simple flowPolygon of [u,v] corners")
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<FlowPolygon, A::Error> {
                let mut p = Vec::new();
                while let Some(q) = seq.next_element::<(f64, f64)>()? {
                    if p.len() > FlowPolygon::MAX {
                        return Err(serde::de::Error::custom("flowPolygon exceeds 128 vertices"));
                    }
                    p.push(q);
                }
                FlowPolygon::new(p).map_err(serde::de::Error::custom)
            }
        }
        d.deserialize_seq(Ring)
    }
}

impl ElementKind {
    pub fn flow_polygon(&self) -> Option<&FlowPolygon> {
        if let Self::Text { flow_polygon, .. } = self { flow_polygon.as_ref() } else { None }
    }
}
fn flow_edges(p: &[(f64, f64)]) -> impl Iterator<Item = ((f64, f64), (f64, f64))> + '_ {
    p.iter().copied().zip(p.iter().copied().cycle().skip(1))
}

fn flow_turn(a: (f64, f64), b: (f64, f64), c: (f64, f64)) -> f64 {
    (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0)
}

fn flow_valid(p: &[(f64, f64)]) -> bool {
    if p.len() < 3 || p.iter().any(|&(x, y)| !(0.0..=1.).contains(&x) || !(0.0..=1.).contains(&y)) {
        return false;
    }
    for (i, (a, b)) in flow_edges(p).enumerate() {
        if a == b {
            return false;
        }
        for (j, (c, d)) in flow_edges(p).enumerate().skip(i + 1) {
            if j == i + 1 || (i == 0 && j + 1 == p.len()) {
                let (u, v, w) = if j == i + 1 { (a, b, d) } else { (c, d, b) };
                if flow_turn(u, v, w).abs() < 1e-14 && (u.0 - v.0) * (w.0 - v.0) + (u.1 - v.1) * (w.1 - v.1) >= 0. {
                    return false;
                }
                continue;
            }
            let apart = |a: f64, b: f64, c: f64, d: f64| a.max(b) < c.min(d) || c.max(d) < a.min(b);
            if apart(a.0, b.0, c.0, d.0) || apart(a.1, b.1, c.1, d.1) {
                continue;
            }
            if flow_turn(a, b, c) * flow_turn(a, b, d) <= 0. && flow_turn(c, d, a) * flow_turn(c, d, b) <= 0. {
                return false;
            }
        }
    }
    true
}
