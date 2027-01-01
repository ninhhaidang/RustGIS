//! A layer's symbol set per feature by expressions ([`crate::Layer::symbol_by`]): its size,
//! fill and outline colour, outline width and marker angle, each from an expression in the
//! language of [`rustgis_data::query`] (`"pop" / 1e6 + 4`, `CASE WHEN … END`,
//! `scale_linear(…)`). The text is stored; it is compiled against the layer's fields once per
//! drawing ([`Layer::styler`]), so a project never holds a parsed tree.

use crate::fills::{FillLayer, counted_if_read, kept_or_unread};
use crate::symbology::{LineGradient, LineStroke, Symbol};
use crate::{Layer, Rgba};
use rustgis_data::query::{self, Env, Expr};
use rustgis_data::{Dataset, Value};
use serde::{Deserialize, Serialize};

/// The largest marker size an expression gives, in points.
pub const MAX_SIZE: f32 = 400.0;
/// The widest outline an expression gives, in points.
pub const MAX_WIDTH: f32 = 100.0;

/// Expressions setting a layer's symbol per feature; none set: the renderer's symbol alone.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SymbolBy {
    /// The marker's size in points.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_text")]
    pub size: Option<String>,
    /// The fill colour (a point's marker, a polygon's inside): `'#rrggbb'`, a CSS colour or
    /// `'r,g,b[,a]'` as `color_rgb` gives it.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_text")]
    pub fill: Option<String>,
    /// The outline colour, a line's colour on a line layer.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_text")]
    pub stroke: Option<String>,
    /// The outline's width in points, a line's width on a line layer.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_text")]
    pub stroke_width: Option<String>,
    /// A point's marker turned by this angle in degrees clockwise, in place of
    /// [`Layer::marker_rotation`]'s (where it gives none, that one's).
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_text")]
    pub angle: Option<String>,
    /// The colour a line starts in, in place of [`LineGradient::from`] on every stroke that fades
    /// along it ([`LineStroke::fade`]); a stroke of one colour doesn't take it.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_text")]
    pub gradient_from: Option<String>,
    /// The colour a line ends in, as `gradient_from` has where it starts.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_text")]
    pub gradient_to: Option<String>,
}

impl SymbolBy {
    pub fn is_empty(&self) -> bool {
        self.texts().next().is_none()
    }

    /// Every expression set.
    pub fn texts(&self) -> impl Iterator<Item = &str> {
        [&self.size, &self.fill, &self.stroke, &self.stroke_width, &self.angle, &self.gradient_from, &self.gradient_to]
            .into_iter()
            .filter_map(|t| t.as_deref())
    }

    /// Whether an end of a line's gradient is set by an expression.
    pub fn sets_gradient(&self) -> bool {
        self.gradient_from.is_some() || self.gradient_to.is_some()
    }
}

/// How [`SizeBy`] grows a marker with its value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SizeScaling {
    /// The marker's area grows with the value (its size with the square root), as Proportional
    /// Symbols size theirs: a value twice another looks about twice as big.
    #[default]
    Area,
    /// The marker's size (its radius) grows in a straight line with the value, as MapLibre's
    /// `interpolate` sizes a circle.
    Radius,
}

impl SizeScaling {
    /// Its name in a command's parameters and result: `"area"` or `"radius"`.
    pub fn code(self) -> &'static str {
        match self {
            SizeScaling::Area => "area",
            SizeScaling::Radius => "radius",
        }
    }
    /// The scaling a command names, any case; `"linear"` is `Radius`.
    pub fn from_code(s: &str) -> Option<SizeScaling> {
        match s.trim().to_ascii_lowercase().as_str() {
            "area" => Some(SizeScaling::Area),
            "radius" | "linear" => Some(SizeScaling::Radius),
            _ => None,
        }
    }
}

/// A point layer's marker size from a numeric field, alongside the colours of its Unique Values or
/// Graduated Colors classes ([`crate::Layer::size_by`]): each feature keeps its class's symbol,
/// sized by its value. On a line layer it sets each line's width instead, under a single symbol
/// too (a stream network by its Strahler order, #3684). Values from `min` to `max` take sizes from
/// `min_size` to `max_size` ([`SizeBy::size`]); the field's values are only read, never changed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SizeBy {
    pub field: String,
    /// The value drawn at `min_size`; a smaller one is drawn at `min_size` too.
    pub min: f64,
    /// The value drawn at `max_size`; a larger one is drawn at `max_size` too.
    pub max: f64,
    /// The smallest marker size, in points.
    pub min_size: f32,
    /// The largest marker size, in points.
    pub max_size: f32,
    #[serde(default)]
    pub scaling: SizeScaling,
    /// The values its legend rows stand for, smallest first (#3388); none: `min`, the middle and
    /// `max`. At most [`MAX_LEGEND_VALUES`] are drawn.
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "de_legend_values")]
    pub legend_values: Vec<f64>,
}

/// The most values a legend of sizes or widths can be told to draw.
pub const MAX_LEGEND_VALUES: usize = 6;

/// Reads a legend's values as the command leaves them: smallest first, each once. Those past
/// [`MAX_LEGEND_VALUES`] are kept and not drawn, which opening the file says.
pub(crate) fn de_legend_values<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<f64>, D::Error> {
    let mut values = Vec::<f64>::deserialize(d)?;
    values.sort_by(f64::total_cmp);
    values.dedup();
    Ok(values)
}

/// The values chosen for a legend of sizes, of `own` as saved; `None` when none are, and the legend
/// draws the range's ends and middle.
pub(crate) fn chosen_values(own: &[f64]) -> Option<&[f64]> {
    (!own.is_empty()).then(|| own.get(..MAX_LEGEND_VALUES).unwrap_or(own))
}

impl SizeBy {
    /// The values the legend's rows stand for: those chosen, else the smallest, middle and largest.
    /// Without a range every feature is drawn at one size, so there is one row.
    fn row_values(&self) -> Vec<f64> {
        let mut values = match chosen_values(&self.legend_values) {
            _ if !self.max.gt(&self.min) => vec![self.min],
            Some(own) => own.to_vec(),
            None => vec![self.min, self.min / 2.0 + self.max / 2.0, self.max],
        };
        values.dedup();
        values
    }

    /// The marker size for a value: clamped to the range's ends, and with no range (`max` not
    /// above `min`) the size for the middle value (halfway by radius, `√0.5` of the way by area),
    /// as Proportional Symbols draw it.
    pub fn size(&self, v: f64) -> f32 {
        scaled_size(v, self.min, self.max, self.min_size, self.max_size, self.scaling).clamp(0.0, MAX_SIZE)
    }

    /// A line's width for a value, in points: the same as [`SizeBy::size`] (a line's width takes
    /// a marker's ends, up to [`MAX_SIZE`]); named for the line callers.
    pub fn width(&self, v: f64) -> f32 {
        self.size(v)
    }

    /// Whether it applies to `l`: a point layer whose colours come from Unique Values or Graduated
    /// Colors classes, or a line layer of a single symbol or those classes (its widths). Otherwise
    /// it is kept, unused, for when it does again.
    pub fn applies_to(l: &Layer) -> bool {
        use crate::Renderer;
        !l.graphics
            && match l.geometry_type() {
                rustgis_data::GeometryType::Point => matches!(l.renderer, Renderer::Unique { .. } | Renderer::Graduated { .. }),
                rustgis_data::GeometryType::Polyline => {
                    matches!(l.renderer, Renderer::Single(_) | Renderer::Unique { .. } | Renderer::Graduated { .. })
                }
                _ => false,
            }
    }

    /// Whether it sets line widths on `l` (a line layer) rather than marker sizes.
    pub fn sets_widths(l: &Layer) -> bool {
        !l.graphics && l.geometry_type() == rustgis_data::GeometryType::Polyline
    }

    /// Legend rows for a line layer's widths ([`SizeBy::row_values`]), each drawn
    /// as `like` (with its stacked `strokes`, whose widths that follow the symbol follow the row's)
    /// at the mapped width, labelled with the field. In the grey of "all other values" when `grey`
    /// (beside classes, the rows show widths, not classes: their strokes take it too), else in
    /// `like`'s own colour (a single symbol, whose one colour they show). A width of 0 draws nothing, as on the map.
    pub fn width_legend(&self, like: Symbol, strokes: &[LineStroke], grey: bool) -> Vec<crate::symbology::LegendEntry> {
        let like = if grey { Symbol { stroke: crate::symbology::OTHER_FILL, ..like } } else { like };
        self.row_values()
            .into_iter()
            .map(|v| crate::symbology::LegendEntry {
                label: format!("{} {}", self.field, crate::symbology::fmt_num(v)),
                symbol: no_width(Symbol { stroke_width: self.width(v), ..like }),
                // Drawn zero wide, the row draws no strokes either, as `Styler::strokes_for` does:
                // one stroke of no width and no colour, as an empty list is the layer's stack to
                // the legends that draw it (the Layers pane, a layout's legend).
                strokes: if self.width(v) == 0.0 {
                    vec![LineStroke { color: Some(Rgba([0, 0, 0, 0])), width: Some(0.0), markers: None, ..Default::default() }]
                } else {
                    strokes.iter().map(|st| if grey { LineStroke { color: None, gradient: None, ..*st } } else { *st }).collect()
                },
                fills: Vec::new(),
                fallback: false,
                count: None,
                sized: true,
                numbers_from: Some(self.field.len() + 1),
            })
            .collect()
    }

    /// Legend rows for the sizes ([`SizeBy::row_values`]), each drawn with `like`'s
    /// marks in the grey of "all other values" (deliberately, as the rows show sizes, not
    /// classes) and its mark stack at the mapped size and labelled with the field. Marks of a
    /// `like` sized 0 have nothing to scale against and stay as set.
    pub fn legend(&self, like: Symbol, strokes: &[LineStroke]) -> Vec<crate::symbology::LegendEntry> {
        let like = Symbol { fill: crate::symbology::OTHER_FILL, ..like };
        self.row_values()
            .into_iter()
            .map(|v| {
                let size = self.size(v);
                let k = if size == 0.0 {
                    0.0
                } else if like.size.is_finite() && like.size > 0.0 {
                    size / like.size
                } else {
                    1.0
                };
                crate::symbology::LegendEntry {
                    label: format!("{} {}", self.field, crate::symbology::fmt_num(v)),
                    symbol: hide_zero(Symbol { size, ..like }),
                    strokes: scaled_marks(strokes, k),
                    fills: Vec::new(),
                    fallback: false,
                    count: None,
                    sized: true,
                    numbers_from: Some(self.field.len() + 1),
                }
            })
            .collect()
    }
}

/// A point sized zero has no ink, even in render paths that clamp its geometry to one pixel.
fn hide_zero(sym: Symbol) -> Symbol {
    if sym.size != 0.0 {
        return sym;
    }
    // An image ignores the colours, so it gives way to a circle they hide.
    let marker = if matches!(sym.marker, crate::Marker::Picture(_)) { crate::Marker::Circle } else { sym.marker };
    Symbol { fill: Rgba([0, 0, 0, 0]), stroke: Rgba([0, 0, 0, 0]), stroke_width: 0.0, marker, ..sym }
}

/// A line drawn 0 wide has no ink, even in render paths that draw it a pixel wide.
fn no_width(sym: Symbol) -> Symbol {
    if sym.stroke_width != 0.0 {
        return sym;
    }
    Symbol { stroke: Rgba([0, 0, 0, 0]), ..sym }
}

/// Scales point marks and their offsets together, for both map drawing and size legends.
pub(crate) fn scaled_marks(strokes: &[LineStroke], k: f32) -> Vec<LineStroke> {
    strokes
        .iter()
        .map(|st| {
            let mut st = *st;
            st.offset *= k;
            if let Some(m) = &mut st.markers {
                m.size *= k;
                m.offset_along *= k;
            }
            if k == 0.0 {
                st.color = Some(Rgba([0, 0, 0, 0]));
                st.width = Some(0.0);
            }
            st.clamped()
        })
        .collect()
}

/// A size for `v` between `min_size` and `max_size` as it falls between `min` and `max`, by
/// `scaling`; values past an end take that end's size, and with no range (`max` not above `min`,
/// or one too wide to divide) the size for the middle value.
pub fn scaled_size(v: f64, min: f64, max: f64, min_size: f32, max_size: f32, scaling: SizeScaling) -> f32 {
    let width = max - min;
    let t = if max > min && width.is_finite() { (v - min) / width } else { 0.5 };
    let t = if t.is_nan() { 0.5 } else { t.clamp(0.0, 1.0) };
    let k = match scaling {
        SizeScaling::Area => t.sqrt(),
        SizeScaling::Radius => t,
    };
    min_size + (max_size - min_size) * k as f32
}

/// Reads an optional size mapping, refusing malformed settings instead of discarding them:
/// an unknown scaling mode may come from a newer writer and must not be lost on save.
pub fn de_size_by<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<SizeBy>, D::Error> {
    let by = Option::<SizeBy>::deserialize(d)?;
    if by.as_ref().is_some_and(|s| {
        s.field.is_empty()
            || !s.min.is_finite()
            || !s.max.is_finite()
            || !(s.max > s.min && (s.max - s.min).is_finite())
            || !(0.0..=MAX_SIZE).contains(&s.min_size)
            || !(0.0..=MAX_SIZE).contains(&s.max_size)
    }) {
        return Err(serde::de::Error::custom("invalid size_by field, value bounds or marker sizes"));
    }
    Ok(by)
}

/// Reads one expression leniently: text up to [`query::MAX_LEN`], blank or anything else none.
fn de_text<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(match serde_json::Value::deserialize(d)? {
        serde_json::Value::Null => None,
        serde_json::Value::String(s) if s.trim().is_empty() => None,
        serde_json::Value::String(s) if s.chars().count() <= query::MAX_LEN => Some(s),
        _ => kept_or_unread(true, None),
    })
}

/// Reads a layer's expressions leniently: a crafted file's that aren't are none, and the rest of
/// the layer still reads.
pub fn de_symbol_by<'de, D: serde::Deserializer<'de>>(d: D) -> Result<SymbolBy, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    let given = !v.is_null();
    Ok(kept_or_unread(given, counted_if_read(|| serde_json::from_value(v)).ok()).unwrap_or_default())
}

/// A layer's expressions compiled against its fields for one drawing.
#[derive(Clone, Debug)]
struct Compiled {
    size: Option<Expr>,
    fill: Option<Expr>,
    stroke: Option<Expr>,
    stroke_width: Option<Expr>,
    angle: Option<Expr>,
    gradient_from: Option<Expr>,
    gradient_to: Option<Expr>,
    env: Env,
    /// A point layer's: a marker sized 0 or less draws nothing.
    points: bool,
    /// The last text each colour expression gave and the colour it read as: most layers colour
    /// many features alike, and the text needn't be read again for each.
    seen: [std::cell::RefCell<Option<(String, Option<Rgba>)>>; 4],
}

impl SymbolBy {
    /// Whether the Width expression draws on `ds`: set and parsing against its fields, as
    /// [`Layer::styler`] reads it. One that doesn't is ignored there, so a mapping's widths show.
    pub fn draws_stroke_width(&self, ds: &Dataset) -> bool {
        self.stroke_width.as_deref().is_some_and(|t| query::parse_fields(t, ds).is_ok())
    }

    /// Whether the Fill colour expression draws on `ds`, as [`SymbolBy::draws_stroke_width`].
    pub fn draws_fill(&self, ds: &Dataset) -> bool {
        self.fill.as_deref().is_some_and(|t| query::parse_fields(t, ds).is_ok())
    }

    /// Whether the Stroke colour expression draws on `ds`, as [`SymbolBy::draws_stroke_width`].
    pub fn draws_stroke(&self, ds: &Dataset) -> bool {
        self.stroke.as_deref().is_some_and(|t| query::parse_fields(t, ds).is_ok())
    }

    /// Whether the Size expression draws on `ds`, as [`SymbolBy::draws_stroke_width`].
    pub fn draws_size(&self, ds: &Dataset) -> bool {
        self.size.as_deref().is_some_and(|t| query::parse_fields(t, ds).is_ok())
    }
}

impl Compiled {
    /// None where nothing parses against the dataset (an expression naming a field since
    /// removed draws as if it weren't set).
    fn new(by: &SymbolBy, ds: &Dataset, env: Env, points: bool) -> Option<Compiled> {
        let one = |t: &Option<String>| t.as_deref().and_then(|t| query::parse_fields(t, ds).ok());
        let c = Compiled {
            size: one(&by.size),
            fill: one(&by.fill),
            stroke: one(&by.stroke),
            stroke_width: one(&by.stroke_width),
            angle: one(&by.angle),
            gradient_from: one(&by.gradient_from),
            gradient_to: one(&by.gradient_to),
            env,
            points,
            seen: Default::default(),
        };
        let any = [&c.size, &c.fill, &c.stroke, &c.stroke_width, &c.angle, &c.gradient_from, &c.gradient_to].iter().any(|e| e.is_some());
        any.then_some(c)
    }

    fn number(&self, e: &Option<Expr>, ds: &Dataset, row: usize) -> Option<f64> {
        query::value(e.as_ref()?, ds, row, &self.env).as_f64().filter(|v| v.is_finite())
    }

    fn color(&self, e: &Option<Expr>, slot: usize, ds: &Dataset, row: usize) -> Option<Rgba> {
        let Value::Text(t) = query::value(e.as_ref()?, ds, row, &self.env) else { return None };
        let Some(seen) = self.seen.get(slot) else { return rustgis_data::color::parse_value(&t).map(Rgba) };
        let Ok(mut seen) = seen.try_borrow_mut() else { return rustgis_data::color::parse_value(&t).map(Rgba) };
        match &*seen {
            Some((had, c)) if *had == t => *c,
            _ => {
                let c = rustgis_data::color::parse_value(&t).map(Rgba);
                *seen = Some((t, c));
                c
            }
        }
    }

    /// The symbol with what the expressions give for the row; a value that is null or isn't a
    /// number (a colour) keeps the symbol's own.
    fn apply(&self, ds: &Dataset, row: usize, mut sym: Symbol) -> Symbol {
        if let Some(v) = self.number(&self.size, ds, row) {
            sym.size = (v as f32).clamp(0.0, MAX_SIZE);
            // As QGIS draws a marker of no size: not even its outline.
            if self.points && sym.size == 0.0 {
                let none = Rgba([0, 0, 0, 0]);
                return Symbol { fill: none, stroke: none, stroke_width: 0.0, ..sym };
            }
        }
        if let Some(v) = self.number(&self.stroke_width, ds, row) {
            sym.stroke_width = (v as f32).clamp(0.0, MAX_WIDTH);
        }
        if let Some(c) = self.color(&self.fill, 0, ds, row) {
            sym.fill = c;
        }
        if let Some(c) = self.color(&self.stroke, 1, ds, row) {
            sym.stroke = c;
        }
        sym
    }

    /// `strokes` with the row's colours on the ends of those that fade along the line, none where no
    /// stroke does or the expressions give no colour. An end without one keeps the stroke's own.
    fn faded(&self, ds: &Dataset, row: usize, strokes: &[LineStroke]) -> Option<Vec<LineStroke>> {
        let set = self.gradient_from.is_some() || self.gradient_to.is_some();
        if self.points || !set || !strokes.iter().any(|st| st.fade().is_some()) {
            return None;
        }
        let (from, to) = (self.color(&self.gradient_from, 2, ds, row), self.color(&self.gradient_to, 3, ds, row));
        if from.is_none() && to.is_none() {
            return None;
        }
        let ends = |g: LineGradient| LineGradient { from: from.unwrap_or(g.from), to: to.unwrap_or(g.to) };
        Some(strokes.iter().map(|st| LineStroke { gradient: st.fade().map(ends).or(st.gradient), ..*st }).collect())
    }

    /// The row's angle in degrees clockwise, none where the expression gives no number.
    fn turn(&self, ds: &Dataset, row: usize) -> Option<f32> {
        self.number(&self.angle, ds, row).map(|v| v.rem_euclid(360.0) as f32)
    }
}

/// A layer's per-row style for one drawing: [`Layer::symbol`], [`Layer::style`],
/// [`Layer::style_and_fills`] and [`Layer::marker_turn`] with its [`Layer::symbol_by`]
/// expressions applied (compiled once, at [`Layer::styler`]).
#[derive(Clone, Debug)]
pub struct Styler<'a> {
    layer: &'a Layer,
    by: Option<Compiled>,
    /// Its renderer's class expression compiled (Unique Values by expression).
    classer: Option<crate::Classer>,
    /// Its size mapping where it applies ([`SizeBy::applies_to`]), with its field's index.
    sized: Option<(usize, &'a SizeBy)>,
    /// The size mapping sets line widths ([`SizeBy::sets_widths`]), not marker sizes.
    widths: bool,
}

impl<'a> Styler<'a> {
    pub(crate) fn new(layer: &'a Layer, env: Env) -> Styler<'a> {
        let by = if layer.graphics || layer.symbol_by.is_empty() {
            None
        } else {
            Compiled::new(&layer.symbol_by, &layer.dataset, env.clone(), layer.geometry_type() == rustgis_data::GeometryType::Point)
        };
        let classer = (!layer.graphics && (layer.renderer.expression().is_some() || layer.renderer.normalization().is_some()))
            .then(|| layer.renderer.classer_with(&layer.dataset, env));
        let sized =
            layer.size_by.as_ref().filter(|_| SizeBy::applies_to(layer)).and_then(|s| Some((layer.dataset.field_index(&s.field)?, s)));
        let widths = SizeBy::sets_widths(layer);
        Styler { layer, by, classer, sized, widths }
    }

    /// Whether the row's class is switched off ([`crate::Renderer::switched_off`]): left out of a
    /// point layer's clusters and displacement.
    pub fn switched_off(&self, row: usize) -> bool {
        let l = self.layer;
        if l.graphics || !l.renderer.has_off() {
            return false;
        }
        match &self.classer {
            Some(c) => l.renderer.switched_off_with(&l.dataset, row, c),
            None => l.renderer.switched_off(&l.dataset, row),
        }
    }

    /// The class `row` falls in ([`crate::Renderer::class_key`]), for merging features class by
    /// class.
    pub fn class_key(&self, row: usize) -> Option<usize> {
        let l = self.layer;
        match &self.classer {
            Some(c) => l.renderer.class_key(&l.dataset, row, c),
            None => l.renderer.class_key(&l.dataset, row, &crate::Classer::default()),
        }
    }

    /// Whether no expression or size mapping applies: every row draws as the layer's own methods
    /// give it.
    pub fn is_plain(&self) -> bool {
        self.by.is_none() && self.classer.is_none() && self.sized.is_none()
    }

    /// The row's size from the size mapping: none where it doesn't apply, or where the row's
    /// value is null or not a finite number (the class's own size is drawn then).
    fn mapped_size(&self, row: usize) -> Option<f32> {
        let (fi, s) = self.sized?;
        self.layer.dataset.value(row, fi).as_f64().filter(|v| v.is_finite()).map(|v| s.size(v))
    }

    /// The row's symbol, strokes and fills from its renderer, classed by its expression when it
    /// has one.
    fn base(&self, row: usize) -> (Symbol, &'a [LineStroke], &'a [FillLayer]) {
        match &self.classer {
            Some(c) => self.layer.style_and_fills_with(row, c),
            None => self.layer.style_and_fills(row),
        }
    }

    fn base_symbol(&self, row: usize) -> Symbol {
        match &self.classer {
            Some(c) => self.layer.style_and_fills_with(row, c).0,
            None => self.layer.symbol(row),
        }
    }

    /// The row's size from a Proportional Symbols renderer: the marks scale with it as with an
    /// expression's size. None under another renderer, or where it isn't a finite number.
    fn proportional_size(&self, row: usize) -> Option<f32> {
        matches!(self.layer.renderer, crate::Renderer::Proportional { .. })
            .then(|| self.layer.symbol(row).size)
            .filter(|s| s.is_finite())
            .map(|s| s.clamp(0.0, MAX_SIZE))
    }

    /// The class's symbol sized by the size mapping (a line's width on a line layer), then with
    /// the expressions' values.
    fn apply(&self, row: usize, mut sym: Symbol) -> Symbol {
        if let Some(size) = self.mapped_size(row) {
            if self.widths {
                sym.stroke_width = size;
            } else {
                sym.size = size;
            }
        }
        let sym = match &self.by {
            Some(b) => b.apply(&self.layer.dataset, row, sym),
            None => sym,
        };
        // A line the mapping draws 0 wide (or an expression after it) draws nothing.
        if self.widths {
            return if self.drawn_zero_wide(row, &sym) { no_width(sym) } else { sym };
        }
        // A size mapping's or Proportional Symbols' size of 0 draws nothing.
        if self.sized.is_some() || matches!(self.layer.renderer, crate::Renderer::Proportional { .. }) { hide_zero(sym) } else { sym }
    }

    /// Whether the row is a line its width mapping draws 0 wide (`sym` as [`Styler::apply`] gives
    /// it): nothing of it is drawn, its stacked strokes of their own width neither. A row the
    /// mapping leaves at its symbol's width (no number) draws as the symbol does.
    fn drawn_zero_wide(&self, row: usize, sym: &Symbol) -> bool {
        self.widths && sym.stroke_width == 0.0 && self.mapped_size(row).is_some()
    }

    /// A line's stacked strokes, none where its mapping draws it 0 wide.
    fn strokes_for(&self, row: usize, sym: &Symbol, strokes: &'a [LineStroke]) -> &'a [LineStroke] {
        if self.drawn_zero_wide(row, sym) { &[] } else { strokes }
    }

    pub fn symbol(&self, row: usize) -> Symbol {
        self.apply(row, self.base_symbol(row))
    }

    pub fn style(&self, row: usize) -> (Symbol, &'a [LineStroke]) {
        let (sym, strokes) = match &self.classer {
            Some(_) => {
                let (sym, strokes, _) = self.base(row);
                (sym, strokes)
            }
            None => self.layer.style(row),
        };
        let sym = self.apply(row, sym);
        (sym, self.strokes_for(row, &sym, strokes))
    }

    pub fn style_and_fills(&self, row: usize) -> (Symbol, &'a [LineStroke], &'a [FillLayer]) {
        let (sym, strokes, fills) = self.base(row);
        let sym = self.apply(row, sym);
        (sym, self.strokes_for(row, &sym, strokes), fills)
    }

    /// A line's stacked strokes (as [`Styler::style`] gives them) with the colours the expressions
    /// give the ends of their gradients.
    pub fn faded(&self, row: usize, strokes: &'a [LineStroke]) -> std::borrow::Cow<'a, [LineStroke]> {
        match self.by.as_ref().and_then(|b| b.faded(&self.layer.dataset, row, strokes)) {
            Some(own) => own.into(),
            None => strokes.into(),
        }
    }

    /// A point's marks (`strokes`, as [`Styler::style`] gives them) scaled with the size its
    /// expression (else its size mapping, else its Proportional Symbols) gives, against the symbol's own, as QGIS scales a marker
    /// of several layers: their sizes and offsets. None at size 0. The marks as they are without
    /// either, or when the symbol's own size is 0 and there is nothing to scale against. A line's
    /// strokes as [`Styler::faded`] gives them.
    pub fn marks(&self, row: usize, strokes: &'a [LineStroke]) -> std::borrow::Cow<'a, [LineStroke]> {
        use std::borrow::Cow;
        if strokes.is_empty() {
            return Cow::Borrowed(strokes);
        }
        if let faded @ Cow::Owned(_) = self.faded(row, strokes) {
            return faded;
        }
        // The expression's size, else the size mapping's, else Proportional Symbols'.
        let by = self.by.as_ref().filter(|b| b.points).and_then(|b| b.number(&b.size, &self.layer.dataset, row));
        // A line layer's mapping sets widths, which leave the marks as they are.
        let mapped = if self.widths { None } else { self.mapped_size(row) };
        let Some(size) = by.map(|v| (v as f32).clamp(0.0, MAX_SIZE)).or(mapped).or_else(|| self.proportional_size(row)) else {
            // A row the mapping leaves at its class's size: a class of size 0 is hidden, marks too.
            if self.sized.is_some() && !self.widths && self.base_symbol(row).size == 0.0 {
                return Cow::Owned(Vec::new());
            }
            return Cow::Borrowed(strokes);
        };
        if size == 0.0 {
            return Cow::Owned(Vec::new());
        }
        // The size the marks are set for: a Proportional renderer's base symbol's (each feature's
        // proportional size then scales them against it), else the feature's class's.
        let base = match &self.layer.renderer {
            crate::Renderer::Proportional { .. } => self.layer.renderer.base_symbol().size,
            _ => self.base_symbol(row).size,
        };
        // Already the size the marks are set for: nothing to scale.
        if base.is_nan() || base <= 0.0 || size == base {
            return Cow::Borrowed(strokes);
        }
        Cow::Owned(scaled_marks(strokes, size / base))
    }

    pub fn marker_turn(&self, row: usize) -> f32 {
        match self.by.as_ref().and_then(|b| b.turn(&self.layer.dataset, row)) {
            Some(a) => a,
            None => self.layer.marker_turn(row),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::symbology::MarkerRotation;
    use rustgis_data::{Field, FieldType, Geometry, GeometryType};
    use rustgis_geom::Coord;

    fn points() -> Layer {
        let fields = vec![Field::new("pop", FieldType::Double), Field::new("kind", FieldType::Text), Field::new("deg", FieldType::Double)];
        let mut l = Layer::new(1, Dataset::new("p", GeometryType::Point, fields));
        for (pop, kind, deg) in [(Value::Float(2e6), "a", 90.0), (Value::Null, "b", 450.0), (Value::Float(5e5), "c", -30.0)] {
            l.dataset.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![pop, Value::Text(kind.into()), Value::Float(deg)]);
        }
        l
    }

    /// A row is switched off as its class is (by a field or by an expression), the rest as
    /// `other_off` says; a layer of drawn graphics never is.
    #[test]
    fn a_row_is_switched_off_as_its_class_is() {
        let mut l = points();
        let base = l.symbol(0);
        l.renderer = crate::Renderer::unique(&l.dataset, &[], "kind", crate::Ramp::Harbour, base).unwrap();
        assert!(!l.renderer.has_off() && !l.styler(None).switched_off(0));
        let crate::Renderer::Unique { classes, off, other_off, .. } = &mut l.renderer else { panic!() };
        classes.retain(|(k, _)| k != "c");
        off.insert("a".into());
        *other_off = true;
        let s = l.styler(None);
        assert_eq!((0..3).map(|r| s.switched_off(r)).collect::<Vec<_>>(), [true, false, true]);
        // By an expression.
        l.renderer = crate::Renderer::unique_by(&l.dataset, &[], "kind || 'x'", crate::Ramp::Harbour, base).unwrap();
        let crate::Renderer::Unique { off, .. } = &mut l.renderer else { panic!() };
        off.insert("bx".into());
        let s = l.styler(None);
        assert_eq!((0..3).map(|r| s.switched_off(r)).collect::<Vec<_>>(), [false, true, false]);
        l.graphics = true;
        assert!(!l.styler(None).switched_off(1));
    }

    #[test]
    fn a_drawing_classes_by_its_renderers_expression_at_its_scale() {
        let mut l = points();
        let base = l.symbol(0);
        let e = "CASE WHEN @map_scale > 10000 THEN 'far' WHEN kind = 'a' THEN 'a' END";
        l.dataset.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Null, Value::Text("a".into()), Value::Null]);
        l.renderer = crate::Renderer::unique_by(&l.dataset, &[], "kind || 'x'", crate::Ramp::Harbour, base).unwrap();
        let crate::Renderer::Unique { expression, classes, other, class_strokes, .. } = &mut l.renderer else { panic!() };
        *expression = Some(e.into());
        *classes = vec![("a".into(), Symbol { size: 11.0, ..base }), ("far".into(), Symbol { size: 22.0, ..base })];
        *other = Symbol { size: 3.0, ..base };
        class_strokes.insert("a".into(), vec![LineStroke::default()]);
        let st = l.styler(Some(4000.0));
        assert!(!st.is_plain());
        let sizes = |st: &Styler| (0..4).map(|r| st.symbol(r).size).collect::<Vec<_>>();
        assert_eq!(sizes(&st), [11.0, 3.0, 3.0, 11.0]);
        assert_eq!(sizes(&l.styler(Some(40_000.0))), [22.0; 4]);
        // Without a map, @map_scale is null; one row at a time, too.
        assert_eq!(sizes(&l.styler(None)), [11.0, 3.0, 3.0, 11.0]);
        assert_eq!(l.symbol(0).size, 11.0);
        // The class's own strokes come with it.
        assert_eq!((st.style(0).1.len(), st.style(1).1.len()), (1, 0));
        assert_eq!(st.style_and_fills(0).0.size, 11.0);
    }

    #[test]
    fn expressions_set_the_symbol_per_feature() {
        let mut l = points();
        let base = l.symbol(0);
        assert!(l.styler(None).is_plain());
        l.symbol_by = SymbolBy {
            size: Some(r#""pop" / 1e5"#.into()),
            fill: Some("CASE WHEN kind = 'a' THEN '#ff0000' WHEN kind = 'b' THEN color_rgba(0, 0, 255, 128) ELSE 'nocolour' END".into()),
            stroke: Some("'green'".into()),
            stroke_width: Some("@map_scale / 1000".into()),
            angle: Some("deg".into()),
            ..SymbolBy::default()
        };
        let st = l.styler(Some(4000.0));
        assert!(!st.is_plain());
        let (a, b, c) = (st.symbol(0), st.symbol(1), st.symbol(2));
        assert_eq!((a.size, a.fill, a.stroke, a.stroke_width), (20.0, Rgba([255, 0, 0, 255]), Rgba([0, 128, 0, 255]), 4.0));
        // Null (no population) and what isn't a colour keep the symbol's own.
        assert_eq!((b.size, b.fill), (base.size, Rgba([0, 0, 255, 128])));
        assert_eq!((c.size, c.fill), (5.0, base.fill));
        assert_eq!((st.marker_turn(0), st.marker_turn(1), st.marker_turn(2)), (90.0, 90.0, 330.0));
        // The styled symbol comes with the strokes the layer's own style gives.
        assert_eq!(st.style(0).0, a);
        // Without a map, @map_scale is null: the width is the symbol's.
        assert_eq!(l.styler(None).symbol(0).stroke_width, base.stroke_width);
    }

    /// Each line fades between the colours its row's expressions give (#2524): only on strokes that
    /// have a gradient and draw it, an end without a colour keeping the gradient's own.
    #[test]
    fn a_lines_gradient_takes_its_ends_by_expression() {
        use std::borrow::Cow;
        let (red, blue, green) = (Rgba::rgb(255, 0, 0), Rgba::rgb(0, 0, 255), Rgba::rgb(0, 128, 0));
        let mut l = Layer::new(1, Dataset::new("l", GeometryType::Polyline, vec![Field::new("kind", FieldType::Text)]));
        for kind in ["a", "b"] {
            let line = Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 0.0)]]);
            l.dataset.push(Some(line), vec![Value::Text(kind.into())]);
        }
        let fades = LineStroke { gradient: Some(LineGradient { from: red, to: red }), ..LineStroke::default() };
        let marks = LineStroke { markers: Some(Default::default()), ..fades };
        l.line_strokes = vec![LineStroke::default(), fades, marks];
        assert!(matches!(l.styler(None).faded(0, &l.line_strokes), Cow::Borrowed(_)));
        assert!(!l.fades_along_lines());
        l.symbol_by.gradient_to = Some("if(kind = 'a', 'green', 'nocolour')".into());
        // Two ends of one colour may now differ: drawn from its full shape.
        assert!(l.fades_along_lines() && !l.symbol_by.is_empty());
        assert_eq!(l.drawing_expressions(None, None, false), ["if(kind = 'a', 'green', 'nocolour')"]);
        let st = l.styler(None);
        let ends = |st: &Styler, row| st.faded(row, &l.line_strokes).iter().map(|s| s.gradient).collect::<Vec<_>>();
        let own = Some(LineGradient { from: red, to: red });
        assert_eq!(ends(&st, 0), [None, Some(LineGradient { from: red, to: green }), own]);
        assert_eq!(ends(&st, 1), [None, own, own]);
        // The highlight of a selected line draws the same.
        assert_eq!(st.marks(0, &l.line_strokes), st.faded(0, &l.line_strokes));
        let mut both = l.clone();
        both.symbol_by.gradient_from = Some("'blue'".into());
        assert_eq!(ends(&both.styler(None), 0)[1], Some(LineGradient { from: blue, to: green }));
        assert_eq!(ends(&both.styler(None), 1)[1], Some(LineGradient { from: blue, to: red }));
    }

    #[test]
    fn values_are_kept_in_range() {
        let mut l = points();
        l.symbol_by =
            SymbolBy { size: Some("pop".into()), stroke_width: Some("-5".into()), angle: Some("1 / 0".into()), ..Default::default() };
        let st = l.styler(None);
        assert_eq!((st.symbol(0).size, st.symbol(0).stroke_width), (MAX_SIZE, 0.0));
        // A point sized 0 or less draws nothing, its outline neither.
        let mut zero = points();
        zero.symbol_by.size = Some("pop - 1e6".into());
        let gone = zero.styler(None).symbol(2);
        assert_eq!((gone.size, gone.fill.a(), gone.stroke.a(), gone.stroke_width), (0.0, 0, 0, 0.0));
        // No number from the angle: the field rotation's, or none.
        assert_eq!(st.marker_turn(0), 0.0);
        l.marker_rotation = Some(MarkerRotation { field: "deg".into(), counterclockwise: false });
        assert_eq!(l.styler(None).marker_turn(1), 90.0);
    }

    #[test]
    fn a_points_marks_scale_with_its_size() {
        use crate::symbology::{LineMark, LineMarkers, Marker};
        let mut l = points();
        let base = l.symbol(0).size;
        let mark = |size: f32, along: f32| LineStroke {
            markers: Some(LineMarkers { mark: LineMark::Marker(Marker::Circle), size, offset_along: along, ..LineMarkers::default() }),
            offset: 1.0,
            ..LineStroke::default()
        };
        l.line_strokes = vec![mark(10.0, 0.0), mark(2.0, 3.0)];
        // Without a size expression, the marks as they are.
        assert!(matches!(l.styler(None).marks(0, &l.line_strokes), std::borrow::Cow::Borrowed(_)));
        l.symbol_by.size = Some(format!("{} * 2", base));
        let st = l.styler(None);
        let (_, strokes) = st.style(0);
        let m = st.marks(0, strokes);
        let sizes: Vec<_> = m.iter().map(|s| (s.markers.unwrap().size, s.markers.unwrap().offset_along, s.offset)).collect();
        assert_eq!(sizes, vec![(20.0, 0.0, 2.0), (4.0, 6.0, 2.0)]);
        // Sized 0: none.
        l.symbol_by.size = Some("0".into());
        assert!(l.styler(None).marks(0, &l.line_strokes).is_empty());
        // Proportional symbols scale the marks with each feature's size, against the renderer's
        // base size.
        let base_sym = l.symbol(0);
        l.renderer = crate::Renderer::Proportional {
            field: "pop".into(),
            base: Symbol { size: 10.0, ..base_sym },
            min_size: 5.0,
            max_size: 40.0,
            min: 0.0,
            max: 2e6,
            legend_values: Vec::new(),
        };
        l.symbol_by.size = Some("20".into());
        let st = l.styler(None);
        assert_ne!(l.symbol(0).size, 10.0, "sized per feature");
        assert_eq!(st.marks(0, &l.line_strokes).first().and_then(|m| m.markers).map(|m| m.size), Some(20.0));
    }

    /// Proportional Symbols size a point's marks with its value, on the map and in the legend (#3400).
    #[test]
    fn proportional_symbols_scale_a_points_marks_with_each_features_size() {
        use crate::symbology::{LineMark, LineMarkers, Marker};
        let mut l = points();
        let mark = |size: f32, along: f32| LineStroke {
            markers: Some(LineMarkers { mark: LineMark::Marker(Marker::Circle), size, offset_along: along, ..LineMarkers::default() }),
            offset: 1.0,
            ..LineStroke::default()
        };
        l.line_strokes = vec![mark(10.0, 0.0), mark(2.0, 3.0)];
        let base = Symbol { size: 10.0, ..l.symbol(0) };
        let proportional = |min_size: f32, max_size: f32, base: Symbol| crate::Renderer::Proportional {
            field: "pop".into(),
            base,
            min_size,
            max_size,
            min: 0.0,
            max: 2e6,
            legend_values: Vec::new(),
        };
        l.renderer = proportional(5.0, 40.0, base);
        let st = l.styler(None);
        let shape = |row: usize| -> Vec<(f32, f32, f32)> {
            st.marks(row, &l.line_strokes).iter().filter_map(|s| Some((s.markers?.size, s.markers?.offset_along, s.offset))).collect()
        };
        // 2e6 is the largest value, drawn 40 across: the stack four times its own size.
        assert_eq!(shape(0), [(40.0, 0.0, 4.0), (8.0, 12.0, 4.0)]);
        // 5e5 is a quarter of the range: 5 + 35 * 0.5.
        assert_eq!(st.marks(2, &l.line_strokes).first().and_then(|m| m.markers).map(|m| m.size), Some(10.0 * 22.5 / 10.0));
        // No value: the symbol's own size, the marks as they are.
        assert!(matches!(st.marks(1, &l.line_strokes), std::borrow::Cow::Borrowed(_)));
        // A size expression still wins.
        l.symbol_by.size = Some("20".into());
        assert_eq!(l.styler(None).marks(0, &l.line_strokes).first().and_then(|m| m.markers).map(|m| m.size), Some(20.0));
        l.symbol_by.size = None;
        // The legend's three sizes carry the marks at each size.
        let rows = l.with_size_legend(l.renderer.legend());
        let first: Vec<f32> = rows.iter().map(|e| e.strokes.first().and_then(|s| s.markers).map_or(-1.0, |m| m.size)).collect();
        assert!((first[0] - 5.0).abs() < 1e-4 && (first[2] - 40.0).abs() < 1e-4 && first[0] < first[1] && first[1] < first[2], "{first:?}");
        assert!(rows.iter().all(|e| e.strokes.len() == 2));
        // Nothing to scale against, or no marks: the rows keep none of their own.
        l.renderer = proportional(5.0, 40.0, Symbol { size: 0.0, ..base });
        assert!(l.with_size_legend(l.renderer.legend()).iter().all(|e| e.strokes.is_empty()));
        l.renderer = proportional(5.0, 40.0, base);
        l.graphics = true;
        assert!(l.with_size_legend(l.renderer.legend()).iter().all(|e| e.strokes.is_empty()));
        l.graphics = false;
        l.line_strokes.clear();
        assert!(l.with_size_legend(l.renderer.legend()).iter().all(|e| e.strokes.is_empty()));
        l.line_strokes = vec![mark(10.0, 0.0)];
        // Hostile sizes leave the marks as they are, and a size of 0 draws nothing at all.
        for hostile in [f32::NAN, f32::INFINITY] {
            l.renderer = proportional(hostile, 40.0, base);
            let st = l.styler(None);
            assert!(st.marks(1, &l.line_strokes).iter().all(|s| s.markers.is_some_and(|m| m.size.is_finite())));
            assert!(st.marks(0, &l.line_strokes).iter().all(|s| s.markers.is_some_and(|m| m.size.is_finite())));
        }
        l.renderer = proportional(0.0, 40.0, base);
        l.dataset.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Float(0.0), Value::Text("z".into()), Value::Null]);
        let (st, zero) = (l.styler(None), l.dataset.features.len() - 1);
        assert!(st.marks(zero, &l.line_strokes).is_empty());
        let gone = st.symbol(zero);
        assert_eq!((gone.size, gone.fill.a(), gone.stroke.a()), (0.0, 0, 0));
    }

    #[test]
    fn what_no_longer_parses_draws_as_unset() {
        let mut l = points();
        let base = l.symbol(0);
        l.symbol_by = SymbolBy { size: Some("gone * 2".into()), fill: Some("'red' ||".into()), ..Default::default() };
        let st = l.styler(Some(1e4));
        assert!(st.is_plain());
        assert_eq!(st.symbol(0), base);
        // A graphics layer's features carry their own style.
        l.symbol_by.size = Some("pop".into());
        l.graphics = true;
        assert!(l.styler(None).is_plain());
    }

    #[test]
    fn kept_in_a_project_and_read_leniently() {
        let mut l = points();
        // None isn't written: an older RustGIS reads the layer as before.
        assert!(serde_json::to_value(&l).unwrap().get("symbol_by").is_none());
        l.symbol_by = SymbolBy { fill: Some("'#00ff00'".into()), angle: Some("deg + 5".into()), ..Default::default() };
        let v = serde_json::to_value(&l).unwrap();
        assert_eq!(v["symbol_by"], serde_json::json!({"fill": "'#00ff00'", "angle": "deg + 5"}));
        let back: Layer = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(back.symbol_by, l.symbol_by);
        for junk in [
            serde_json::json!(5),
            serde_json::json!("size"),
            serde_json::json!({"fill": 3, "angle": ["deg"]}),
            serde_json::json!({"size": "", "fill": "x".repeat(query::MAX_LEN + 1)}),
        ] {
            let mut v = v.clone();
            v["symbol_by"] = junk.clone();
            let read: Layer = serde_json::from_value(v).unwrap();
            assert!(read.symbol_by.is_empty(), "{junk}");
        }
        // One bad key leaves the others.
        let mut v = v.clone();
        v["symbol_by"] = serde_json::json!({"size": 7, "stroke": "'red'"});
        let read: Layer = serde_json::from_value(v).unwrap();
        assert_eq!(read.symbol_by, SymbolBy { stroke: Some("'red'".into()), ..Default::default() });
    }

    /// A Graduated Colors layer sized by another field: each point keeps its class's colour, at
    /// the size its value gives; a value past an end takes the end's size, a null or text one its
    /// class's own; under another renderer the mapping draws nothing.
    #[test]
    fn a_size_mapping_sizes_classed_points_and_keeps_their_colours() {
        let mut l = points();
        l.dataset.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Float(9e6), Value::Text("d".into()), Value::Float(0.0)]);
        l.dataset
            .push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Text("n/a".into()), Value::Text("e".into()), Value::Float(0.0)]);
        let base = l.symbol(0);
        l.renderer = crate::Renderer::Unique {
            field: "kind".into(),
            classes: ["a", "b", "c", "d", "e"]
                .iter()
                .map(|k| (k.to_string(), Symbol { fill: Rgba::rgb(1, 2, 3), size: 7.0, ..base }))
                .collect(),
            other: base,
            ramp: Default::default(),
            class_labels: Default::default(),
            other_label: None,
            class_strokes: Default::default(),
            other_strokes: Vec::new(),
            class_fills: Default::default(),
            other_fills: Vec::new(),
            expression: None,
            keep_order: false,
            off: Default::default(),
            other_off: false,
            heading: None,
        };
        let by = SizeBy {
            field: "pop".into(),
            min: 0.0,
            max: 4e6,
            min_size: 2.0,
            max_size: 22.0,
            scaling: SizeScaling::Radius,
            legend_values: Vec::new(),
        };
        l.size_by = Some(by.clone());
        let st = l.styler(None);
        assert!(!st.is_plain());
        let sizes: Vec<f32> = (0..5).map(|r| st.symbol(r).size).collect();
        // 2e6 halfway; null and text keep the class's 7; 9e6 past the top takes 22.
        assert_eq!(sizes, [12.0, 7.0, 4.5, 22.0, 7.0]);
        assert!((0..5).all(|r| st.symbol(r).fill == Rgba::rgb(1, 2, 3)), "colours kept");
        assert_eq!(l.dataset.value(0, 0), &Value::Float(2e6), "attributes untouched");
        // By area, halfway in value is the square root of a half of the way in size.
        l.size_by = Some(SizeBy { scaling: SizeScaling::Area, ..by.clone() });
        assert_eq!(l.styler(None).symbol(0).size, 2.0 + 20.0 * 0.5f32.sqrt());
        // No range: every value takes the size halfway, as Proportional Symbols do.
        assert_eq!(SizeBy { max: 0.0, ..by.clone() }.size(5.0), 12.0);
        assert_eq!(SizeBy { min: 1.0, max: 0.0, ..by.clone() }.size(-3.0), 12.0);
        assert_eq!(SizeBy { max: 0.0, scaling: SizeScaling::Area, ..by.clone() }.size(5.0), 2.0 + 20.0 * 0.5f32.sqrt());
        // The legend lists the classes, then three sizes.
        l.size_by = Some(by.clone());
        let rows = l.with_size_legend(l.renderer.legend());
        let sized: Vec<_> = rows.iter().skip(6).map(|e| (e.label.as_str(), e.symbol.size)).collect();
        assert_eq!(sized, [("pop 0", 2.0), ("pop 2.0M", 12.0), ("pop 4.0M", 22.0)]);
        // A field the layer doesn't have sizes nothing, on the map or in the legend.
        l.size_by = Some(SizeBy { field: "gone".into(), ..by.clone() });
        assert_eq!(l.with_size_legend(l.renderer.legend()).len(), 6);
        l.size_by = Some(by.clone());
        // Nor do bins, drawn instead of the points while they're aggregated.
        l.aggregation = Some(crate::effects::Aggregation::bins(true, 24.0));
        assert_eq!(l.with_size_legend(l.renderer.legend()).len(), 6);
        l.aggregation = None;
        // Size samples use the first class's own marks, scaled just as on the map.
        let mark = LineStroke {
            markers: Some(crate::symbology::LineMarkers { size: 14.0, offset_along: 3.5, ..Default::default() }),
            offset: 3.5,
            ..Default::default()
        };
        l.line_strokes = vec![LineStroke { markers: Some(crate::symbology::LineMarkers::default()), ..Default::default() }];
        if let crate::Renderer::Unique { class_strokes, .. } = &mut l.renderer {
            class_strokes.insert("a".into(), vec![mark]);
        }
        let rows = l.with_size_legend(l.renderer.legend());
        for (entry, size) in rows.iter().skip(6).zip([2.0, 12.0, 22.0]) {
            let stroke = entry.strokes.first().unwrap();
            assert!((stroke.markers.unwrap().size - 2.0 * size).abs() < 1e-4);
            assert!((stroke.offset - size / 2.0).abs() < 1e-4);
        }
        // A final mapped zero leaves no ink; a positive expression still wins over that zero.
        l.size_by = Some(SizeBy { min: 2e6, min_size: 0.0, ..by.clone() });
        let gone = l.styler(None).symbol(0);
        assert_eq!((gone.size, gone.fill.a(), gone.stroke.a(), gone.stroke_width), (0.0, 0, 0, 0.0));
        let zero_sample = l.size_by.as_ref().unwrap().legend(Symbol { size: 0.0, ..base }, &[mark]);
        assert_eq!(zero_sample[0].strokes[0].color.unwrap().a(), 0, "a zero legend mark has no ink even with a zero class base");
        // An image marker gives way too: it ignores the colours that hide a zero.
        let picture = Symbol { marker: crate::Marker::Picture(crate::Picture::new("AA==")), size: 0.0, ..base };
        assert!(!matches!(hide_zero(picture).marker, crate::Marker::Picture(_)));
        l.symbol_by.size = Some("6".into());
        let back = l.styler(None).symbol(0);
        assert_eq!((back.size, back.fill), (6.0, Rgba::rgb(1, 2, 3)));
        // Under a Size expression the legend shows no mapped sizes, as the map draws none.
        assert_eq!(l.with_size_legend(l.renderer.legend()).len(), l.renderer.legend().len());
        l.symbol_by.size = None;
        // A null value keeps its class's size; a class of size 0 then draws nothing, marks included.
        if let crate::Renderer::Unique { classes, .. } = &mut l.renderer {
            classes.iter_mut().filter(|(k, _)| k == "b").for_each(|(_, s)| s.size = 0.0);
        }
        let hidden = l.styler(None).symbol(1);
        assert_eq!((hidden.size, hidden.fill.a(), hidden.stroke.a()), (0.0, 0, 0));
        assert!(l.styler(None).marks(1, std::slice::from_ref(&mark)).is_empty());
        // A single symbol doesn't take it: kept, unused.
        l.renderer = crate::Renderer::Single(base);
        assert!(l.styler(None).is_plain());
        assert_eq!(l.with_size_legend(Vec::new()), Vec::new());
    }

    /// Saved only when set, so an older project reads and writes as before; malformed mappings
    /// are refused instead of silently losing their settings on the next save.
    #[test]
    fn a_size_mapping_is_saved_only_when_set_and_refused_when_malformed() {
        let mut l = points();
        assert!(serde_json::to_value(&l).unwrap().get("size_by").is_none());
        l.size_by = Some(SizeBy {
            field: "pop".into(),
            min: 1.0,
            max: 9.0,
            min_size: 4.0,
            max_size: 30.0,
            scaling: SizeScaling::Radius,
            legend_values: Vec::new(),
        });
        let v = serde_json::to_value(&l).unwrap();
        assert_eq!(
            v["size_by"],
            serde_json::json!({"field": "pop", "min": 1.0, "max": 9.0, "min_size": 4.0, "max_size": 30.0, "scaling": "radius"})
        );
        let back: Layer = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(back.size_by, l.size_by);
        let mut empty = v.clone();
        empty["size_by"] = serde_json::Value::Null;
        assert!(serde_json::from_value::<Layer>(empty).unwrap().size_by.is_none());
        for junk in [
            serde_json::json!("pop"),
            serde_json::json!({"field": "", "min": 1, "max": 2, "min_size": 1, "max_size": 2}),
            serde_json::json!({"field": "pop", "min": 1, "max": 2, "min_size": -1, "max_size": 2}),
            serde_json::json!({"field": "pop", "min": 1, "max": 2, "min_size": 1, "max_size": 2, "scaling": "cubic"}),
            // Ranges `layer.sizeBy` refuses: none, and one too wide to scale over.
            serde_json::json!({"field": "pop", "min": 5, "max": 5, "min_size": 1, "max_size": 2}),
            serde_json::json!({"field": "pop", "min": -1e308, "max": 1e308, "min_size": 1, "max_size": 2}),
        ] {
            let mut v = v.clone();
            v["size_by"] = junk.clone();
            assert!(serde_json::from_value::<Layer>(v).is_err(), "{junk}");
        }
        // Field names come from the dataset; a valid long name must not make our own saved
        // project unreadable. The project reader bounds the document as a whole.
        let field = "x".repeat(2 * crate::symbology::MAX_FONT_NAME + 1);
        l.dataset.fields[0].name = field.clone();
        l.size_by.as_mut().unwrap().field = field;
        let back: Layer = serde_json::from_value(serde_json::to_value(&l).unwrap()).unwrap();
        assert_eq!(back.size_by, l.size_by);
    }

    /// A finite range whose subtraction overflows uses the documented midpoint fallback,
    /// consistently for every value rather than jumping backwards at the high end.
    #[test]
    fn a_size_range_too_wide_to_divide_uses_the_midpoint() {
        for value in [-1e308, 0.0, 1e308] {
            assert_eq!(scaled_size(value, -1e308, 1e308, 2.0, 22.0, SizeScaling::Radius), 12.0);
        }
    }

    /// A line layer's widths by a field (#3684): each line keeps its colour at the width its value
    /// gives; a value past an end takes the end's width, a null one the symbol's own; a width of 0
    /// draws nothing; the marks of a point layer's mapping are left alone; a polygon layer's
    /// mapping draws nothing.
    #[test]
    fn a_width_mapping_widens_lines_and_keeps_their_colours() {
        let mut l = Layer::new(1, Dataset::new("r", GeometryType::Polyline, vec![Field::new("order", FieldType::Integer)]));
        let line = || Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 1.0)]]));
        for v in [Value::Int(1), Value::Int(3), Value::Int(9), Value::Null, Value::Int(0)] {
            l.dataset.push(line(), vec![v]);
        }
        let base = l.symbol(0);
        let by = SizeBy {
            field: "order".into(),
            min: 1.0,
            max: 5.0,
            min_size: 0.5,
            max_size: 4.5,
            scaling: SizeScaling::Radius,
            legend_values: Vec::new(),
        };
        l.size_by = Some(by.clone());
        assert!(SizeBy::applies_to(&l) && SizeBy::sets_widths(&l));
        let st = l.styler(None);
        assert!(!st.is_plain());
        let widths: Vec<_> = (0..4).map(|row| st.symbol(row).stroke_width).collect();
        assert_eq!(widths, [0.5, 2.5, 4.5, base.stroke_width]);
        // Only the width: the colour and the marker size stay the symbol's.
        assert_eq!((st.symbol(1).stroke, st.symbol(1).size), (base.stroke, base.size));
        // Its stacked strokes aren't scaled as a point's marks are.
        let strokes = [LineStroke { width: Some(3.0), ..Default::default() }];
        assert_eq!(st.marks(2, &strokes).as_ref(), &strokes);
        // A width of 0 draws nothing, nor the line's colour.
        l.size_by = Some(SizeBy { min_size: 0.0, ..by.clone() });
        let gone = l.styler(None).symbol(4);
        assert_eq!((gone.stroke_width, gone.stroke.a()), (0.0, 0));
        // Its stacked strokes of their own width neither; a line without a number keeps them.
        l.line_strokes = strokes.to_vec();
        let st = l.styler(None);
        assert!(st.style(4).1.is_empty() && st.style_and_fills(4).1.is_empty());
        assert_eq!((st.style(3).1, st.style(1).1), (&strokes[..], &strokes[..]));
        l.line_strokes.clear();
        // The legend rows: the widths, in the symbol's colour or the other values' grey.
        let rows = by.width_legend(base, &strokes, false);
        let shown: Vec<_> = rows.iter().map(|e| (e.label.as_str(), e.symbol.stroke_width, e.symbol.stroke)).collect();
        assert_eq!(shown, [("order 1", 0.5, base.stroke), ("order 3", 2.5, base.stroke), ("order 5", 4.5, base.stroke)]);
        assert!(rows.iter().all(|e| e.sized && e.strokes == strokes));
        let gradient = Some(crate::LineGradient { from: Rgba::rgb(200, 0, 0), to: base.stroke });
        let red = LineStroke { color: Some(Rgba::rgb(200, 0, 0)), gradient, ..strokes[0] };
        let grey = by.width_legend(base, &[red], true);
        assert!(grey.iter().all(|e| e.symbol.stroke == crate::symbology::OTHER_FILL && e.strokes == strokes), "strokes grey too");
        // A row drawn zero wide draws no strokes either, as the map's line.
        let zero = SizeBy { min_size: 0.0, ..by.clone() }.width_legend(base, &strokes, false);
        assert_eq!(zero.iter().map(|e| e.strokes.len()).collect::<Vec<_>>(), [1, 1, 1]);
        let none = zero.first().and_then(|e| e.strokes.first()).copied().unwrap_or_default();
        assert_eq!((none.width, none.color.map(|c| c.a()), none.markers), (Some(0.0), Some(0), None), "a stroke that draws nothing");
        // As wide as the file's ends say, up to MAX_SIZE as the reader takes them: nothing cut.
        let wide = SizeBy { max_size: MAX_SIZE, ..by.clone() };
        l.size_by = Some(wide.clone());
        let drawn = l.styler(None).symbol(2).stroke_width;
        assert!(drawn > MAX_WIDTH, "{drawn}");
        assert_eq!(wide.width_legend(base, &[], false).last().map(|e| e.symbol.stroke_width), Some(MAX_SIZE));
        // A Width expression that doesn't parse is ignored on the map, so the legend keeps the
        // widths it draws; one that parses wins and hides them.
        l.size_by = Some(by.clone());
        let mapped = l.styler(None).symbol(2).stroke_width;
        l.symbol_by.stroke_width = Some("nowhere +".into());
        assert!(!l.symbol_by.draws_stroke_width(&l.dataset));
        assert_eq!(l.styler(None).symbol(2).stroke_width, mapped);
        assert!(l.with_size_legend(Vec::new()).iter().any(|e| e.sized), "the widths the map draws");
        l.symbol_by.stroke_width = Some("2".into());
        assert!(l.symbol_by.draws_stroke_width(&l.dataset));
        assert!(!l.with_size_legend(Vec::new()).iter().any(|e| e.sized), "the expression's widths win");
        l.symbol_by.stroke_width = None;
        // Only points are binned: lines kept under an aggregation setting (a source replaced) draw
        // their widths, and the legend lists them.
        l.aggregation = Some(crate::effects::Aggregation::bins(true, 24.0));
        assert_eq!(l.styler(None).symbol(2).stroke_width, mapped);
        assert!(l.with_size_legend(Vec::new()).iter().any(|e| e.sized), "the widths the map draws");
        l.aggregation = None;
        // A polygon layer's mapping draws nothing.
        let mut p = Layer::new(2, Dataset::new("p", GeometryType::Polygon, vec![Field::new("order", FieldType::Integer)]));
        p.size_by = Some(by);
        assert!(!SizeBy::applies_to(&p) && p.styler(None).is_plain());
    }
}
