//! `map.checkColors` (#6286): the classes of a Unique Values layer whose colours are hard to tell
//! apart, in normal vision and as people with a colour vision deficiency see them. It changes
//! nothing.
//!
//! It is a check of the symbols' colours, not of the drawn pixels: what it can't judge is named in
//! `notChecked`. What lies under the layer isn't looked at.

use std::collections::{HashMap, HashSet};

use rustgis_data::geometry::polygon_contains;
use rustgis_data::{Geometry, GeometryType, progress};
use rustgis_geom::{Coord, Extent};
use rustgis_map::color::Rgba;
use rustgis_map::effects::Blend;
use rustgis_map::fills::{FillLayer, FillPattern};
use rustgis_map::symbology::{Classer, Dash, LineStroke, Marker, OTHER_VALUES, Renderer, Symbol};
use rustgis_map::view::ColorVision;
use rustgis_map::{Drawn, Layer, Map};
use serde_json::{Value, json};

use crate::{CmdResult, CommandSpec as C, OnACopy, Session};

const NAME: &str = "map.checkColors";
const TITLE: &str = "Check Map Colors";

/// Two classes closer than this look alike: a hundredth of the way from black to white in OKLab
/// is 1, about half of what is just noticed side by side. Apart on a map, and small, colours need
/// several times that.
const ALIKE: f64 = 8.0;

#[cfg(not(target_arch = "wasm32"))]
const CHANGED: &str = "the layer changed while its colours were checked: ask again";

/// The most classes of a layer compared with each other.
const MOST_CLASSES: usize = 500;

/// The most problems listed, and how many are without `limit`.
const MOST_LISTED: usize = 2000;
const LISTED: usize = 100;

/// Markers, lines, or a pattern's marks this many times the size of the other are told apart by it.
const OTHER_SIZE: f32 = 1.5;
const OTHER_WIDTH: f32 = 2.0;

/// Hatches that differ by at least this many degrees are told apart by it.
const OTHER_ANGLE: f32 = 15.0;

/// A row that is in no class, as it isn't drawn.
const NO_CLASS: u32 = u32::MAX;

/// The most polygons looked at for those that touch, 48 bytes each: what the memory left has room
/// for, up to 2 million.
fn most_areas() -> usize {
    if cfg!(test) { 5_000 } else { rustgis_data::memory::planned(250_000, 2_000_000, 48) }
}

/// The most edges of one polygon kept to compare with another's: 32 bytes each.
const MOST_EDGES: usize = 1_000_000;

/// The most steps taken to find those that touch: pairs of polygons and of edges compared, and
/// corners read. Some seconds of work.
const MOST_STEPS: u64 = if cfg!(test) { 5_000_000 } else { 500_000_000 };

/// Cancel is looked at every this many steps, or rows.
const LOOK_EVERY: usize = 4096;

pub(super) fn command() -> C {
    C::new(NAME, TITLE, "View › Accessibility", check)
        .scoped_read(crate::ScopedRead::Native)
        .read_ahead(TITLE, true, prepare)
        .on_a_copy(OnACopy::UnlessItTouchesFiles)
        .roles(&[])
        .effects(crate::policy::Effects::NONE)
        .view()
        .params(
            r#"{"layer"?: name|id (one drawn by Unique Values; none: the active one), "vision"?: code|[codes] of map.colorVision to check with (normal, protanopia, deuteranopia and tritanopia; achromatopsia, as in a black and white print, only when given), "limit"?: 1 to 2000 (the most problems listed; 100)} → {problems: [{"check": "alike", "layer", "layerId", "class": label, "color": text (#RRGGBB, as drawn), "other": {"class", "color"}, "value": the colour distance (0 to about 100), "needed": 8, "vision": where it is worst, "byVision": {code: value}, "touching"?: bool (polygons: some of the two share a boundary or overlap; null: not known), "advice": text}], problemCount: all found, truncated: bool, notChecked: [{"class": label | null (the layer, or all of it), "reason"}]}: classes that touch come first, then the most alike; it judges the symbols' colours, not the drawn pixels, is no certificate of conformance, and changes nothing"#,
        )
}

/// What the answer is made from, taken where the command is asked.
#[derive(Clone)]
struct Job {
    map: Map,
    layer: u32,
    vision: Vec<ColorVision>,
    limit: usize,
}

impl Job {
    fn of(s: &Session, p: &Value) -> Result<Job, String> {
        let layer = s.layer_id(p)?;
        let code = |v: &Value| {
            let code = v.as_str().ok_or("vision is a colour vision's code, or a list of them")?;
            ColorVision::from_code(code).ok_or_else(|| format!("unknown colour vision '{code}'"))
        };
        let mut vision = match p.get("vision") {
            None | Some(Value::Null) => ColorVision::ALL.into_iter().filter(|v| *v != ColorVision::Achromatopsia).collect(),
            Some(Value::Array(list)) if list.is_empty() => return Err("name at least one colour vision (\"vision\")".into()),
            Some(Value::Array(list)) => list.iter().map(code).collect::<Result<Vec<_>, String>>()?,
            Some(v) => vec![code(v)?],
        };
        let mut seen = Vec::new();
        vision.retain(|v| {
            !seen.contains(v) && {
                seen.push(*v);
                true
            }
        });
        let limit = match p.get("limit") {
            None | Some(Value::Null) => LISTED,
            Some(v) => v
                .as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .filter(|n| (1..=MOST_LISTED).contains(n))
                .ok_or_else(|| format!("limit must be a whole number from 1 to {MOST_LISTED}"))?,
        };
        Ok(Job { map: s.map().detached(), layer, vision, limit })
    }

    /// Whether the layer is drawn on `map` as it was where this was asked, so that its answer holds.
    #[cfg(not(target_arch = "wasm32"))]
    fn holds(&self, map: &Map) -> bool {
        let (Some(a), Some(b)) = (map.layer(self.layer), self.map.layer(self.layer)) else { return false };
        a.dataset.features.shares(&b.dataset.features)
            && a.same_drawn_source(b)
            && (&a.name, &a.dataset.fields) == (&b.name, &b.dataset.fields)
            && (&a.renderer, &a.line_strokes, &a.fill_layers) == (&b.renderer, &b.line_strokes, &b.fill_layers)
            && (&a.symbol_by, &a.size_by, a.stroke_levels) == (&b.symbol_by, &b.size_by, b.stroke_levels)
            && (&a.definition_query, &a.display_filters) == (&b.definition_query, &b.display_filters)
            && a.time.as_ref().map(|t| (&t.field, t.window)) == b.time.as_ref().map(|t| (&t.field, t.window))
            && unsupported(map, a) == unsupported(&self.map, b)
            && map.layer_opacity(a) == self.map.layer_opacity(b)
            && (map.scale(), map.palette()) == (self.map.scale(), self.map.palette())
            && covers_something(map, a) == covers_something(&self.map, b)
    }
}

/// The answer made ahead, for the command to take.
struct Ahead {
    /// What a script's line compares with the layer it finds.
    #[cfg(not(target_arch = "wasm32"))]
    job: Job,
    done: CmdResult,
    /// Keeps the rows read in Undo's memory budget while the read holds them.
    _retained: crate::undo_memory::ReadRows,
}

fn prepare(s: &mut Session, p: &Value, _: super::reads::ReadContext) -> Result<super::reads::Preparation, String> {
    let job = Job::of(s, p)?;
    let retained = retain(s, &job);
    let work = super::reads::ahead(TITLE, NAME.into(), move || {
        let done = answer(&job);
        Ahead {
            #[cfg(not(target_arch = "wasm32"))]
            job,
            done,
            _retained: retained,
        }
    });
    Ok(Some(work).into())
}

fn retain(s: &Session, job: &Job) -> crate::undo_memory::ReadRows {
    let rows = job.map.layer(job.layer).map(|l| l.dataset.features.pieces().collect());
    s.undo_memory.readers().retain(rows.unwrap_or_default())
}

/// The desktop compares the classes on a thread of its own, for a script's line too. A caller
/// without a window does it here, and so does the browser, which has one thread.
fn check(s: &mut Session, p: &Value) -> CmdResult {
    if let Some(ahead) = super::reads::take::<Ahead>(s, NAME) {
        #[cfg(not(target_arch = "wasm32"))]
        if !ahead.job.holds(s.map()) {
            return Err(CHANGED.into());
        }
        return ahead.done;
    }
    let job = Job::of(s, p)?;
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Some(ahead) = super::gp::take_read::<Ahead>(s, NAME, p)? {
            return if job.layer == ahead.job.layer && ahead.job.holds(s.map()) { ahead.done } else { Err(CHANGED.into()) };
        }
        if s.statistics_window_thread == Some(std::thread::current().id()) {
            return Err(format!(
                "checking colours needs the desktop background read queue: run {NAME} directly, or in a script before the lines that change layers"
            ));
        }
    }
    let done = answer(&job);
    #[cfg(not(target_arch = "wasm32"))]
    if matches!(s.tools_ahead, Some(super::gp::Ahead::Recording(_))) {
        let retained = retain(s, &job);
        super::gp::record_read(s, NAME, p, Ahead { job, done: done.clone(), _retained: retained });
    }
    done
}

/// A class of a layer as it is drawn.
struct Class {
    label: Option<String>,
    /// The colours of its strokes or fills as they look on the map's background and on each other,
    /// the top one last, without those that another covers; of a marker its fill, or its outline
    /// where that is clear. Empty when it draws nothing.
    colors: Vec<Rgba>,
    /// A polygon's fills. None: only its outline is drawn.
    patterns: Vec<FillPattern>,
    /// Why its colours can't be judged.
    unknown: Option<&'static str>,
    /// Whether what is under it shows through.
    see_through: bool,
    marker: Marker,
    size: f32,
    width: f32,
    dash: Option<Dash>,
}

/// Two classes that look alike.
struct Pair {
    a: usize,
    b: usize,
    value: f64,
    /// Whether some of their polygons touch; `None` where that isn't known.
    touching: Option<bool>,
}

fn answer(job: &Job) -> CmdResult {
    let l = job.map.layer(job.layer).ok_or("no such layer")?;
    let mut not_checked: Vec<Value> = Vec::new();
    let skip = |out: &mut Vec<Value>, class: Option<&str>, reason: &str| out.push(json!({"class": class, "reason": reason}));
    let (mut pairs, mut classes) = (Vec::new(), Vec::new());
    match unsupported(&job.map, l) {
        Some(why) => skip(&mut not_checked, None, why),
        None => {
            let class_of;
            (classes, class_of) = drawn_classes(job, l)?;
            for class in &classes {
                if let Some(why) = class.unknown {
                    skip(&mut not_checked, class.label.as_deref(), why);
                }
            }
            if l.is_streamed() {
                skip(
                    &mut not_checked,
                    None,
                    "it is read in place: only the features read for the view were compared. \"touching\" is null for polygons where none of those touch",
                );
            }
            let kind = l.geometry_type();
            if [GeometryType::Point, GeometryType::Polyline, GeometryType::Polygon].into_iter().any(|k| k != kind && l.has_geometry(k)) {
                skip(
                    &mut not_checked,
                    None,
                    "it holds shapes of more than one kind: its classes were compared as those of its own kind are drawn",
                );
            }
            if classes.len() > MOST_CLASSES {
                skip(&mut not_checked, None, "it has more than 500 classes");
            } else {
                if classes.iter().any(|c| c.see_through) && covers_something(&job.map, l) {
                    skip(
                        &mut not_checked,
                        None,
                        "it is see-through: its classes were compared as they look on the map's background, not on what is under them",
                    );
                }
                pairs = alike(job, l, &classes)?;
            }
            if l.geometry_type() == GeometryType::Polygon && !pairs.is_empty() && !touching(l, &class_of, &mut pairs)? {
                skip(
                    &mut not_checked,
                    None,
                    "it has too many polygons or corners to look at them all for those that touch: \"touching\" is null where that isn't known. A layer with only a part of them can be checked for it",
                );
            }
            if l.is_streamed() {
                // Polygons that weren't read may touch.
                pairs.iter_mut().filter(|p| p.touching == Some(false)).for_each(|p| p.touching = None);
            }
        }
    }
    // Classes that touch come first, as those are compared side by side, then the most alike.
    let first = |p: &Pair| match p.touching {
        Some(true) => 0,
        None => 1,
        Some(false) => 2,
    };
    pairs.sort_by(|p, q| first(p).cmp(&first(q)).then(p.value.total_cmp(&q.value)).then((p.a, p.b).cmp(&(q.a, q.b))));
    let count = pairs.len();
    let problems: Vec<Value> = pairs.iter().take(job.limit).filter_map(|p| problem(job, l, &classes, p)).collect();
    Ok(json!({"truncated": problems.len() < count, "problems": problems, "problemCount": count, "notChecked": not_checked}))
}

/// Why none of a layer's classes can be compared.
fn unsupported(map: &Map, l: &Layer) -> Option<&'static str> {
    let kind = l.geometry_type();
    let by = &l.symbol_by;
    let by_expression = by.stroke.is_some() || (kind != GeometryType::Polyline && by.fill.is_some());
    let why = if l.is_raster() {
        "it is an image: its colours are not looked at"
    } else if kind == GeometryType::None {
        "it is a table: it has nothing to draw"
    } else if l.graphics {
        "its graphics have colours of their own"
    } else if !matches!(l.renderer, Renderer::Unique { .. }) {
        "it is not drawn by Unique Values"
    } else if !map.draws_at(l, map.scale()) {
        "it is not drawn at the map's scale"
    } else if by_expression {
        "it is coloured by an expression"
    } else if l.blend != Blend::Normal || l.feature_blend != Blend::Normal {
        "it is blended with what is under it"
    } else if l.heat_map().is_some() || l.bins_points() || l.clusters().is_some() {
        "its points are drawn together, in other colours"
    } else if l.diagram.is_some() {
        "it draws charts"
    } else if l.inverted {
        "it fills the outside of its polygons"
    } else if l.extrusion.is_some() {
        "it is extruded, and shaded by its light"
    } else if l.tone.is_some() {
        "its tone is changed"
    } else {
        return None;
    };
    Some(why)
}

/// Whether anything is drawn under a layer.
fn covers_something(map: &Map, l: &Layer) -> bool {
    let below =
        map.draw_order().into_iter().skip_while(|d| !matches!(d, Drawn::Layer(i) if map.layers.get(*i).is_some_and(|x| x.id == l.id)));
    below.skip(1).any(|d| match d {
        Drawn::Layer(i) => map.layers.get(i).is_some_and(|x| map.draws_at(x, map.scale())),
        Drawn::Tile(i) => map.tiles.get(i).is_some_and(|t| t.visible && t.opacity > 0.0),
    })
}

/// The classes of the features drawn, and each row's place among them, or [`NO_CLASS`].
fn drawn_classes(job: &Job, l: &Layer) -> Result<(Vec<Class>, Vec<u32>), String> {
    let ds = &l.dataset;
    let scale = job.map.scale();
    let env = rustgis_data::query::Env::default().at_scale(Some(scale));
    let rows = l.drawn_rows_with_checked(scale, &env).map_err(|e| e.to_string())?;
    let classer = l.renderer.classer_with(ds, env);
    let opacity = job.map.layer_opacity(l);
    let paper = job.map.palette().1.with_alpha(255);
    let mut classes: Vec<Class> = Vec::new();
    let mut places: HashMap<Option<usize>, u32> = HashMap::new();
    let mut class_of = vec![NO_CLASS; ds.features.len()];
    progress::begin(class_of.len());
    for (row, of) in class_of.iter_mut().enumerate() {
        if row.is_multiple_of(LOOK_EVERY) {
            progress::step(rows.len().saturating_sub(row).min(LOOK_EVERY)).map_err(|e| e.to_string())?;
        }
        let drawn = rows.get(row).copied().unwrap_or(false) && ds.features.has_geometry(row);
        if !drawn || l.renderer.switched_off_with(ds, row, &classer) {
            continue;
        }
        let key = l.renderer.class_key(ds, row, &classer);
        *of = match places.get(&key) {
            Some(place) => *place,
            None => {
                let place = u32::try_from(classes.len()).unwrap_or(NO_CLASS);
                classes.push(class(l, row, key, &classer, opacity, paper));
                places.insert(key, place);
                place
            }
        };
        if classes.len() > MOST_CLASSES {
            break;
        }
    }
    Ok((classes, class_of))
}

/// The class `row` of a layer falls in (`key`), as its features are drawn.
fn class(l: &Layer, row: usize, key: Option<usize>, classer: &Classer, opacity: f32, paper: Rgba) -> Class {
    let kind = l.geometry_type();
    let (symbol, strokes, fills) = l.renderer.style_fills_with(&l.dataset, row, classer);
    let strokes = strokes.unwrap_or(&l.line_strokes);
    // A width by an expression is another for each feature.
    let by_width = l.symbol_by.stroke_width.is_some();
    let mut made = Class {
        label: label(&l.renderer, key),
        colors: Vec::new(),
        patterns: Vec::new(),
        unknown: None,
        see_through: false,
        marker: symbol.marker,
        size: symbol.size,
        width: symbol.stroke_width,
        dash: None,
    };
    let single = |color: Option<Rgba>, made: &mut Class| {
        if let Some(color) = color.filter(|c| c.a() > 0) {
            made.see_through = color.a() < 255;
            made.colors.push(over(color, paper));
        }
    };
    match kind {
        GeometryType::Polyline if strokes.is_empty() => {
            single((by_width || symbol.stroke_width > 0.0).then_some(symbol.stroke), &mut made);
        }
        GeometryType::Polyline => {
            made.unknown = more_than_a_colour(strokes);
            stacked_strokes(&mut made, l, &symbol, strokes, paper);
        }
        GeometryType::Polygon => {
            let plain = [FillLayer::default()];
            let fills = fills.unwrap_or(&l.fill_layers);
            stacked_fills(&mut made, l, &symbol, if fills.is_empty() { &plain } else { fills }, paper);
            if made.colors.is_empty() {
                if strokes.is_empty() {
                    single((by_width || symbol.stroke_width > 0.0).then_some(symbol.stroke), &mut made);
                } else {
                    stacked_strokes(&mut made, l, &symbol, strokes, paper);
                }
                // An outline is a stack of strokes too, with all a line can have.
                made.unknown = made.unknown.or_else(|| more_than_a_colour(strokes));
            }
        }
        _ if !strokes.is_empty() => made.unknown = Some("it is drawn as a stack of marks"),
        _ => {
            single(symbol.shown_colour(kind), &mut made);
            if made.colors.is_empty() && symbol.draws(kind) {
                made.unknown = Some("it is drawn as an image");
            }
        }
    }
    // The layer is drawn on its own, and then placed at its opacity.
    let shown = (opacity * 255.0).round().clamp(0.0, 255.0) / 255.0;
    if shown <= 0.0 {
        made.colors.clear();
    }
    made.see_through |= shown < 1.0 && !made.colors.is_empty();
    made.colors.iter_mut().for_each(|c| *c = paper.lerp(*c, f64::from(shown)));
    made
}

/// Why strokes can't be judged by their colours, if they can't.
fn more_than_a_colour(strokes: &[LineStroke]) -> Option<&'static str> {
    if strokes.iter().any(|s| s.markers.is_some() || s.arrow.is_some()) {
        return Some("marks or arrows are drawn along it");
    }
    strokes.iter().any(|s| s.gradient.is_some()).then_some("its colour changes along the line")
}

/// A layer's strokes or fills in the order they are drawn: by their levels where it draws in those.
fn in_order<T>(l: &Layer, stack: &[T], level: impl Fn(&T) -> Option<u8>) -> Vec<usize> {
    let mut order: Vec<usize> = (0..stack.len()).collect();
    if l.stroke_levels {
        order.sort_by_key(|i| stack.get(*i).and_then(&level).map_or(*i, usize::from));
    }
    order
}

/// The strokes of a line or an outline, the lowest first: what each looks like on those under it.
/// One that lies within a wider opaque one over it, or an equally wide one, isn't seen.
fn stacked_strokes(made: &mut Class, l: &Layer, symbol: &Symbol, strokes: &[LineStroke], paper: Rgba) {
    struct Seen {
        color: Rgba,
        width: f32,
        /// The width of a stroke in the middle of the line that covers it.
        reach: f32,
        /// It is drawn all along the line, and in its middle.
        whole: bool,
        /// Nothing under the line shows through it.
        opaque: bool,
    }
    let mut seen: Vec<Seen> = Vec::new();
    for s in in_order(l, strokes, |s| s.level).into_iter().filter_map(|i| strokes.get(i)) {
        let (color, width) = (s.color.unwrap_or(symbol.stroke), s.width.unwrap_or(symbol.stroke_width));
        let by_feature = s.width.is_none() && l.symbol_by.stroke_width.is_some();
        if color.a() == 0 || width.is_nan() || (width <= 0.0 && !by_feature) {
            continue;
        }
        let (whole, reach) = (s.dash.is_none() && s.offset == 0.0, width + 2.0 * s.offset.abs());
        let under = seen.iter().rev().find(|u| u.whole && u.width >= reach);
        let one = Seen {
            color: over(color, under.map_or(paper, |u| u.color)),
            width,
            reach,
            whole,
            opaque: color.a() == 255 || under.is_some_and(|u| u.opaque),
        };
        if whole && color.a() == 255 {
            seen.retain(|u| u.reach > width);
        }
        seen.push(one);
        made.dash = s.dash;
    }
    made.width = seen.iter().map(|s| s.width).fold(0.0, f32::max);
    made.see_through = seen.iter().any(|s| !s.opaque);
    made.colors = seen.into_iter().map(|s| s.color).collect();
}

/// The fills of a polygon, the lowest first: what each looks like on those under it. A plain one
/// covers those under it, or colours them where it is see-through, and one with the pattern of
/// another lies on that. A pattern in the colour of the plain fill it is on isn't seen.
fn stacked_fills(made: &mut Class, l: &Layer, symbol: &Symbol, fills: &[FillLayer], paper: Rgba) {
    let (mut ground, mut opaque) = (paper, false);
    let mut seen: Vec<(Rgba, FillPattern)> = Vec::new();
    for fill in in_order(l, fills, |f| f.level).into_iter().filter_map(|i| fills.get(i)) {
        if !fill.draws(symbol.fill) {
            continue;
        }
        let mut color = fill.color.unwrap_or(symbol.fill);
        let pattern = match fill.pattern {
            // Its lines leave nothing between them.
            FillPattern::Hatch { spacing, width, .. } if width >= spacing => FillPattern::Solid,
            other => other,
        };
        match pattern {
            FillPattern::Gradient { .. } | FillPattern::Shapeburst { .. } => {
                made.unknown = Some("its fill changes colour from one place to another");
            }
            FillPattern::Dots { marker: Marker::Picture(p), .. } if !p.is_default() => {
                made.unknown = Some("it is filled with an image");
            }
            FillPattern::Dots { outline: Some(outline), .. } if color.a() == 0 => color = outline,
            _ => {}
        }
        if pattern == FillPattern::Solid {
            seen.retain(|(_, pattern)| color.a() < 255 && *pattern != FillPattern::Solid);
            seen.iter_mut().for_each(|(under, _)| *under = over(color, *under));
            (ground, opaque) = (over(color, ground), opaque || color.a() == 255);
            seen.push((ground, pattern));
            continue;
        }
        let same = seen.iter().position(|(_, under)| *under == pattern).map(|i| seen.remove(i).0);
        let look = over(color, same.unwrap_or(ground));
        if !(opaque && look == ground && seen.iter().all(|(_, under)| *under == FillPattern::Solid)) {
            seen.push((look, pattern));
        }
    }
    made.see_through = !seen.is_empty() && !opaque;
    (made.colors, made.patterns) = seen.into_iter().unzip();
}

/// A class's label as the legend gives it.
fn label(renderer: &Renderer, key: Option<usize>) -> Option<String> {
    let Renderer::Unique { classes, class_labels, other_label, .. } = renderer else { return None };
    Some(match classes.get(key?) {
        Some((value, _)) => class_labels.get(value).cloned().unwrap_or_else(|| value.clone()),
        None => other_label.clone().unwrap_or_else(|| OTHER_VALUES.to_string()),
    })
}

/// `color` drawn over the opaque `under`.
fn over(color: Rgba, under: Rgba) -> Rgba {
    under.lerp(color.with_alpha(255), f64::from(color.a()) / 255.0)
}

/// Rounded down to a tenth, so a value just under what is needed doesn't read as enough.
fn tenth(v: f64) -> f64 {
    (v * 10.0).floor() / 10.0
}

/// The pairs of classes that look alike.
fn alike(job: &Job, l: &Layer, classes: &[Class]) -> Result<Vec<Pair>, String> {
    let mut pairs = Vec::new();
    for (a, first) in classes.iter().enumerate().filter(|(_, c)| c.unknown.is_none()) {
        progress::check().map_err(|e| e.to_string())?;
        for (b, second) in classes.iter().enumerate().skip(a + 1).filter(|(_, c)| c.unknown.is_none()) {
            if first.colors.is_empty() || second.colors.is_empty() || told_apart(l, first, second) {
                continue;
            }
            let value = job.vision.iter().map(|v| apart(*v, first, second)).fold(f64::INFINITY, f64::min);
            if value < ALIKE {
                pairs.push(Pair { a, b, value, touching: None });
            }
        }
    }
    Ok(pairs)
}

/// How far apart the colours of two classes are in a colour vision. Those with as many strokes or
/// fills as each other are as far apart as the two that differ most, others as their top ones.
fn apart(vision: ColorVision, a: &Class, b: &Class) -> f64 {
    let seen = |(one, two): (&Rgba, &Rgba)| vision.simulate(*one).distance(vision.simulate(*two));
    if a.colors.len() == b.colors.len() {
        a.colors.iter().zip(&b.colors).map(seen).fold(0.0, f64::max)
    } else {
        a.colors.last().zip(b.colors.last()).map_or(f64::INFINITY, seen)
    }
}

/// Whether two classes differ in something other than their colour.
fn told_apart(l: &Layer, a: &Class, b: &Class) -> bool {
    // A size or width by a field or an expression is another for each feature.
    let sized = l.size_by.is_some() || l.symbol_by.size.is_some() || l.symbol_by.stroke_width.is_some();
    match l.geometry_type() {
        GeometryType::Polygon => {
            a.patterns.len() != b.patterns.len() || a.patterns.iter().zip(&b.patterns).any(|(a, b)| other_pattern(a, b))
        }
        GeometryType::Polyline => a.dash != b.dash || (!sized && times(a.width, b.width, OTHER_WIDTH)),
        _ => a.marker != b.marker || (!sized && times(a.size, b.size, OTHER_SIZE)),
    }
}

/// Whether one is `most` times the other. One of no width or size isn't seen, so it doesn't differ
/// in it.
fn times(a: f32, b: f32, most: f32) -> bool {
    a.min(b) > 0.0 && a.max(b) >= a.min(b) * most
}

/// Whether two fills are told apart by their patterns, whatever their colours.
fn other_pattern(a: &FillPattern, b: &FillPattern) -> bool {
    match (a, b) {
        (FillPattern::Solid, FillPattern::Solid) => false,
        (
            FillPattern::Hatch { angle, spacing, width, .. },
            FillPattern::Hatch { angle: other_angle, spacing: other_spacing, width: other_width, .. },
        ) => {
            // A line at 0 degrees is one at 180.
            let turned = (angle - other_angle).rem_euclid(180.0);
            turned.min(180.0 - turned) >= OTHER_ANGLE
                || times(*spacing, *other_spacing, OTHER_SIZE)
                || times(*width, *other_width, OTHER_WIDTH)
        }
        (
            FillPattern::Dots { marker, size, spacing, .. },
            FillPattern::Dots { marker: other_marker, size: other_size, spacing: other_spacing, .. },
        ) => {
            marker != other_marker
                || times(*size, *other_size, OTHER_SIZE)
                || spacing.iter().zip(other_spacing).any(|(a, b)| times(*a, *b, OTHER_SIZE))
        }
        _ => true,
    }
}

/// A pair as it is listed.
fn problem(job: &Job, l: &Layer, classes: &[Class], p: &Pair) -> Option<Value> {
    let (first, second) = (classes.get(p.a)?, classes.get(p.b)?);
    let each: Vec<(ColorVision, f64)> = job.vision.iter().map(|v| (*v, apart(*v, first, second))).collect();
    let worst = each.iter().min_by(|a, b| a.1.total_cmp(&b.1))?.0;
    let by_vision: serde_json::Map<String, Value> = each.iter().map(|(v, value)| (v.code().to_string(), json!(tenth(*value)))).collect();
    let kind = l.geometry_type();
    let mut row = json!({
        "check": "alike", "layer": l.name, "layerId": l.id, "class": first.label, "color": first.colors.last()?.hex(),
        "other": {"class": second.label, "color": second.colors.last()?.hex()},
        "value": tenth(p.value), "needed": ALIKE, "vision": worst.code(), "byVision": by_vision,
        "advice": match kind {
            GeometryType::Polygon => "make one of them clearly lighter or darker, or give it another pattern",
            GeometryType::Polyline => "make one of them clearly lighter or darker, or at least twice as wide",
            _ => "make one of them clearly lighter or darker, or give it another marker",
        },
    });
    if let (GeometryType::Polygon, Some(row)) = (kind, row.as_object_mut()) {
        row.insert("touching".into(), json!(p.touching));
    }
    Some(row)
}

/// Why a search ended early.
enum Stop {
    /// By Cancel.
    Cancelled(String),
    /// It took as many steps, or found as many edges, as it may.
    Spent,
}

/// The steps left of a search ([`MOST_STEPS`]), which also looks at Cancel.
struct Steps {
    left: u64,
    since: usize,
}

impl Steps {
    fn take(&mut self) -> Result<(), Stop> {
        self.left = self.left.checked_sub(1).ok_or(Stop::Spent)?;
        self.since += 1;
        if self.since >= LOOK_EVERY {
            self.since = 0;
            progress::check().map_err(|e| Stop::Cancelled(e.to_string()))?;
        }
        Ok(())
    }
}

/// A polygon to look at: its box, a little larger, its row and its class.
struct Area {
    at: Extent,
    row: usize,
    class: usize,
}

/// Finds which of the `pairs` have polygons that share a boundary or overlap. It gives false when it
/// could not look at all of them, and then the pairs it didn't find stay unknown.
fn touching(l: &Layer, class_of: &[u32], pairs: &mut [Pair]) -> Result<bool, String> {
    let ds = &l.dataset;
    let wanted: HashSet<usize> = pairs.iter().flat_map(|p| [p.a, p.b]).collect();
    let mut left: HashMap<(usize, usize), usize> = pairs.iter().enumerate().map(|(at, p)| ((p.a, p.b), at)).collect();
    let (mut areas, mut all, most) = (Vec::new(), true, most_areas());
    for (row, class) in class_of.iter().enumerate() {
        if row.is_multiple_of(LOOK_EVERY) {
            progress::check().map_err(|e| e.to_string())?;
        }
        let Some(class) = usize::try_from(*class).ok().filter(|c| wanted.contains(c)) else { continue };
        if areas.len() == most {
            all = false;
            break;
        }
        let Some(mut at) = ds.features.row(row).and_then(|r| r.geometry()).map(|g| g.extent()).filter(|e| !e.is_empty()) else { continue };
        let near = nearly(&at);
        at.expand(Coord::new(at.min_x - near, at.min_y - near));
        at.expand(Coord::new(at.max_x + near, at.max_y + near));
        areas.push(Area { at, row, class });
    }
    // Sorted in one go, without a look at Cancel: at most a few tenths of a second.
    areas.sort_unstable_by(|a, b| a.at.min_x.total_cmp(&b.at.min_x));
    let mut steps = Steps { left: MOST_STEPS, since: 0 };
    let mut search = || -> Result<(), Stop> {
        progress::begin(areas.len());
        for (i, one) in areas.iter().enumerate() {
            progress::step(1).map_err(|e| Stop::Cancelled(e.to_string()))?;
            // Those further on start to the right of it.
            for two in areas.iter().skip(i + 1).take_while(|two| two.at.min_x <= one.at.max_x) {
                steps.take()?;
                let key = (one.class.min(two.class), one.class.max(two.class));
                if two.at.min_y > one.at.max_y || one.at.min_y > two.at.max_y || !left.contains_key(&key) {
                    continue;
                }
                let shape = |a: &Area| ds.features.row(a.row).and_then(|r| r.geometry());
                let (Some(g), Some(h)) = (shape(one), shape(two)) else { continue };
                if meet(&g, &h, &mut steps)?
                    && let Some(pair) = left.remove(&key).and_then(|at| pairs.get_mut(at))
                {
                    pair.touching = Some(true);
                    if left.is_empty() {
                        return Ok(());
                    }
                }
            }
        }
        Ok(())
    };
    match search() {
        Err(Stop::Cancelled(why)) => return Err(why),
        Err(Stop::Spent) => all = false,
        Ok(()) => {}
    }
    let unknown = pairs.iter_mut().filter(|p| p.touching.is_none());
    if all {
        unknown.for_each(|p| p.touching = Some(false));
        return Ok(true);
    }
    Ok(unknown.count() == 0)
}

/// What rounding leaves between two copies of an edge of a shape in this box: a millionth of it.
fn nearly(e: &Extent) -> f64 {
    e.width().max(e.height()) * 1e-6
}

/// Whether two polygons share a part of their boundaries, a corner, or an area. Neighbours are
/// often drawn from the same corners, but not always: a corner on the other's edge counts too.
fn meet(a: &Geometry, b: &Geometry, steps: &mut Steps) -> Result<bool, Stop> {
    let near = nearly(&a.extent()).max(nearly(&b.extent()));
    let (one, two) = (edges_in(a, &b.extent(), near, steps)?, edges_in(b, &a.extent(), near, steps)?);
    // Both from left to right: each is compared with those of the other that start within it.
    let (mut i, mut j) = (0, 0);
    while let (Some(e), Some(o)) = (one.get(i), two.get(j)) {
        let (edge, others) = if e.left() <= o.left() {
            i += 1;
            (e, two.get(j..))
        } else {
            j += 1;
            (o, one.get(i..))
        };
        for other in others.unwrap_or_default().iter().take_while(|x| x.left() <= edge.right() + near) {
            steps.take()?;
            if edge.joins(other, near) {
                return Ok(true);
            }
        }
    }
    // Without edges that meet, a part of one is in the other as a whole or not at all.
    Ok(part_in(a, b, steps)? || part_in(b, a, steps)?)
}

/// An edge of a polygon.
#[derive(Clone, Copy)]
struct Edge(Coord, Coord);

impl Edge {
    fn left(&self) -> f64 {
        self.0.x.min(self.1.x)
    }

    fn right(&self) -> f64 {
        self.0.x.max(self.1.x)
    }

    /// Whether two edges cross, or an end of one is on the other.
    fn joins(&self, other: &Edge, near: f64) -> bool {
        let (low, high) = (self.0.y.min(self.1.y), self.0.y.max(self.1.y));
        if other.0.y.max(other.1.y) < low - near || other.0.y.min(other.1.y) > high + near {
            return false;
        }
        cross((self.0, self.1), (other.0, other.1))
            || [self.0, self.1].iter().any(|c| off(*c, other.0, other.1) <= near)
            || [other.0, other.1].iter().any(|c| off(*c, self.0, self.1) <= near)
    }
}

/// The edges of `g` that reach into a box, from left to right.
fn edges_in(g: &Geometry, within: &Extent, near: f64, steps: &mut Steps) -> Result<Vec<Edge>, Stop> {
    let mut found = Vec::new();
    for ring in parts(g).iter().flatten() {
        for pair in ring.windows(2) {
            steps.take()?;
            let [a, b] = pair else { continue };
            let beside = a.x.max(b.x) < within.min_x - near || a.x.min(b.x) > within.max_x + near;
            let past = a.y.max(b.y) < within.min_y - near || a.y.min(b.y) > within.max_y + near;
            if beside || past {
                continue;
            }
            if found.len() == MOST_EDGES {
                return Err(Stop::Spent);
            }
            found.push(Edge(*a, *b));
        }
    }
    found.sort_unstable_by(|a, b| a.left().total_cmp(&b.left()));
    Ok(found)
}

/// Whether the first corner of a part of `a` is in `b`.
fn part_in(a: &Geometry, b: &Geometry, steps: &mut Steps) -> Result<bool, Stop> {
    for corner in parts(a).iter().filter_map(|rings| rings.first()?.first()) {
        for rings in parts(b) {
            for _ in 0..rings.iter().map(Vec::len).sum() {
                steps.take()?;
            }
            if polygon_contains(rings, *corner) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn parts(g: &Geometry) -> &[Vec<Vec<Coord>>] {
    if let Geometry::Polygon(parts) = g { parts } else { &[] }
}

/// Whether two edges cross inside both of them.
fn cross((a, b): (Coord, Coord), (c, d): (Coord, Coord)) -> bool {
    let side = |p: Coord, q: Coord, r: Coord| (q.x - p.x) * (r.y - p.y) - (q.y - p.y) * (r.x - p.x);
    side(a, b, c) * side(a, b, d) < 0.0 && side(c, d, a) * side(c, d, b) < 0.0
}

/// How far `c` is from the edge from `p` to `q`.
fn off(c: Coord, p: Coord, q: Coord) -> f64 {
    let (dx, dy) = (q.x - p.x, q.y - p.y);
    let long = dx * dx + dy * dy;
    let t = if long > 0.0 { (((c.x - p.x) * dx + (c.y - p.y) * dy) / long).clamp(0.0, 1.0) } else { 0.0 };
    (c.x - p.x - t * dx).hypot(c.y - p.y - t * dy)
}
