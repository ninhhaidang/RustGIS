//! A feature layer's RustGIS styling as a GeoLens map layer's (`paint`, `style_config`,
//! `label_config`, zoom limits), with a loss item for each part that doesn't carry over. The kinds
//! are the shared ones every publishing client names losses by (GeoLens's
//! `geolens-loss-kinds.json`).

use rustgis_data::raster::ColorHint;
use rustgis_data::{Dataset, Field, FieldType, GeometryType, Value as Cell};
use rustgis_map::effects::Blend;
use rustgis_map::symbology::{LabelClass, LabelPlacement, Marker, Renderer, Symbol, labels_by_text};
use rustgis_map::{Layer, Rgba};
use serde_json::{Map, Value, json};

/// The largest label size GeoLens takes, and the widest halo.
const MAX_LABEL_SIZE: f64 = 512.0;
const MAX_HALO_WIDTH: f64 = 20.0;
/// The builder's key for a polygon outline's opacity while a layer is styled: the builder has no
/// such setting, so [`vector`] takes it out and says so.
const OUTLINE_ALPHA: &str = "\u{0}outline_alpha";
/// Size classes a proportional renderer's continuous sizes become.
const SIZE_CLASSES: usize = 5;
/// Class values a loss item names before saying how many more.
const SHOWN: usize = 3;

/// The kinds of loss items a publish sends: names GeoLens's publishing clients share
/// (`geolens-loss-kinds.json`), so every client names the same loss the same way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LossKind {
    SymbolStyle,
    /// GeoLens groups cuts with styling, but RustGIS lets a caller allow each loss separately.
    OverLimit,
    RuleStyle,
    LabelStyle,
    ScaleRangeClamped,
    NestedGroup,
    ExternalLayer,
    UnsupportedLayer,
    LocalRaster,
    NoFeatures,
    ServerDataset,
    Basemap,
    RasterStyle,
}

impl LossKind {
    #[cfg(test)]
    pub const ALL: [LossKind; 13] = [
        LossKind::SymbolStyle,
        LossKind::OverLimit,
        LossKind::RuleStyle,
        LossKind::LabelStyle,
        LossKind::ScaleRangeClamped,
        LossKind::NestedGroup,
        LossKind::ExternalLayer,
        LossKind::UnsupportedLayer,
        LossKind::LocalRaster,
        LossKind::NoFeatures,
        LossKind::ServerDataset,
        LossKind::Basemap,
        LossKind::RasterStyle,
    ];

    pub fn name(self) -> &'static str {
        match self {
            LossKind::SymbolStyle | LossKind::OverLimit => "symbol_style",
            LossKind::RuleStyle => "rule_style",
            LossKind::LabelStyle => "label_style",
            LossKind::ScaleRangeClamped => "scale_range_clamped",
            LossKind::NestedGroup => "nested_group",
            LossKind::ExternalLayer => "external_layer",
            LossKind::UnsupportedLayer => "unsupported_layer",
            LossKind::LocalRaster => "local_raster",
            LossKind::NoFeatures => "no_features",
            LossKind::ServerDataset => "server_dataset",
            LossKind::Basemap => "basemap",
            LossKind::RasterStyle => "raster_style",
        }
    }
}

/// One part of a map that doesn't carry over, as a map's `loss_report` item.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Loss {
    /// The layer's name, or empty for the map's own.
    pub layer: String,
    pub path: String,
    pub kind: LossKind,
    pub detail: String,
    /// A cut to the dataset itself, which GeoLens can take even if it refuses the map.
    pub dataset_key: Option<String>,
}

/// The loss items of one layer.
pub(super) struct Losses<'a> {
    pub layer: &'a str,
    pub items: &'a mut Vec<Loss>,
}

impl Losses<'_> {
    /// `part` is where in the layer (`style`, `labels`, `zoom`), empty for the layer itself.
    pub fn add(&mut self, part: &str, kind: LossKind, detail: impl Into<String>) {
        self.add_for(part, kind, detail, None);
    }

    pub fn add_for(&mut self, part: &str, kind: LossKind, detail: impl Into<String>, dataset_key: Option<String>) {
        let path = if part.is_empty() { format!("layers[{}]", self.layer) } else { format!("layers[{}].{part}", self.layer) };
        self.items.push(Loss { layer: self.layer.to_string(), path, kind, detail: detail.into(), dataset_key });
    }
}

/// What the styling of one layer becomes.
#[derive(Default)]
pub(super) struct Styled {
    pub paint: Map<String, Value>,
    pub style_config: Option<Value>,
    pub label_config: Option<Value>,
    pub min_zoom: Option<f64>,
    pub max_zoom: Option<f64>,
}

#[derive(Clone, Copy, PartialEq)]
enum Geom {
    Point,
    Line,
    Polygon,
}

impl Geom {
    fn of(g: GeometryType) -> Geom {
        match g {
            GeometryType::Point => Geom::Point,
            GeometryType::Polyline => Geom::Line,
            _ => Geom::Polygon,
        }
    }
    fn color(self) -> &'static str {
        match self {
            Geom::Point => "circle-color",
            Geom::Line => "line-color",
            Geom::Polygon => "fill-color",
        }
    }
}

/// The colour a symbol shows in: RustGIS strokes a line and fills the rest.
fn tint(kind: Geom, s: &Symbol) -> Rgba {
    if kind == Geom::Line { s.stroke } else { s.fill }
}

/// `#rrggbb`: the paint carries a colour's opacity apart.
fn hex(c: Rgba) -> String {
    format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b())
}

/// `rgba(r, g, b, a)`, for a colour whose setting has no opacity of its own.
fn rgba(c: Rgba) -> String {
    format!("rgba({}, {}, {}, {})", c.r(), c.g(), c.b(), alpha(c))
}

fn alpha(c: Rgba) -> f64 {
    (f64::from(c.a()) / 255.0 * 1000.0).round() / 1000.0
}

/// A RustGIS symbol's size or line width as a short decimal (an `f32` widened shows its rounding).
/// They are already CSS pixels, 1/96 inch (a QGIS or ArcGIS style's points are read as 96/72 of
/// them), and RustGIS draws each as one logical pixel on screen, so the web style takes them as
/// they are, as RustGIS's own web style does. Labels are sized otherwise ([`text_px`]).
fn px(v: f32) -> f64 {
    (f64::from(v) * 100.0).round() / 100.0
}

/// A label's size or halo width in CSS pixels. RustGIS keeps those in points of 1/72 inch, and
/// draws each as 1.33 logical pixels.
fn text_px(v: f32) -> f64 {
    (f64::from(v) * 96.0 / 72.0 * 100.0).round() / 100.0
}

/// A whole number as an integer, so the JSON reads `13`, not `13.0`.
pub(super) fn num(v: f64) -> Value {
    if v.fract() == 0.0 && v.abs() < 9e15 { json!(v as i64) } else { json!(v) }
}

/// The MapLibre zoom a scale denominator stands for, unclamped: the constant every GeoLens
/// publishing client and its ArcGIS translator use (zoom 0 at 1:591,657,550.5, for 256-pixel
/// tiles, so MapLibre's 512-pixel zoom is one less), so a scale range publishes the same zooms
/// whichever client sends it and wherever the map is.
fn zoom_at(scale: f64) -> f64 {
    (591_657_550.5 / scale).log2() - 1.0
}

/// A layer's or its labels' zoom limits from scale limits (a smaller scale is a closer view): a
/// minimum zoom at or below 0, or a maximum at or above 24, limits nothing and is dropped; one
/// past the other end is moved to it (`scale_range_clamped`).
pub(super) fn zoom_limits(min_scale: Option<f64>, max_scale: Option<f64>, part: &str, loss: &mut Losses<'_>) -> (Option<f64>, Option<f64>) {
    let at = |s: Option<f64>| s.filter(|s| s.is_finite() && *s > 0.0).map(zoom_at).filter(|z| z.is_finite());
    let round = |z: f64| (z * 10.0).round() / 10.0;
    let lo = match at(min_scale) {
        Some(z) if z > 24.0 => {
            loss.add(
                part,
                LossKind::ScaleRangeClamped,
                format!("shown from 1:{} in, which is past zoom 24: from zoom 24", min_scale.unwrap_or(0.0)),
            );
            Some(24.0)
        }
        Some(z) if z > 0.0 => Some(round(z)),
        _ => None,
    };
    let hi = match at(max_scale) {
        Some(z) if z < 0.0 => {
            loss.add(
                part,
                LossKind::ScaleRangeClamped,
                format!("shown out to 1:{}, which is past zoom 0: to zoom 0", max_scale.unwrap_or(0.0)),
            );
            Some(0.0)
        }
        Some(z) if z < 24.0 => Some(round(z)),
        _ => None,
    };
    (lo, hi)
}

fn column<'a>(ds: &'a Dataset, name: &str) -> Option<(usize, &'a Field)> {
    ds.field_index(name).and_then(|i| ds.fields.get(i).map(|f| (i, f)))
}

/// The paint a symbol gives, with `color` as the layer's colour (a constant or an expression),
/// and the polygon outline the builder keeps apart.
fn symbol_paint(kind: Geom, sym: &Symbol, color: Value, paint: &mut Map<String, Value>, builder: &mut Map<String, Value>) {
    paint.insert(kind.color().into(), color);
    match kind {
        Geom::Polygon => {
            // GeoLens reads a missing fill opacity as 0.3, so a solid fill says 1.
            paint.insert("fill-opacity".into(), num(alpha(sym.fill)));
            if sym.stroke.a() == 0 || sym.stroke_width <= 0.0 {
                builder.insert("stroke_disabled".into(), json!(true));
            } else {
                builder.insert("outline_color".into(), json!(hex(sym.stroke)));
                if sym.stroke.a() < 255 {
                    builder.insert(OUTLINE_ALPHA.into(), num(alpha(sym.stroke)));
                }
                builder.insert("outline_width".into(), num(px(sym.stroke_width)));
            }
        }
        Geom::Line => {
            if sym.stroke.a() < 255 {
                paint.insert("line-opacity".into(), num(alpha(sym.stroke)));
            }
            paint.insert("line-width".into(), num(px(sym.stroke_width)));
        }
        Geom::Point => {
            if sym.fill.a() < 255 {
                paint.insert("circle-opacity".into(), num(alpha(sym.fill)));
            }
            if sym.stroke.a() < 255 {
                paint.insert("circle-stroke-opacity".into(), num(alpha(sym.stroke)));
            }
            paint.insert("circle-radius".into(), num(px(sym.size) / 2.0));
            paint.insert("circle-stroke-color".into(), json!(hex(sym.stroke)));
            paint.insert("circle-stroke-width".into(), num(px(sym.stroke_width)));
        }
    }
}

/// Whether the outline is the darker shade of the fill that classes get on their own, which
/// GeoLens draws as one outline for every class.
fn derived_outline(s: &Symbol) -> bool {
    s.stroke == s.fill.with_alpha(255).shade(0.6)
}

/// What a class draws differently from the first besides its colour, which the paint can't vary.
fn beyond_colour(kind: Geom, base: &Symbol, s: &Symbol) -> Option<&'static str> {
    if s.stroke_width != base.stroke_width {
        Some("width")
    } else if kind == Geom::Point && s.size != base.size {
        Some("size")
    } else if alpha(tint(kind, s)) != alpha(tint(kind, base)) {
        Some("opacity")
    } else if s.stroke != base.stroke && (kind == Geom::Point || (kind == Geom::Polygon && !(derived_outline(s) && derived_outline(base))))
    {
        Some("outline")
    } else {
        None
    }
}

/// `shown` and how many more there are, as a short list.
fn listed(all: &[String]) -> String {
    let shown: Vec<&str> = all.iter().map(String::as_str).take(SHOWN).collect();
    let more = all.len().saturating_sub(SHOWN);
    if more > 0 { format!("{} and {more} more", shown.join(", ")) } else { shown.join(", ") }
}

/// Reports the classes that differ from the first in more than colour.
fn class_differences<'a>(kind: Geom, classes: impl Iterator<Item = (&'a str, &'a Symbol)>, loss: &mut Losses<'_>) {
    let mut classes = classes.peekable();
    let Some(base) = classes.peek().map(|c| *c.1) else { return };
    let differing: Vec<String> =
        classes.filter_map(|(label, s)| beyond_colour(kind, &base, s).map(|what| format!("{label} ({what})"))).collect();
    if !differing.is_empty() {
        loss.add(
            "style",
            LossKind::SymbolStyle,
            format!("{} classes differ from the first in more than colour, drawn as the first: {}", differing.len(), listed(&differing)),
        );
    }
}

/// Every symbol the renderer draws with.
fn symbols(r: &Renderer) -> Vec<&Symbol> {
    match r {
        Renderer::Single(s) | Renderer::Proportional { base: s, .. } => vec![s],
        Renderer::Unique { classes, other, .. } => classes.iter().map(|c| &c.1).chain([other]).collect(),
        Renderer::Graduated { symbols, .. } => symbols.iter().collect(),
    }
}

fn markers(r: &Renderer, loss: &mut Losses<'_>) {
    let mut shapes: Vec<String> = Vec::new();
    for s in symbols(r) {
        if s.marker != Marker::Circle && !shapes.iter().any(|m| m == s.marker.label()) {
            shapes.push(s.marker.label().to_string());
        }
    }
    if !shapes.is_empty() {
        loss.add("style", LossKind::SymbolStyle, format!("{} markers drawn as circles", listed(&shapes)));
    }
}

/// A raster layer's colour ramp and stretch, as the builder's raster settings, and its zoom limits.
/// The server draws a single band through one of a few named colormaps (grey by default) and a
/// colour raster as its colours; anything else is drawn that way, with a `raster_style` item.
pub(super) fn raster(l: &Layer, loss: &mut Losses<'_>) -> Styled {
    use rustgis_map::{Ramp, RasterRenderer, Stretch};
    let mut out = Styled::default();
    let Some(rl) = l.raster.as_ref() else { return out };
    let st = &rl.style;
    let mut builder = Map::new();
    // The upload of a colour raster holds its colour bands whatever draws it, so a style of one of
    // its bands has nothing to apply to.
    let one_band_of = rl
        .preview_ok("reading the bands and value type a publish sends")
        .filter(|r| matches!(r.color, ColorHint::Rgb { .. }) && r.bands.len() >= 3 && !matches!(st.renderer, RasterRenderer::Rgb { .. }));
    if let Some(r) = one_band_of {
        let (renderer, band) = (st.renderer.label(), drawn_band(l, r) + 1);
        loss.add(
            "style",
            LossKind::RasterStyle,
            format!("its {renderer} renderer of band {band} isn't published: GeoLens draws the raster's own colours"),
        );
    }
    match &st.renderer {
        _ if one_band_of.is_some() => {}
        RasterRenderer::Stretch { stops: Some(_), .. } => {
            loss.add("style", LossKind::RasterStyle, "its colours at fixed values aren't published, so it is drawn in grey");
        }
        RasterRenderer::Stretch { ramp, invert, .. } => {
            // GeoLens's gray runs black to white, as RustGIS's own gray does; Greys runs white to
            // black, so it is GeoLens's gray reversed.
            let (name, invert) = match ramp {
                Ramp::Greys => (Some("gray"), !*invert),
                r if *r == Ramp::gray() => (Some("gray"), *invert),
                Ramp::Viridis => (Some("viridis"), *invert),
                Ramp::Inferno => (Some("inferno"), *invert),
                Ramp::Plasma => (Some("plasma"), *invert),
                Ramp::Magma => (Some("magma"), *invert),
                Ramp::Terrain => (Some("terrain"), *invert),
                _ => (None, *invert),
            };
            match name {
                Some(n) if !invert => {
                    builder.insert("colormap".into(), json!(n));
                }
                Some("gray") => loss.add("style", LossKind::RasterStyle, format!("its {} ramp is drawn the other way round", ramp.label())),
                Some(_) => loss.add(
                    "style",
                    LossKind::RasterStyle,
                    format!("its inverted {} ramp isn't published, so it is drawn in grey", ramp.label()),
                ),
                None => loss.add("style", LossKind::RasterStyle, format!("its {} ramp is drawn in grey", ramp.label())),
            }
        }
        RasterRenderer::Rgb { red, .. } => {
            if let Some(r) = rl
                .preview_ok("reading the bands and value type a publish sends")
                .filter(|r| !matches!(r.color, ColorHint::Rgb { .. }) && rgb_bands(l, r).is_none())
            {
                loss.add(
                    "style",
                    LossKind::RasterStyle,
                    format!(
                        "its bands are {} values, not bytes, so band {} alone is sent, drawn in grey",
                        r.data_type,
                        (*red).min(r.bands.len().saturating_sub(1)) + 1
                    ),
                );
            }
        }
        RasterRenderer::Colormap { class_labels, class_colors } => {
            // The upload holds the file's own colour table; edits made to it here are the layer's.
            let edited = match (class_colors.is_empty(), class_labels.is_empty()) {
                (true, true) => None,
                (false, true) => Some("colours"),
                (true, false) => Some("legend labels"),
                (false, false) => Some("colours and legend labels"),
            };
            if let Some(edited) = edited {
                loss.add(
                    "style",
                    LossKind::RasterStyle,
                    format!("its colour table's edited {edited} aren't published: the table is drawn as the file has it"),
                );
            }
        }
        r => loss.add("style", LossKind::RasterStyle, format!("its {} renderer is drawn as a grey stretch", r.label())),
    }
    // GeoLens draws bytes as they are, with the file's colour table: as RustGIS's no stretch does.
    let bytes = rl.preview_ok("reading the value type").is_some_and(|r| r.data_type == "UInt8");
    let raw = match &st.renderer {
        RasterRenderer::Colormap { .. } => true,
        RasterRenderer::Rgb { .. } | RasterRenderer::Stretch { .. } => bytes,
        _ => false,
    };
    match st.stretch {
        _ if one_band_of.is_some() => {}
        Stretch::None if raw => {}
        Stretch::MinMax => {
            builder.insert("stretch".into(), json!("minmax"));
        }
        Stretch::PercentClip { low, high } if (0.0..50.0).contains(&low) && (0.0..50.0).contains(&high) => {
            builder.insert("stretch".into(), json!("percentile"));
            builder.insert("pmin".into(), num(round2(low)));
            builder.insert("pmax".into(), num(round2(100.0 - high)));
        }
        Stretch::StandardDeviation { n } if n > 0.0 => {
            builder.insert("stretch".into(), json!("stddev"));
            builder.insert("sigma".into(), num(round2(n)));
        }
        other => {
            loss.add("style", LossKind::RasterStyle, format!("its {} stretch is drawn from the band's minimum to maximum", other.label()))
        }
    }
    let mut effects = layer_effects(l);
    let own = [
        (l.tone.is_some(), "tone (greyed, lightened or changed in contrast)"),
        (st.dra, "dynamic range adjustment"),
        (st.brightness != 0.0 || st.contrast != 0.0 || st.gamma != 1.0, "brightness, contrast and gamma"),
        (!st.curve.is_identity(), "the tone curve"),
        (!st.mask.is_empty(), "the value mask"),
        (st.rotation != 0.0, "rotation"),
    ]
    .into_iter()
    .filter(|(on, _)| *on)
    .map(|(_, what)| what.to_string());
    effects.extend(own);
    if !effects.is_empty() {
        loss.add("style", LossKind::RasterStyle, format!("not published: {}", listed(&effects)));
    }
    if (builder.contains_key("colormap") || builder.contains_key("stretch"))
        && rl.preview_ok("reading the bands and value type a publish sends").is_some_and(|r| drawn_as_relief(r, drawn_band(l, r)))
    {
        loss.add(
            "style",
            LossKind::RasterStyle,
            "GeoLens draws one-band floating-point rasters as hillshade; the colour stretch is saved but not drawn",
        );
    }
    if !builder.is_empty() {
        out.style_config = Some(json!({"builder": builder}));
    }
    (out.min_zoom, out.max_zoom) = zoom_limits(l.min_scale, l.max_scale, "zoom", loss);
    out
}

/// The band of `r` a raster layer draws, which its publish sends; a colour raster's colour bands
/// are sent whatever it is, and an RGB renderer's red band when its three can't be ([`rgb_bands`]).
pub(super) fn drawn_band(l: &Layer, r: &rustgis_data::raster::Raster) -> usize {
    use rustgis_map::RasterRenderer;
    match l.raster.as_ref().map(|rl| &rl.style.renderer) {
        Some(
            RasterRenderer::Stretch { band, .. }
            | RasterRenderer::Classify { band, .. }
            | RasterRenderer::UniqueValues { band, .. }
            | RasterRenderer::Rgb { red: band, .. },
        ) => (*band).min(r.bands.len().saturating_sub(1)),
        _ => 0,
    }
}

/// The bands an RGB renderer draws as red, green and blue, in that order (with a colour raster's
/// alpha after them), when its publish sends them as a colour raster of their own: when they are
/// bytes, or the raster's own colour bands. None when the raster is sent as it is: a colour
/// raster drawn as bands 1, 2 and 3 already, or bands that are neither.
pub(super) fn rgb_bands(l: &Layer, r: &rustgis_data::raster::Raster) -> Option<Vec<usize>> {
    use rustgis_map::RasterRenderer;
    let Some(RasterRenderer::Rgb { red, green, blue }) = l.raster.as_ref().map(|rl| &rl.style.renderer) else { return None };
    let alpha = matches!(r.color, ColorHint::Rgb { alpha: true }) && r.bands.len() >= 4;
    let mut bands = vec![*red, *green, *blue];
    if bands.iter().any(|b| *b >= r.bands.len()) {
        return None;
    }
    match r.color {
        ColorHint::Rgb { .. } if bands == [0, 1, 2] => return None,
        ColorHint::Rgb { .. } => {}
        _ if r.data_type == "UInt8" => {}
        _ => return None,
    }
    if alpha {
        bands.push(3);
    }
    Some(bands)
}

/// Whether GeoLens takes the file a publish sends of `r` for elevation, which it draws only as
/// hillshade or terrain: one band of floating-point values (its `is_dem_candidate`). Goes when
/// GeoLens draws colour ramps on such a raster.
fn drawn_as_relief(r: &rustgis_data::raster::Raster, band: usize) -> bool {
    use rustgis_data::raster::cogwrite;
    cogwrite::written_bands(r, band).is_ok_and(|b| b.len() == 1) && cogwrite::writes_floats(r, band).unwrap_or(false)
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// A feature layer's paint, classes, labels and zoom limits. `ds` is the layer's data as RustGIS
/// holds it (a streamed layer's view).
pub(super) fn vector(l: &Layer, ds: &Dataset, loss: &mut Losses<'_>) -> Result<Styled, String> {
    let kind = Geom::of(l.geometry_type());
    let mut out = Styled::default();
    let mut builder = Map::new();
    let mut config: Option<Map<String, Value>> = None;
    if kind == Geom::Point {
        markers(&l.renderer, loss);
    }
    let single = |s: &Symbol, out: &mut Styled, builder: &mut Map<String, Value>| {
        symbol_paint(kind, s, json!(hex(tint(kind, s))), &mut out.paint, builder);
    };
    match &l.renderer {
        Renderer::Single(s) => single(s, &mut out, &mut builder),
        Renderer::Unique { expression: Some(e), classes, other, .. } => {
            // Classes by expression have no field for a categorical style to match on.
            let shown = if other.draws(l.geometry_type()) { other } else { classes.first().map_or(other, |c| &c.1) };
            single(shown, &mut out, &mut builder);
            loss.add(
                "style",
                LossKind::RuleStyle,
                format!("{} classes by the expression {e} are drawn in one colour: GeoLens matches classes on a field", classes.len()),
            );
        }
        Renderer::Unique { field, classes, other, class_labels, off, other_off, .. } => match column(ds, field) {
            Some((i, f)) => {
                config = Some(unique(kind, (ds, i, f), (classes, other, class_labels), &mut out, &mut builder, loss)?);
                if !off.is_empty() || *other_off {
                    loss.add(
                        "style",
                        LossKind::SymbolStyle,
                        format!("{} classes switched off are drawn", off.len() + usize::from(*other_off)),
                    );
                }
            }
            None => single(other, &mut out, &mut builder),
        },
        Renderer::Graduated { normalization: Some(_), .. } => {
            // GeoLens classifies one column. Raw values against ratio breaks would draw a wrong map.
            loss.add("style", LossKind::SymbolStyle, "normalized classes are drawn with one symbol");
            single(&l.renderer.base_symbol(), &mut out, &mut builder);
        }
        Renderer::Graduated { field, breaks, symbols, off, .. } => match column(ds, field).filter(|_| !symbols.is_empty()) {
            Some((i, f)) => {
                let decimals = match f.ty {
                    FieldType::Integer => Some(0),
                    // Values not held may have more decimals than those of the view.
                    _ if l.is_streamed() => None,
                    _ => decimals(ds, i)?,
                };
                config = graduated(kind, f, decimals, (breaks, symbols), &mut out, &mut builder, loss);
                if !off.is_empty() {
                    loss.add("style", LossKind::SymbolStyle, format!("{} classes switched off are drawn", off.len()));
                }
            }
            None => single(&l.renderer.base_symbol(), &mut out, &mut builder),
        },
        Renderer::Proportional { field, base, min_size, max_size, min, max, legend_values: _ } => {
            match column(ds, field).filter(|_| kind == Geom::Point) {
                Some((i, f)) => {
                    config = Some(proportional(f, base, (*min_size, *max_size), (*min, *max), &mut out, loss));
                    if lacks_number(ds, i)? {
                        loss.add(
                            "style",
                            LossKind::SymbolStyle,
                            "features without a value are hidden in GeoLens and drawn at the base size in RustGIS",
                        );
                    }
                }
                None => single(base, &mut out, &mut builder),
            }
        }
    }
    if !l.legend_values().is_empty() {
        loss.add("style", LossKind::SymbolStyle, "the values chosen for its legend of sizes are left out");
    }
    if l.renderer.heading().is_some() {
        loss.add("style", LossKind::SymbolStyle, "the heading over its classes is left out");
    }
    strokes_and_fills(l, kind, &mut out.paint, loss);
    if kind == Geom::Polygon && l.no_fill.is_some() {
        out.paint.insert("fill-opacity".into(), json!(0));
    }
    effects(l, &mut builder, loss);
    if let Some(a) = builder.remove(OUTLINE_ALPHA).and_then(|a| a.as_f64()) {
        loss.add(
            "style",
            LossKind::SymbolStyle,
            format!("its outline is {}% opaque here and drawn solid in GeoLens, which has no outline opacity", (a * 100.0).round()),
        );
    }
    if !builder.is_empty() {
        config.get_or_insert_with(Map::new).insert("builder".into(), Value::Object(builder));
    }
    out.style_config = config.filter(|c| !c.is_empty()).map(Value::Object);
    out.label_config = labels(l, ds, kind, loss);
    (out.min_zoom, out.max_zoom) = zoom_limits(l.min_scale, l.max_scale, "zoom", loss);
    Ok(out)
}

/// Whether zoom limits leave no zoom to show at (the scale range's ends the wrong way round),
/// which RustGIS doesn't draw at any scale either: published as they are, and said.
pub(super) fn shows_at_no_zoom(
    lo: Option<f64>,
    hi: Option<f64>,
    (part, kind): (&str, LossKind),
    what: &str,
    loss: &mut Losses<'_>,
) -> bool {
    let empty = matches!((lo, hi), (Some(lo), Some(hi)) if lo > hi);
    if empty {
        loss.add(part, kind, format!("{what} at no scale: its scale range ends before it starts, so it isn't drawn in RustGIS or GeoLens"));
    }
    empty
}

/// Whether any feature has no number in the field.
fn lacks_number(ds: &Dataset, fi: usize) -> Result<bool, String> {
    for row in 0..ds.features.len() {
        if row.is_multiple_of(4096) {
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
        }
        if ds.value(row, fi).as_f64().is_none() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn contains_text(ds: &Dataset, fi: usize, text: &str) -> Result<bool, String> {
    for row in 0..ds.features.len() {
        if row.is_multiple_of(4096) {
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
        }
        if ds.value(row, fi).as_str() == Some(text) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn unique(
    kind: Geom,
    (ds, fi, f): (&Dataset, usize, &Field),
    (classes, other, labels): (&[(String, Symbol)], &Symbol, &std::collections::BTreeMap<String, String>),
    out: &mut Styled,
    builder: &mut Map<String, Value>,
    loss: &mut Losses<'_>,
) -> Result<Map<String, Value>, String> {
    class_differences(kind, classes.iter().map(|c| (c.0.as_str(), &c.1)).chain([("all other values", other)]), loss);
    // RustGIS keeps the features without a value in a class of its own.
    let null_label = Cell::Null.to_string();
    let fallback = hex(tint(kind, other));
    let null_class = classes.iter().find(|c| c.0 == null_label);
    let null_color = null_class.map_or_else(|| fallback.clone(), |c| hex(tint(kind, &c.1)));
    // A MapLibre `match` takes labels of one kind, whole numbers or text, none twice. A class value
    // that isn't one (a decimal, a boolean) is left out of the paint and the classes.
    let mut seen = std::collections::HashSet::new();
    let mut pairs: Vec<Value> = Vec::new();
    let mut cats: Vec<Value> = Vec::new();
    let mut left_out = Vec::new();
    // The class for nothing is the null branch, unless a text value reads the same as its name.
    let keep_null_class = null_class.is_some() && f.ty == FieldType::Text && contains_text(ds, fi, &null_label)?;
    for (value, sym) in classes.iter().filter(|c| c.0 != null_label || keep_null_class) {
        let v = match (f.ty, value.trim().parse::<f64>()) {
            (FieldType::Text, _) => Some(json!(value)),
            (FieldType::Integer | FieldType::Double, Ok(x)) if x.is_finite() && x.fract() == 0.0 => Some(num(x)),
            _ => None,
        };
        match v {
            Some(v) if seen.insert(v.to_string()) => {
                let color = hex(tint(kind, sym));
                pairs.push(v.clone());
                pairs.push(json!(color));
                let label = labels.get(value).map_or(value.as_str(), String::as_str);
                cats.push(json!({"value": v, "label": label, "color": color}));
            }
            Some(_) => {}
            None => left_out.push(value.clone()),
        }
    }
    if !left_out.is_empty() {
        loss.add(
            "style",
            LossKind::RuleStyle,
            format!("{} class values GeoLens can't match are drawn in the other values' colour: {}", left_out.len(), listed(&left_out)),
        );
    }
    let get = json!(["get", f.name]);
    let color = if pairs.is_empty() && null_color == fallback {
        json!(fallback)
    } else if pairs.is_empty() {
        json!(["case", ["==", get, null], null_color, fallback])
    } else {
        let mut m = vec![json!("match"), get.clone()];
        m.extend(pairs);
        m.push(json!(fallback));
        json!(["case", ["==", get, null], null_color, m])
    };
    let base = classes.first().map_or(other, |c| &c.1);
    symbol_paint(kind, base, color, &mut out.paint, builder);
    let mut config = Map::new();
    if !cats.is_empty() {
        config.insert("mode".into(), json!("categorical"));
        config.insert("column".into(), json!(f.name));
        config.insert("ramp".into(), json!("custom"));
        config.insert("categories".into(), Value::Array(cats));
    }
    Ok(config)
}

/// The first value above the class that ends at `upper`: RustGIS puts an edge value in the lower
/// class (`v <= upper`) and a MapLibre `step` in the upper one. With the field's `decimals` it is
/// the next value at that precision, so a bound reads as its data does; without, the next float.
fn above(upper: f64, decimals: Option<i32>) -> f64 {
    let Some(d) = decimals else { return upper.next_up() };
    let scale = 10f64.powi(d);
    let units = (upper * scale).round();
    // A computed bound can fall just short of a field value even when scaling rounds it up.
    let nearest = units / scale;
    if nearest > upper && nearest.is_finite() {
        return nearest;
    }
    let next = (units + 1.0) / scale;
    if next > upper { next } else { upper.next_up() }
}

/// The most decimals any of the field's values is written with, up to 9 (`None` past that):
/// whole numbers in a real field have none.
fn decimals(ds: &Dataset, fi: usize) -> Result<Option<i32>, String> {
    use std::fmt::Write;
    let mut most = 0;
    let mut scale = 1.0;
    let mut text = String::new();
    for row in 0..ds.features.len() {
        if row.is_multiple_of(4096) {
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
        }
        let Some(v) = ds.value(row, fi).as_f64() else { continue };
        // A value that round-trips at the precision already seen can't need more digits.
        if (v * scale).round() / scale == v {
            continue;
        }
        text.clear();
        write!(text, "{v}").map_err(|e| e.to_string())?;
        most = most.max(text.split_once('.').map_or(0, |(_, f)| f.len()));
        if most > 9 {
            return Ok(None);
        }
        scale = 10f64.powi(most as i32);
    }
    Ok(Some(most as i32))
}

fn graduated(
    kind: Geom,
    f: &Field,
    decimals: Option<i32>,
    (breaks, symbols): (&[f64], &[Symbol]),
    out: &mut Styled,
    builder: &mut Map<String, Value>,
    loss: &mut Losses<'_>,
) -> Option<Map<String, Value>> {
    let n = breaks.len().min(symbols.len());
    let names: Vec<String> = (1..=symbols.len()).map(|i| format!("class {i}")).collect();
    class_differences(kind, names.iter().map(String::as_str).zip(symbols.iter()), loss);
    let first = symbols.first()?;
    // At the field's precision several bounds can give the same stop. No value can fall
    // in the intervening classes, so the last transition sets the colour at that stop.
    let mut colors = vec![hex(tint(kind, first))];
    let mut stops: Vec<f64> = Vec::new();
    for i in 1..n {
        let (Some(b), Some(s)) = (breaks.get(i - 1), symbols.get(i)) else { break };
        let stop = above(*b, decimals);
        if stops.last() == Some(&stop) {
            *colors.last_mut()? = hex(tint(kind, s));
        } else if stop.is_finite() && stops.last().is_none_or(|last| stop > *last) {
            stops.push(stop);
            colors.push(hex(tint(kind, s)));
        }
    }
    // A feature without a number draws as the first class in RustGIS.
    let null_color = colors[0].clone();
    let get = json!(["get", f.name]);
    let by_value = if stops.is_empty() {
        json!(colors[0])
    } else {
        let mut step = vec![json!("step"), get.clone(), json!(colors[0])];
        for (s, c) in stops.iter().zip(colors.iter().skip(1)) {
            step.push(num(*s));
            step.push(json!(c));
        }
        Value::Array(step)
    };
    if stops.is_empty() {
        symbol_paint(kind, first, by_value, &mut out.paint, builder);
        return None;
    }
    symbol_paint(kind, first, json!(["case", ["==", get, null], null_color, by_value]), &mut out.paint, builder);
    let mut config = Map::new();
    config.insert("mode".into(), json!("graduated"));
    config.insert("column".into(), json!(f.name));
    config.insert("ramp".into(), json!("custom"));
    config.insert("classCount".into(), json!(colors.len()));
    // The bounds are the classes, whatever method found them: the builder keeps manual ones.
    config.insert("method".into(), json!("manual"));
    config.insert("breaks".into(), Value::Array(stops.iter().map(|s| num(*s)).collect()));
    config.insert("colors".into(), json!(colors));
    config.insert("nullColor".into(), json!(null_color));
    config.insert("target".into(), json!("color"));
    Some(config)
}

/// Marker sizes growing with a value become a few size classes (RustGIS scales continuously, by
/// the square root of the value's place in its range).
fn proportional(
    f: &Field,
    base: &Symbol,
    (min_size, max_size): (f32, f32),
    (min, max): (f64, f64),
    out: &mut Styled,
    loss: &mut Losses<'_>,
) -> Map<String, Value> {
    let radius = |t: f64| (px(min_size) + (px(max_size) - px(min_size)) * t.sqrt()) / 2.0;
    let mut builder = Map::new();
    let mut config = Map::new();
    // Steps must rise, so a range too narrow to cut into classes (values a rounding apart) is none.
    let step = (max - min) / SIZE_CLASSES as f64;
    let class_size = |i: usize| (radius((i as f64 + 0.5) / SIZE_CLASSES as f64) * 100.0).round() / 100.0;
    let mut breaks: Vec<f64> = Vec::new();
    let mut sizes: Vec<f64> = vec![class_size(0)];
    for i in 1..SIZE_CLASSES {
        let b = min + step * i as f64;
        if min.is_finite() && max.is_finite() && b.is_finite() && b > min && breaks.last().is_none_or(|last| b > *last) {
            breaks.push(b);
            sizes.push(class_size(i));
        }
    }
    if breaks.is_empty() {
        // RustGIS puts a value with no range at the middle of it and still takes the square root.
        let mut sym = *base;
        sym.size = min_size + (max_size - min_size) * 0.5_f32.sqrt();
        symbol_paint(Geom::Point, &sym, json!(hex(base.fill)), &mut out.paint, &mut builder);
        return config;
    }
    loss.add("style", LossKind::SymbolStyle, format!("sizes that grow with {} are drawn in {} size classes", f.name, sizes.len()));
    symbol_paint(Geom::Point, base, json!(hex(base.fill)), &mut out.paint, &mut builder);
    let get = json!(["get", f.name]);
    let mut expr = vec![json!("step"), get.clone(), json!(sizes[0])];
    for (b, s) in breaks.iter().zip(sizes.iter().skip(1)) {
        expr.push(num(*b));
        expr.push(json!(s));
    }
    out.paint.insert("circle-radius".into(), json!(["case", ["==", get, null], 0, expr]));
    config.insert("mode".into(), json!("graduated"));
    config.insert("target".into(), json!("radius"));
    config.insert("column".into(), json!(f.name));
    config.insert("classCount".into(), json!(sizes.len()));
    config.insert("method".into(), json!("manual"));
    config.insert("breaks".into(), Value::Array(breaks.iter().map(|b| num(*b)).collect()));
    config.insert("sizes".into(), Value::Array(sizes.iter().map(|s| num(*s)).collect()));
    config.insert("sizeRange".into(), json!([num(px(min_size) / 2.0), num(px(max_size) / 2.0)]));
    config
}

/// Stacked strokes and fills: one plain line stroke carries over (its colour, width and dashes);
/// more, or a polygon's fill layers, are drawn with the symbol's.
fn strokes_and_fills(l: &Layer, kind: Geom, paint: &mut Map<String, Value>, loss: &mut Losses<'_>) {
    let class_stacks = match &l.renderer {
        Renderer::Unique { class_strokes, other_strokes, class_fills, other_fills, .. } => {
            class_strokes.len() + usize::from(!other_strokes.is_empty()) + class_fills.len() + usize::from(!other_fills.is_empty())
        }
        Renderer::Graduated { class_strokes, class_fills, .. } => class_strokes.len() + class_fills.len(),
        _ => 0,
    };
    if class_stacks > 0 {
        loss.add(
            "style",
            LossKind::SymbolStyle,
            format!("{class_stacks} classes' own stacked strokes or fills are drawn with their class's symbol"),
        );
    }
    match (kind, l.line_strokes.as_slice()) {
        (Geom::Line, [one]) if one.offset == 0.0 && one.markers.is_none() => {
            if one.fade().is_some_and(|g| g.from != g.to) {
                loss.add("style", LossKind::SymbolStyle, "a colour gradient along the line is drawn in its middle colour");
            }
            if let Some(c) = one.fade().map(|g| g.from.lerp(g.to, 0.5)).or(one.color) {
                // The stroke's whole colour: the symbol's opacity goes with the symbol's colour.
                paint.insert("line-color".into(), json!(hex(c)));
                paint.insert("line-opacity".into(), num(alpha(c)));
            }
            let width = one.width.map(px);
            if let Some(w) = width {
                paint.insert("line-width".into(), num(w));
            }
            if let Some(dash) = one.dash {
                // MapLibre measures dashes in line widths, RustGIS in points.
                let w = width.or_else(|| paint.get("line-width").and_then(Value::as_f64)).filter(|w| *w > 0.0).unwrap_or(1.0);
                let steps: Vec<Value> = dash.steps().iter().map(|s| num((f64::from(*s) / w * 100.0).round() / 100.0)).collect();
                paint.insert("line-dasharray".into(), Value::Array(steps));
            }
        }
        (_, []) => {}
        (_, strokes) => {
            loss.add("style", LossKind::SymbolStyle, format!("{} stacked strokes are drawn as the symbol's one", strokes.len()));
        }
    }
    if kind == Geom::Polygon && !l.fill_layers.is_empty() {
        loss.add("style", LossKind::SymbolStyle, format!("{} stacked fills are drawn as the symbol's fill colour", l.fill_layers.len()));
    }
}

/// The effects any layer can have that GeoLens has no counterpart for.
fn layer_effects(l: &Layer) -> Vec<String> {
    let mut dropped = Vec::new();
    if l.blend != Blend::Normal {
        dropped.push(format!("{} blending", l.blend.label()));
    }
    if l.feature_blend != Blend::Normal {
        dropped.push(format!("{} blending of its features", l.feature_blend.label()));
    }
    for (on, what) in [
        (l.mask.is_some(), "mask"),
        (l.raster_mask.is_some(), "value mask"),
        (l.time.is_some(), "its time binding (GeoLens shows the whole layer at once)"),
    ] {
        if on {
            dropped.push(what.to_string());
        }
    }
    dropped
}

/// Effects and settings GeoLens has no counterpart for, and an extrusion by a field.
fn effects(l: &Layer, builder: &mut Map<String, Value>, loss: &mut Losses<'_>) {
    let mut dropped = layer_effects(l);
    for (on, what) in [
        (l.shadow.is_some(), "drop shadow"),
        (l.glow.is_some(), "outer glow"),
        (l.aggregation.is_some(), "binned or clustered points"),
        (l.diagram.is_some(), "charts"),
        (l.marker_rotation.is_some(), "marker rotation"),
        (!l.symbol_by.is_empty(), "symbol expressions"),
        (l.size_by.is_some() && rustgis_map::symbol_by::SizeBy::applies_to(l), "sizes by a field"),
        (l.reference_scale.is_some(), "a reference scale"),
        (l.merges(), "features merged by class"),
        (l.inverts(), "the fill outside its polygons"),
        (l.stroke_levels, "symbol levels"),
    ] {
        if on {
            dropped.push(what.to_string());
        }
    }
    if let Some(e) = &l.extrusion {
        match e.field.as_deref().filter(|f| l.dataset.field_index(f).is_some()) {
            Some(field) => {
                builder.insert("height_column".into(), json!(field));
                if e.factor != 1.0 && e.factor.is_finite() {
                    builder.insert("height_scale".into(), num(e.factor));
                }
            }
            None => dropped.push("an extrusion of one height".to_string()),
        }
    }
    let scaled: Vec<String> =
        l.display_filters.iter().filter(|f| !f.where_.trim().is_empty()).map(|f| format!("display filter {}", f.name)).collect();
    if !scaled.is_empty() {
        loss.add("style", LossKind::SymbolStyle, format!("{} aren't published, so their features show: {}", scaled.len(), listed(&scaled)));
    }
    if !dropped.is_empty() {
        loss.add("style", LossKind::SymbolStyle, format!("not published: {}", listed(&dropped)));
    }
}

/// Where a point's label sits, as the builder's text anchor and an offset of 0.8 em (GeoLens's own
/// case of a label above a point), for a placement
/// other than RustGIS's default (above the point), which is GeoLens's too.
fn anchor(p: LabelPlacement) -> Option<(&'static str, [f64; 2])> {
    Some(match p {
        LabelPlacement::Center => ("center", [0.0, 0.0]),
        LabelPlacement::Above => ("bottom", [0.0, -0.8]),
        LabelPlacement::Below => ("top", [0.0, 0.8]),
        LabelPlacement::Left => ("right", [-0.8, 0.0]),
        LabelPlacement::Right => ("left", [0.8, 0.0]),
        LabelPlacement::AboveRight => ("bottom-left", [0.6, -0.6]),
        LabelPlacement::AboveLeft => ("bottom-right", [-0.6, -0.6]),
        LabelPlacement::BelowRight => ("top-left", [0.6, 0.6]),
        LabelPlacement::BelowLeft => ("top-right", [-0.6, 0.6]),
        _ => return None,
    })
}

/// The Default label class as the builder's labels; other classes and what the builder has no
/// setting for are loss items.
fn labels(l: &Layer, ds: &Dataset, kind: Geom, loss: &mut Losses<'_>) -> Option<Value> {
    let lb = &l.labels;
    if !lb.enabled {
        return None;
    }
    let extra = lb.classes.iter().filter(|c| c.visible).count();
    if extra > 0 {
        loss.add("labels", LossKind::LabelStyle, format!("{extra} label classes besides Default aren't published"));
    }
    let c: &LabelClass = &lb.default;
    if !c.visible {
        return None;
    }
    // A text expression that reads comes before the field, as the map draws it.
    let Some((_, f)) = column(ds, &c.field).filter(|_| !labels_by_text(c, ds)) else {
        loss.add("labels", LossKind::LabelStyle, "labels from an expression aren't published, as GeoLens labels from one field");
        return None;
    };
    let mut cfg = Map::new();
    cfg.insert("column".into(), json!(f.name));
    // GeoLens takes sizes above 0 up to 512 and halos up to 20 wide, and refuses the map otherwise.
    let size = text_px(c.size);
    let fitted = if size.is_finite() { size.clamp(0.5, MAX_LABEL_SIZE) } else { 10.0 };
    if fitted != size {
        loss.add(
            "labels",
            LossKind::LabelStyle,
            format!("its size of {} points is published as {} pixels, a size GeoLens takes", c.size, fitted),
        );
    }
    cfg.insert("fontSize".into(), num(fitted));
    cfg.insert("textColor".into(), json!(hex(c.color)));
    if c.color.a() < 255 {
        cfg.insert("textOpacity".into(), num(alpha(c.color)));
    }
    if c.halo {
        let halo = c.halo_color_for(c.color);
        cfg.insert("haloColor".into(), json!(if halo.a() < 255 { rgba(halo) } else { hex(halo) }));
        let width = c.halo_width.map_or(1.5, text_px);
        let fitted = if width.is_finite() { width.clamp(0.0, MAX_HALO_WIDTH) } else { 1.5 };
        if fitted != width {
            loss.add(
                "labels",
                LossKind::LabelStyle,
                format!("its halo of {width} pixels is published as {fitted}, the widest GeoLens takes"),
            );
        }
        cfg.insert("haloWidth".into(), num(fitted));
    } else {
        cfg.insert("haloWidth".into(), json!(0));
    }
    let mut approx: Vec<String> = Vec::new();
    match (kind, c.placement) {
        (Geom::Line, LabelPlacement::Parallel | LabelPlacement::Curved) => {
            cfg.insert("placement".into(), json!("line"));
        }
        (Geom::Point, p) => match anchor(p) {
            Some((a, offset)) => {
                cfg.insert("textAnchor".into(), json!(a));
                cfg.insert("textOffset".into(), json!(offset.map(num)));
            }
            None if p == LabelPlacement::Perpendicular => approx.push("placement square to a line".into()),
            None => {}
        },
        (_, LabelPlacement::Auto | LabelPlacement::Parallel | LabelPlacement::Curved) => {}
        (_, p) => approx.push(format!("placement {p:?}")),
    }
    let (lo, hi) = zoom_limits(c.min_scale, c.max_scale, "labels", loss);
    if shows_at_no_zoom(lo, hi, ("labels", LossKind::LabelStyle), "its labels show", loss) {
        return None;
    }
    if let Some(z) = lo {
        cfg.insert("minZoom".into(), num(z));
    }
    if let Some(z) = hi {
        cfg.insert("maxZoom".into(), num(z));
    }
    for (on, what) in [
        (c.where_.as_deref().is_some_and(|w| !w.trim().is_empty()), "the class's query"),
        (c.by.size.is_some(), "sizes from an expression"),
        (c.by.color.is_some(), "colours from an expression"),
        (c.by.angle.is_some(), "angles from an expression"),
        (c.bold, "bold"),
        (c.italic, "italic"),
        (c.font.is_some(), "the font"),
        (c.background.is_some(), "the background"),
        (c.offset != [0.0; 2], "the offset"),
        (c.wrap_char.is_some() || c.wrap_length > 0, "wrapping"),
        (c.closest.is_some() || c.farthest.is_some(), "the viewing distance range"),
        (c.spacing != 0.0, "letter spacing"),
        (c.stack || c.min_size.is_some() || !c.fit.is_off(), "stacking and shrinking to fit"),
        (c.other_positions, "trying other positions"),
        (c.repeat.is_some() || c.line_offset != 0.0 || c.overrun.is_some(), "repeats and offsets along a line"),
        (c.callout.is_some() || c.callout_from.is_some(), "callouts"),
        (c.guide.is_some() || c.square_to.is_some(), "guide lines"),
        (c.show_all, "labels drawn over each other"),
        (c.slide, "labels that slide along their lines when dragged"),
        (!c.moved.is_empty(), "the places labels were moved to by hand"),
        (c.priority.is_some() || c.remove_duplicates.is_some() || c.repel.is_some(), "label priority and duplicates"),
    ] {
        if on {
            approx.push(what.to_string());
        }
    }
    if !approx.is_empty() {
        loss.add("labels", LossKind::LabelStyle, format!("not published: {}", listed(&approx)));
    }
    Some(Value::Object(cfg))
}
