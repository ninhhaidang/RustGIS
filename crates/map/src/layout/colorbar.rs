//! The colorbar's ticks and the colour scale it shows.

use super::*;

/// Which side of a colorbar its tick labels sit on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TickSide {
    /// Below a horizontal bar, right of a vertical one.
    #[default]
    End,
    /// Above a horizontal bar, left of a vertical one.
    Start,
}

impl TickSide {
    /// A side by name: `below`/`right`/`end` or `above`/`left`/`start`.
    pub fn from_name(s: &str) -> Option<TickSide> {
        match s.trim().to_ascii_lowercase().as_str() {
            "below" | "right" | "end" | "bottom" => Some(TickSide::End),
            "above" | "left" | "start" | "top" => Some(TickSide::Start),
            _ => None,
        }
    }
}

/// Labelled values a colorbar shows at most.
pub const MAX_COLORBAR_TICKS: usize = 21;

/// Most decimals a colorbar's labels are written with.
pub const MAX_COLORBAR_DECIMALS: u8 = 6;

pub(super) fn ticks() -> usize {
    5
}

/// What a colorbar draws: a raster layer's colour scale, or a vector layer's Graduated Colors classes.
#[derive(Clone, Debug, PartialEq)]
pub enum ColorScale {
    /// A continuous ramp from `lo` to `hi`, its colours evenly spaced over the values.
    Ramp { lo: f64, hi: f64, colors: Vec<Rgba> },
    /// A raster's colours at fixed values (#4002), its `stops` ascending, each labelled. Mixed, the
    /// bar runs from the first stop to the last, and `colors` are at values along it, every stop's
    /// own among them, so a colour is drawn at its value however close its neighbours are.
    /// `stepped`, they are the stops' own, a box each, all as wide, from its value up.
    Stops { stops: Vec<f64>, colors: Vec<(f64, Rgba)>, stepped: bool },
    /// Classes, each bounded by two of `edges` (one more than there are colours).
    Steps { edges: Vec<f64>, colors: Vec<Rgba> },
    /// A colour per value.
    Values(Vec<(f64, Rgba)>),
    /// A vector layer's Graduated Colors classes (#5197): a box each, all as wide, low to high,
    /// and the numbers written at their edges, one edge more than there are colours. An open end
    /// has none; where a class switched off is left out, the edge between its neighbours has two,
    /// the upper bound of the class below and the lower bound of the class above. Bounds of a field
    /// divided by another are `normalized`, written by [`crate::symbology::graduated_bound`].
    Classes { edges: Vec<Vec<f64>>, colors: Vec<Rgba>, normalized: bool },
}

/// Most values a colorbar gives a block of their own (unique values, colour tables).
pub const MAX_COLORBAR_VALUES: usize = 64;

/// Colours sampled along a continuous colorbar.
pub(super) const RAMP_SAMPLES: usize = 256;

/// The raster layer a colorbar shows: `layer` by name, or the topmost raster the map shows (its
/// groups visible too) with a colour scale ([`color_scale`]) that isn't drawn by classes: a legend lists those (#1679), and a colorbar
/// of their codes would be the only key a land cover had. An RGB composite or a land cover over a
/// DEM leaves it to the DEM. A raster on a ramp (Stretch, a tinted hillshade) whose pixels aren't
/// read yet keeps its place: it is returned with no colour scale to show, rather than the one of
/// a raster under it.
///
/// A layer named is a raster or a vector layer drawn by Graduated Colors with classes: any other
/// is refused ([`colorbar_refusal`]). None named, a vector layer is never the one.
pub fn colorbar_layer<'a>(map: &'a Map, layer: Option<&str>) -> Option<&'a Layer> {
    match layer {
        Some(n) => map.layer_by_name(n).filter(|l| colorbar_shows(l)),
        None => map.layers.iter().filter(|l| map.shows(l)).find(|l| {
            l.raster.as_ref().is_some_and(|r| match r.data {
                None => {
                    r.style.renderer.stops().is_some()
                        || matches!(r.style.renderer, RasterRenderer::Stretch { .. } | RasterRenderer::ShadedRelief { ramp: Some(_), .. })
                }
                Some(_) => !r.style.renderer.draws_classes() && color_scale(r).is_some(),
            })
        }),
    }
}

/// A raster layer's colour scale as the map draws it (stretch, enhancement and all), or `None`
/// when it has none: RGB, a hillshade with neither a tint nor stops, or pixels that couldn't be
/// read.
pub fn color_scale(rl: &RasterLayer) -> Option<ColorScale> {
    let r = rl.preview_ok("drawing the legend's colour scale")?;
    let mask = &rl.style.mask;
    // Coloured without the mask, so a hidden value leaves no gap in the bar.
    let style = RasterStyle { mask: RasterMask::default(), ..rl.style.clone() };
    let masked = rl.masked_stats();
    let view_stats = masked.as_deref().map(Vec::as_slice);
    let band = style.renderer.bands().first().copied().unwrap_or(0);
    let stats = view_stats.and_then(|s| s.first()).or_else(|| r.bands.get(band).map(|b| &b.stats))?;
    let colorizer = Colorizer::new(&style, r, view_stats);
    // A relief's bar is the colour of its flat ground: under the balanced light (#1977), flat
    // ground's own hillshade, which keeps the ramp's colour; under the plain light, full light.
    let shade = match style.renderer {
        RasterRenderer::ShadedRelief { altitude, balanced: true, .. } => {
            Some(crate::raster::hillshade(&[0.0; 9], 1.0, 1.0, 0.0, altitude, 1.0))
        }
        RasterRenderer::ShadedRelief { .. } => Some(255),
        _ => None,
    };
    let at = |v: f64| colorizer.key_color(&[v as f32], shade).map(Rgba);
    match &style.renderer {
        // Colours at fixed values (#4002), on a grey relief too: from the first to the last,
        // whatever the stretch, which doesn't set them.
        renderer if let Some(own) = renderer.stops() => {
            let stops: Vec<f64> = own.at().iter().map(|(v, _)| *v).collect();
            let (lo, hi) = (*stops.first()?, *stops.last()?);
            let mut values = stops.clone();
            if !own.stepped() {
                values.extend((1..RAMP_SAMPLES - 1).map(|i| lo + (hi - lo) * i as f64 / (RAMP_SAMPLES - 1) as f64));
                values.sort_by(f64::total_cmp);
                values.dedup();
            }
            let colors = values.into_iter().map(|v| (v, at(v).unwrap_or_else(|| own.color(v as f32)))).collect();
            Some(ColorScale::Stops { stops, colors, stepped: own.stepped() })
        }
        RasterRenderer::Stretch { .. } | RasterRenderer::ShadedRelief { ramp: Some(_), .. } => {
            let n = Normalizer::drawn(&style, r, 0, stats);
            let (lo, hi) = (n.lo, n.hi);
            let colors = (0..RAMP_SAMPLES)
                .map(|i| at(lo + (hi - lo) * i as f64 / (RAMP_SAMPLES - 1) as f64).unwrap_or(Rgba::new(0, 0, 0, 0)))
                .collect();
            Some(ColorScale::Ramp { lo, hi, colors })
        }
        RasterRenderer::Classify { breaks, ramp, .. } => {
            let first = *breaks.first()?;
            let mut edges = vec![if stats.min.is_finite() { stats.min.min(first) } else { first }];
            edges.extend(breaks.iter().copied());
            // Each class's colour from a value inside it, so the enhancement applies as on the map.
            let colors = edges
                .windows(2)
                .enumerate()
                .map(|(i, w)| {
                    match w {
                        [a, b] if a < b => at((a + b) / 2.0),
                        [_, b] => at(*b),
                        _ => None,
                    }
                    .unwrap_or_else(|| style.renderer.classify_color(i).unwrap_or_else(|| ramp.pick(i, breaks.len())))
                })
                .collect();
            Some(ColorScale::Steps { edges, colors })
        }
        RasterRenderer::UniqueValues { values, .. } => {
            let v: Vec<(f64, Rgba)> = values
                .iter()
                .filter(|(v, _)| !mask.hides(*v as f32))
                .take(MAX_COLORBAR_VALUES)
                .map(|(v, c)| (*v, at(*v).unwrap_or(*c)))
                .collect();
            (!v.is_empty()).then_some(ColorScale::Values(v))
        }
        RasterRenderer::Colormap { .. } => {
            let cats = r.bands.first().and_then(|b| b.stats.categories.as_ref())?;
            let v: Vec<(f64, Rgba)> =
                cats.iter().filter(|v| !mask.hides(**v as f32)).filter_map(|v| at(*v).map(|c| (*v, c))).take(MAX_COLORBAR_VALUES).collect();
            (!v.is_empty()).then_some(ColorScale::Values(v))
        }
        RasterRenderer::Rgb { .. } | RasterRenderer::ShadedRelief { ramp: None, .. } => None,
    }
}

/// What a colorbar can show, said where a layer named for one can't be.
pub const COLORBAR_SHOWS: &str = "a colorbar shows a raster layer's colour scale or the classes of a vector layer drawn by \
     Graduated Colors without stacked strokes or fills";

/// Why a colorbar can't show `l`, named as its layer (#5197): `None` for a raster, or a vector
/// layer drawn by Graduated Colors with classes and no symbol stack ([`colorbar_shows`]);
/// otherwise what draws it (a stack of strokes or fills, whose colours a colorbar doesn't
/// follow, [`stacked`]), and what a colorbar shows.
pub fn colorbar_refusal(l: &Layer) -> Option<String> {
    use crate::symbology::Renderer;
    let drawn = match &l.renderer {
        _ if colorbar_shows(l) => return None,
        _ if l.geometry_type() == rustgis_data::GeometryType::None => "is a table, with nothing drawn",
        Renderer::Graduated { breaks, .. } if !breaks.is_empty() && !l.bins_points() && stacked(l) => {
            "is drawn by Graduated Colors with stacked strokes or fills, whose colours a colorbar doesn't follow"
        }
        Renderer::Graduated { breaks, .. } if breaks.is_empty() => "is drawn by Graduated Colors with no classes",
        Renderer::Graduated { .. } => "is drawn as bins or a heat map",
        Renderer::Single(_) => "is drawn by a single symbol",
        Renderer::Unique { .. } => "is drawn by Unique Values",
        Renderer::Proportional { .. } => "is drawn by Proportional Symbols",
    };
    Some(format!("'{}' {drawn}: {COLORBAR_SHOWS}", l.name))
}

/// Whether a colorbar can show `l`, named as its layer: a raster, or a vector layer with
/// geometry drawn by Graduated Colors with classes, its features drawn as such (not as bins or a
/// heat map) and without a symbol stack ([`stacked`]), so each class shows its symbol's plain
/// colour ([`class_colour`]). [`colorbar_refusal`] says why not.
pub fn colorbar_shows(l: &Layer) -> bool {
    l.is_raster()
        || (l.geometry_type() != rustgis_data::GeometryType::None
            && !l.bins_points()
            && matches!(&l.renderer, crate::symbology::Renderer::Graduated { breaks, .. } if !breaks.is_empty())
            && !stacked(l))
}

/// Whether vector layer `l` is drawn with a symbol stack for its geometry: a line's or point's
/// strokes (`Layer::line_strokes`, or a class's own), a polygon's fill layers
/// (`Layer::fill_layers`, or a class's own). A class's empty stack is none, as the map draws it.
pub(super) fn stacked(l: &Layer) -> bool {
    use crate::symbology::Renderer;
    let (class_strokes, class_fills) = match &l.renderer {
        Renderer::Graduated { class_strokes, class_fills, .. } => {
            (class_strokes.values().any(|s| !s.is_empty()), class_fills.values().any(|f| !f.is_empty()))
        }
        Renderer::Unique { class_strokes, class_fills, .. } => {
            (class_strokes.values().any(|s| !s.is_empty()), class_fills.values().any(|f| !f.is_empty()))
        }
        Renderer::Single(_) | Renderer::Proportional { .. } => (false, false),
    };
    match l.geometry_type() {
        rustgis_data::GeometryType::Polyline | rustgis_data::GeometryType::Point => !l.line_strokes.is_empty() || class_strokes,
        rustgis_data::GeometryType::Polygon => !l.fill_layers.is_empty() || class_fills,
        rustgis_data::GeometryType::None => false,
    }
}

/// The scale a colorbar shows for `l`: a raster's colour scale ([`color_scale`]), or a vector
/// layer's Graduated Colors classes ([`graduated_scale`]).
pub fn colorbar_scale(l: &Layer) -> Option<ColorScale> {
    match &l.raster {
        Some(r) => color_scale(r),
        None => graduated_scale(l),
    }
}

/// A vector layer's Graduated Colors classes as a colorbar shows them (#5197): a box per class
/// in its symbol's plain colour ([`class_colour`]; a layer drawn with a symbol stack isn't shown,
/// [`colorbar_shows`]), and its bounds at the boxes' edges, none
/// at an open end ([`crate::symbology::OPEN_BELOW`], [`crate::symbology::OPEN_ABOVE`]) or where
/// a bound isn't a number. A class without a symbol of its own takes the map's fallback, the
/// first class's. The classes switched off are left out ([`colorbar_classes_off`] says which).
/// `None` for another renderer, or when every class is off.
pub fn graduated_scale(l: &Layer) -> Option<ColorScale> {
    use crate::symbology::{OPEN_ABOVE, OPEN_BELOW, Renderer, graduated_low};
    let Renderer::Graduated { breaks, min, off, normalization, .. } = &l.renderer else { return None };
    let written = |v: f64| (v.is_finite() && v > OPEN_BELOW && v < OPEN_ABOVE).then_some(v);
    let (mut edges, mut colors): (Vec<Vec<f64>>, Vec<Rgba>) = (Vec::new(), Vec::new());
    let mut lo = graduated_low(breaks, *min);
    for (i, hi) in breaks.iter().enumerate() {
        let below = std::mem::replace(&mut lo, *hi);
        if off.contains(&i) {
            continue;
        }
        // The edge under this box: the box before's upper bound, and this one's lower bound
        // where a class left out between them makes the two differ.
        match edges.last_mut() {
            Some(edge) => edge.extend(written(below).filter(|v| !edge.contains(v))),
            None => edges.push(written(below).into_iter().collect()),
        }
        edges.push(written(*hi).into_iter().collect());
        colors.push(class_colour(l, i));
    }
    (!colors.is_empty()).then_some(ColorScale::Classes { edges, colors, normalized: normalization.is_some() })
}

/// The symbol the map draws Graduated Colors class `i` of `l` with: its own, else the first
/// class's, else the layer's default (as `Renderer::symbol_for`).
fn class_symbol(l: &Layer, i: usize) -> crate::symbology::Symbol {
    let symbols = match &l.renderer {
        crate::symbology::Renderer::Graduated { symbols, .. } => symbols.as_slice(),
        _ => &[],
    };
    symbols.get(i).or_else(|| symbols.first()).copied().unwrap_or_else(|| crate::symbology::Symbol::default_for(l.geometry_type(), 0))
}

/// The colour Graduated Colors class `i` of `l` shows on the map, drawn without a symbol stack
/// (the only way a colorbar shows one, [`colorbar_shows`]): a line's stroke, a polygon's fill, a
/// point's fill, as the map draws the class's plain symbol. A hollow polygon or point (a fill that
/// doesn't show) shows its outline where the map draws one (a colour that shows, of some width).
fn class_colour(l: &Layer, i: usize) -> Rgba {
    plain_colour(l, &class_symbol(l, i))
}

/// The colour a feature of `l` drawn in the plain `symbol` shows ([`class_colour`]).
pub(super) fn plain_colour(l: &Layer, symbol: &crate::symbology::Symbol) -> Rgba {
    match l.geometry_type() {
        rustgis_data::GeometryType::Polyline => symbol.stroke,
        _ if symbol.fill.a() == 0 && symbol.stroke.a() > 0 && symbol.stroke_width > 0.0 => symbol.stroke,
        rustgis_data::GeometryType::Polygon | rustgis_data::GeometryType::Point | rustgis_data::GeometryType::None => symbol.fill,
    }
}

/// What a colorbar of `l` says of its Graduated Colors classes switched off, which it leaves out
/// as the map draws none of their features: how many, and their legend labels (the first 5); or
/// that it draws an empty placeholder, every class being off (then [`graduated_scale`] is `None`).
/// `None` when none is off.
pub fn colorbar_classes_off(l: &Layer) -> Option<String> {
    use crate::symbology::{Renderer, graduated_label};
    let Renderer::Graduated { breaks, min, off, class_labels, normalization, .. } = &l.renderer else { return None };
    let left_out: Vec<usize> = off.iter().copied().filter(|i| *i < breaks.len()).collect();
    if left_out.is_empty() || l.is_raster() {
        return None;
    }
    if left_out.len() == breaks.len() {
        return Some(format!("the colorbar draws an empty placeholder: every class of '{}' is switched off", l.name));
    }
    // Each class's legend label: its own, else its range, else (a bound that isn't a number) its
    // place, counted from 1.
    let label = |i: usize| {
        let (lo, hi) = class_bounds(breaks, *min, i);
        let range = || match lo.is_finite() && hi.is_finite() {
            true => graduated_label(lo, hi, normalization.is_some(), *min, breaks),
            false => format!("class {}", i + 1),
        };
        class_labels.get(&i).cloned().unwrap_or_else(range)
    };
    let mut labels: Vec<String> = left_out.iter().take(5).map(|i| label(*i)).collect();
    if left_out.len() > 5 {
        labels.push(format!("and {} more", left_out.len() - 5));
    }
    let n = left_out.len();
    Some(format!(
        "the colorbar leaves out {n} class{} of '{}' switched off, as the map draws none of their features: {}",
        if n == 1 { "" } else { "es" },
        l.name,
        labels.join(", ")
    ))
}

/// Class `i`'s bounds, low and high, as a Graduated Colors renderer of `breaks` from `min` has
/// them; NaN past its classes.
fn class_bounds(breaks: &[f64], min: f64, i: usize) -> (f64, f64) {
    let lo = match i.checked_sub(1) {
        Some(below) => breaks.get(below).copied().unwrap_or(f64::NAN),
        None => crate::symbology::graduated_low(breaks, min),
    };
    (lo, breaks.get(i).copied().unwrap_or(f64::NAN))
}

/// What a colorbar of `l` says of the bounds of its shown Graduated Colors classes that aren't
/// numbers (NaN, infinite), which it leaves unwritten at their edges (#5197): how many. An open
/// end ([`crate::symbology::OPEN_BELOW`], [`crate::symbology::OPEN_ABOVE`]) is no such bound: it
/// has no number to write. `None` when every bound shown is written.
pub fn colorbar_bounds_unwritten(l: &Layer) -> Option<String> {
    let crate::symbology::Renderer::Graduated { breaks, min, off, .. } = &l.renderer else { return None };
    if l.is_raster() {
        return None;
    }
    // Each bound by its place: 0 the first class's low, k the k-th break.
    let mut unwritten = std::collections::BTreeSet::new();
    for i in (0..breaks.len()).filter(|i| !off.contains(i)) {
        let (lo, hi) = class_bounds(breaks, *min, i);
        unwritten.extend([(i, lo), (i + 1, hi)].into_iter().filter(|(_, v)| !v.is_finite()).map(|(at, _)| at));
    }
    let n = unwritten.len();
    (n > 0).then(|| {
        format!(
            "the colorbar of '{}' leaves {n} class bound{} unwritten: {} a number (NaN or infinite)",
            l.name,
            if n == 1 { "" } else { "s" },
            if n == 1 { "it isn't" } else { "they aren't" }
        )
    })
}
