//! `layer.styleRoads` (#6288): a line layer of roads drawn as a road map, each type with its own
//! width, colour, casing and place in the drawing order.
//!
//! It writes an ordinary Unique Values renderer with strokes of its own for each class, so all of
//! it can be edited afterwards and nothing new goes into the project file.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::hash::{BuildHasher, RandomState};

use rustgis_data::{GeometryType, progress};
use rustgis_map::symbology::{Dash, LineCap, LineStroke, OTHER_VALUES};
use rustgis_map::{Layer, Ramp, Renderer, Rgba, Symbol};
use serde_json::{Value, json};

use super::{field_param, layer::end_no_fill_for_new_renderer, need_feature_layer, ps};
use crate::notice_text::NoticeText;
use crate::{CmdResult, CommandSpec as C, OnACopy, Session};

const NAME: &str = "layer.styleRoads";
const TITLE: &str = "Roads by Type";

/// The fields road types are looked for in when none is named: OpenStreetMap's, Overture Maps' and
/// Geofabrik's.
const FIELDS: [&str; 3] = ["highway", "class", "fclass"];

/// The most values it doesn't know that the answer names.
const MOST_NAMED: usize = 50;

/// The most different values it doesn't know that are counted. Of each only a hash is kept.
const MOST_COUNTED: usize = if cfg!(test) { 100 } else { 100_000 };

/// The most ways of writing a class's values that get a class of their own.
const MOST_SPELLINGS: usize = if cfg!(test) { 10 } else { 100 };

/// How many of them the notice names.
const NAMED_IN_NOTICE: usize = 5;

/// The most characters of a value it doesn't know that are named.
const MOST_CHARS: usize = 60;

/// The longest text, in bytes, that can be a road type.
const LONGEST_TYPE: usize = 64;

/// Cancel is looked at every this many features.
const LOOK_EVERY: usize = 1024;

/// How much wider a casing is than the line on it, in points.
const CASING: f32 = 1.6;

/// The level the first fill draws at: every casing is under it.
const FIRST_FILL: u8 = 1;

/// One class of roads.
struct Road {
    label: &'static str,
    values: &'static [&'static str],
    /// The line's width in points, without the casing.
    width: f32,
    cased: bool,
    dash: Option<&'static [f32]>,
}

const fn road(label: &'static str, values: &'static [&'static str], width: f32) -> Road {
    Road { label, values, width, cased: false, dash: None }
}

/// The classes, the most important first: it is drawn on top.
const ROADS: [Road; 11] = [
    Road { cased: true, ..road("Motorway", &["motorway", "motorway_link"], 4.2) },
    Road { cased: true, ..road("Trunk road", &["trunk", "trunk_link"], 3.8) },
    Road { cased: true, ..road("Primary road", &["primary", "primary_link"], 3.4) },
    Road { cased: true, ..road("Secondary road", &["secondary", "secondary_link"], 2.8) },
    Road { cased: true, ..road("Tertiary road", &["tertiary", "tertiary_link"], 2.2) },
    road("Local street", &["residential", "unclassified", "living_street", "road"], 1.6),
    road("Service road", &["service", "busway"], 1.0),
    road("Pedestrian street", &["pedestrian"], 1.4),
    Road { dash: Some(&[5.0, 2.5]), ..road("Cycleway", &["cycleway"], 1.0) },
    Road { dash: Some(&[2.5, 2.5]), ..road("Path", &["path", "footway", "steps", "bridleway"], 0.9) },
    Road { dash: Some(&[6.0, 2.5]), ..road("Track", &["track"], 1.1) },
];

/// A palette: a colour for each of [`ROADS`], the casing's, and that of all other values.
struct Palette {
    name: &'static str,
    roads: [[u8; 3]; ROADS.len()],
    casing: [u8; 3],
    other: [u8; 3],
}

/// The palettes, the default first.
const PALETTES: [Palette; 3] = [
    Palette {
        name: "classic",
        roads: [
            [0xD6, 0x54, 0x4B],
            [0xE8, 0x7E, 0x45],
            [0xF2, 0xAE, 0x55],
            [0xF7, 0xD9, 0x7A],
            [0xFF, 0xFF, 0xFF],
            [0x9C, 0xA0, 0xA6],
            [0xB9, 0xBC, 0xC0],
            [0xA9, 0x8F, 0xC2],
            [0x3F, 0x7C, 0xB8],
            [0x8B, 0x69, 0x4C],
            [0xA5, 0x7F, 0x45],
        ],
        casing: [0x6B, 0x6E, 0x73],
        other: [0xC4, 0x5F, 0xA0],
    },
    // Roads as context under a thematic layer: greys that get lighter with the class. The last four
    // share one, darker than a service road's, as thin and dashed lines look paler.
    Palette {
        name: "quiet",
        roads: [
            [0x8E, 0x92, 0x97],
            [0x9A, 0x9E, 0xA3],
            [0xA6, 0xAA, 0xAE],
            [0xB2, 0xB5, 0xB9],
            [0xBE, 0xC1, 0xC4],
            [0xC8, 0xCB, 0xCE],
            [0xD3, 0xD5, 0xD8],
            [0xCD, 0xCF, 0xD2],
            [0xCD, 0xCF, 0xD2],
            [0xCD, 0xCF, 0xD2],
            [0xCD, 0xCF, 0xD2],
        ],
        casing: [0xFF, 0xFF, 0xFF],
        other: [0xD3, 0xD5, 0xD8],
    },
    // For a dark basemap.
    Palette {
        name: "night",
        roads: [
            [0xF0, 0xA8, 0x3C],
            [0xD9, 0x91, 0x45],
            [0xBF, 0x9A, 0x5E],
            [0x9C, 0x93, 0x78],
            [0x84, 0x86, 0x88],
            [0x66, 0x6C, 0x74],
            [0x54, 0x5A, 0x62],
            [0x82, 0x70, 0x98],
            [0x54, 0x8F, 0xBF],
            [0x92, 0x78, 0x5E],
            [0x86, 0x70, 0x50],
        ],
        casing: [0x14, 0x18, 0x1E],
        other: [0xA8, 0x5C, 0x8C],
    },
];

/// The palettes' names.
fn palettes() -> impl Iterator<Item = &'static str> {
    PALETTES.iter().map(|p| p.name)
}

pub(super) fn command() -> C {
    C::new(NAME, TITLE, "Style › Drawing", style)
        .roles(&[])
        .effects(crate::policy::Effects::NONE)
        .scoped_read(crate::ScopedRead::Native)
        .read_ahead(TITLE, true, |s, p, _| Ok(ahead(s, p).into()))
        .on_a_copy(OnACopy::UnlessItTouchesFiles)
        .when(need_feature_layer)
        .params(
            r#"{"layer"?: name|id (a line layer), "field"?: text (the field of road types, with OpenStreetMap's values such as motorway and residential; none: highway (OpenStreetMap), class (Overture Maps) or fclass (Geofabrik), the first that has some), "palette"?: "classic" (default) | "quiet" (greys, for roads that are only context) | "night" (for a dark basemap)} → {field, palette, classes: [{"label", "values": [text]}] (the most important first: drawn on top), other: [text] (values it doesn't know, at most 50 named, each up to 60 characters: drawn as <all other values>), otherCount: how many of them there are, in the features read for the view when it is read in place, otherCountIsLeast: true when there are more than the 100000 counted}; it makes Unique Values classes with strokes of their own, which can be edited like any others, and removes a width by field (layer.sizeBy) and stroke expressions (layer.symbolBy) of the layer, which would draw over them"#,
        )
}

/// A value of the field as [`ROADS`] has it, however it is written.
fn plain(value: &str) -> String {
    value.trim().to_ascii_lowercase().replace([' ', '-'], "_")
}

/// The place in [`ROADS`] of a value of the field, however it is written.
fn class_of(value: &str) -> Option<usize> {
    if value.len() > LONGEST_TYPE {
        return None;
    }
    let plain = plain(value);
    ROADS.iter().position(|r| r.values.contains(&plain.as_str()))
}

/// The places of the usual fields of road types that a layer has.
pub fn road_fields(l: &Layer) -> Vec<usize> {
    FIELDS.iter().filter_map(|name| l.dataset.field_index(name)).collect()
}

/// Whether the features drawn of a layer have a road type in one of the usual fields, or it has such
/// a field and none of its features has been read yet: whether the app should offer the style.
///
/// It stops at the first road type, but without one it looks at every feature: the app asks on a
/// thread of its own. It stops on Cancel ([`progress::check`]).
pub fn has_road_types(l: &Layer) -> rustgis_data::Result<bool> {
    let fields = road_fields(l);
    if fields.is_empty() {
        return Ok(false);
    }
    if unread(l) {
        return Ok(true);
    }
    let kept = l.query_rows_with_checked(&l.dataset, &rustgis_data::query::Env::default())?;
    for (row, feature) in l.dataset.features.rows().enumerate() {
        if row % LOOK_EVERY == 0 {
            progress::check()?;
        }
        let drawn = kept.as_ref().is_none_or(|k| k.get(row).copied().unwrap_or(false));
        if drawn && fields.iter().any(|field| feature.get(*field).is_some_and(|v| class_of(&v.to_string()).is_some())) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether nothing of a layer read in place is here yet: a field's name has to do then.
fn unread(l: &Layer) -> bool {
    l.is_streamed() && l.dataset.features.is_empty()
}

/// The values of a layer's field, as its features have them. However many there are, it keeps at
/// most [`MOST_SPELLINGS`] short texts for each of [`ROADS`], [`MOST_NAMED`] others cut to
/// [`MOST_CHARS`], and [`MOST_COUNTED`] hashes.
#[derive(Clone)]
struct Values {
    field: String,
    /// Those of each of [`ROADS`].
    known: Vec<BTreeSet<String>>,
    /// Features whose road type is written in a way past [`MOST_SPELLINGS`].
    misspelt: usize,
    /// Of the values it doesn't know, those that sort first.
    unknown: BTreeSet<String>,
    unknown_count: usize,
    /// There are more than were counted.
    uncounted: bool,
}

impl Values {
    fn of(l: &Layer, kept: Option<&[bool]>, field: usize) -> rustgis_data::Result<Values> {
        let mut found = Values {
            field: l.dataset.fields.get(field).map(|f| f.name.clone()).unwrap_or_default(),
            known: vec![BTreeSet::new(); ROADS.len()],
            misspelt: 0,
            unknown: BTreeSet::new(),
            unknown_count: 0,
            uncounted: false,
        };
        let (hasher, mut seen) = (RandomState::new(), HashSet::new());
        let count = l.dataset.features.len();
        progress::begin(count);
        for (row, feature) in l.dataset.features.rows().enumerate() {
            if row % LOOK_EVERY == 0 {
                progress::step((count - row).min(LOOK_EVERY))?;
            }
            if kept.is_some_and(|k| !k.get(row).copied().unwrap_or(false)) {
                continue;
            }
            let Some(value) = feature.get(field).filter(|v| !v.is_null()) else { continue };
            let value = value.to_string();
            if let Some(class) = class_of(&value).and_then(|i| found.known.get_mut(i)) {
                if class.len() < MOST_SPELLINGS {
                    class.insert(value);
                } else if !class.contains(&value) {
                    found.misspelt += 1;
                }
            } else if !value.trim().is_empty() {
                let hash = hasher.hash_one(&value);
                if seen.len() == MOST_COUNTED {
                    found.uncounted |= !seen.contains(&hash);
                } else if seen.insert(hash) {
                    found.name(&value);
                }
            }
        }
        found.unknown_count = seen.len();
        Ok(found)
    }

    /// Keeps a value it doesn't know, if it is among the first.
    fn name(&mut self, value: &str) {
        self.unknown.insert(short(value));
        if self.unknown.len() > MOST_NAMED {
            self.unknown.pop_last();
        }
    }

    fn any(&self) -> bool {
        self.known.iter().any(|v| !v.is_empty())
    }

    /// Of a layer read in place only the view's features are here: every type gets its class too,
    /// for when it comes, also one that is written in another way in this view.
    fn complete(&mut self) {
        for (values, road) in self.known.iter_mut().zip(&ROADS) {
            values.extend(road.values.iter().map(|v| (*v).to_string()));
        }
    }
}

/// The field to class by and its values: the one named, or the first of [`FIELDS`] with a road type.
/// It goes over every feature, for each field it looks in.
fn field_values(l: &Layer, given: Option<&str>) -> Result<Values, String> {
    let nothing_read = unread(l);
    let field = |name: &str| l.dataset.field_index(name);
    let named = match given {
        Some(name) => Some(field(name).ok_or_else(|| format!("no field named '{name}'"))?),
        None => None,
    };
    let kept = l.query_rows_with_checked(&l.dataset, &rustgis_data::query::Env::default()).map_err(|e| e.to_string())?;
    let read = |field: usize| Values::of(l, kept.as_deref(), field).map_err(|e| e.to_string());
    if let Some(field) = named {
        let values = read(field)?;
        if values.any() || nothing_read {
            return Ok(values);
        }
        return Err(format!("no feature of {} has a road type such as motorway or residential in '{}'", l.name, values.field));
    }
    for field in road_fields(l) {
        let values = read(field)?;
        if values.any() || nothing_read {
            return Ok(values);
        }
    }
    Err(format!("{} has no road types in a field named {}: name the field that has them (\"field\")", l.name, FIELDS.join(", ")))
}

/// The road types read for the command on a thread of its own, and what they were read from.
struct Ahead {
    layer: Layer,
    field: Option<String>,
    values: Result<Values, String>,
    /// Keeps the rows read in Undo's memory budget while the read holds them.
    _retained: crate::undo_memory::ReadRows,
}

impl Ahead {
    /// Whether `l` still has the features it read, so that its answer holds.
    fn holds(&self, l: &Layer) -> bool {
        let (then, now) = (&self.layer.dataset, &l.dataset);
        then.fields == now.fields
            && then.features.shares(&now.features)
            && then.held_in == now.held_in
            && self.layer.definition_query == l.definition_query
    }
}

fn key(id: u32) -> String {
    format!("{NAME}:{id}")
}

/// Reads the road types off the desktop's frame. A request the command refuses reads nothing.
fn ahead(s: &Session, p: &Value) -> Option<super::reads::ReadWork> {
    let given = field_param(p, "field").ok()?.map(str::to_string);
    let id = s.layer_id(p).ok()?;
    let layer = s.map().layer(id).filter(|l| !refuses(l))?.clone();
    let looked_in = given.as_deref().map_or_else(|| road_fields(&layer), |name| layer.dataset.field_index(name).into_iter().collect());
    if looked_in.is_empty() {
        return None;
    }
    let retained = s.undo_memory.readers().retain(layer.dataset.features.pieces().collect());
    Some(super::reads::ahead(TITLE, key(id), move || {
        let values = field_values(&layer, given.as_deref());
        Ahead { layer, field: given, values, _retained: retained }
    }))
}

/// Whether the layer isn't one of lines.
fn refuses(l: &Layer) -> bool {
    l.geometry_type() != GeometryType::Polyline || l.graphics || l.is_raster()
}

/// Removes what would draw over the classes' widths and colours: a width by a field and the stroke's
/// expressions. What was removed, for the notice.
fn end_overrides(l: &mut Layer) -> Vec<NoticeText> {
    let mut ended = Vec::new();
    if let Some(by) = l.size_by.take() {
        ended.push(NoticeText::format("its width by '{field}'", [("field", by.field.into())]));
    }
    if let Some(text) = l.symbol_by.stroke.take() {
        ended.push(NoticeText::format("its stroke colour by the expression {expression}", [("expression", short(&text).into())]));
    }
    if let Some(text) = l.symbol_by.stroke_width.take() {
        ended.push(NoticeText::format("its stroke width by the expression {expression}", [("expression", short(&text).into())]));
    }
    ended
}

/// A text cut to [`MOST_CHARS`].
fn short(text: &str) -> String {
    match text.char_indices().nth(MOST_CHARS) {
        Some((end, _)) => format!("{}…", text.get(..end).unwrap_or_default()),
        None => text.to_string(),
    }
}

fn rgb([r, g, b]: [u8; 3]) -> Rgba {
    Rgba::rgb(r, g, b)
}

/// The renderer that draws `values` in `palette`.
fn renderer(values: &Values, palette: &Palette, base: Symbol) -> Renderer {
    let line = |color: [u8; 3], width: f32| Symbol { stroke: rgb(color), stroke_width: width, ..base };
    let mut classes = Vec::new();
    let (mut class_labels, mut class_strokes) = (BTreeMap::new(), BTreeMap::new());
    // The last class draws over all other values, and each one before it over the next.
    let levels = (FIRST_FILL + 1..=FIRST_FILL + ROADS.len() as u8).rev();
    for (((road, color), named), level) in ROADS.iter().zip(palette.roads).zip(&values.known).zip(levels) {
        let cap = if road.dash.is_some() { LineCap::Butt } else { LineCap::Round };
        // The line takes its colour and width from the class, so changing those there is enough.
        let fill = LineStroke { level: Some(level), cap, dash: road.dash.and_then(Dash::new), ..Default::default() };
        let casing =
            LineStroke { color: Some(rgb(palette.casing)), width: Some(road.width + CASING), level: Some(0), ..Default::default() };
        let strokes = if road.cased { vec![casing, fill] } else { vec![fill] };
        for value in named {
            classes.push((value.clone(), line(color, road.width)));
            class_labels.insert(value.clone(), road.label.to_string());
            class_strokes.insert(value.clone(), strokes.clone());
        }
    }
    Renderer::Unique {
        field: values.field.clone(),
        classes,
        other: line(palette.other, 1.0),
        ramp: Ramp::Harbour,
        class_labels,
        other_label: None,
        class_strokes,
        other_strokes: vec![LineStroke { level: Some(FIRST_FILL), ..Default::default() }],
        class_fills: BTreeMap::new(),
        other_fills: Vec::new(),
        expression: None,
        keep_order: true,
        off: BTreeSet::new(),
        other_off: false,
        heading: None,
    }
}

fn style(s: &mut Session, p: &Value) -> CmdResult {
    let given = field_param(p, "field")?;
    let palette = match p.get("palette") {
        None | Some(Value::Null) => PALETTES.first(),
        Some(_) => ps(p, "palette").and_then(|name| PALETTES.iter().find(|q| q.name.eq_ignore_ascii_case(name.trim()))),
    }
    .ok_or_else(|| format!("palette is one of {}", palettes().collect::<Vec<_>>().join(", ")))?;
    let id = s.layer_id(p)?;
    let ahead = super::reads::take::<Ahead>(s, &key(id));
    // A script's line takes what was read for it while the script ran on a copy.
    #[cfg(not(target_arch = "wasm32"))]
    let ahead = match ahead {
        Some(ahead) => Some(ahead),
        None => super::gp::take_read::<Ahead>(s, NAME, p)?,
    };
    let l = s.map().layer(id).ok_or("no such layer")?;
    if refuses(l) {
        return Err("this works on line layers".into());
    }
    let values = match ahead {
        Some(a) if a.field.as_deref() != given => return Err("the road types read were for another field: ask again".into()),
        Some(a) if !a.holds(l) => return Err("the layer changed while its road types were read: ask again".into()),
        Some(a) => a.values,
        #[cfg(not(target_arch = "wasm32"))]
        None if s.statistics_window_thread == Some(std::thread::current().id()) && !l.dataset.features.is_empty() => {
            return Err(format!(
                "reading the road types needs the desktop background read queue: run {NAME} directly, or in a script before the lines that open files"
            ));
        }
        None => field_values(l, given),
    };
    #[cfg(not(target_arch = "wasm32"))]
    if matches!(s.tools_ahead, Some(super::gp::Ahead::Recording(_))) {
        let retained = s.undo_memory.readers().retain(l.dataset.features.pieces().collect());
        let read = Ahead { layer: l.clone(), field: given.map(str::to_string), values: values.clone(), _retained: retained };
        super::gp::record_read(s, NAME, p, read);
    }
    let mut values = values?;
    let l = s.map().layer(id).ok_or("no such layer")?;
    let (streamed, nothing_read) = (l.is_streamed(), unread(l));
    if streamed {
        values.complete();
    }
    let base = l.renderer.shared_symbol(Symbol::default_for(GeometryType::Polyline, id), GeometryType::Polyline);
    let renderer = renderer(&values, palette, base);
    let name = || NoticeText::from(l.name.clone());
    let mut said = Vec::new();
    let other = || NoticeText::from(OTHER_VALUES.to_string());
    if nothing_read {
        said.push(NoticeText::format(
            "{layer}: none of its features has been read yet, so it isn't known whether '{field}' has road types: zoom to it to see. A value that isn't one is drawn as {other}",
            [("layer", name()), ("field", values.field.clone().into()), ("other", other())],
        ));
    }
    let count = values.unknown_count;
    if count > 0 {
        let named = values.unknown.iter().map(|v| NoticeText::format("'{value}'", [("value", v.clone().into())]));
        let mut named = NoticeText::list(named.take(NAMED_IN_NOTICE));
        // Two long ones can be cut to the same name.
        let more = count.saturating_sub(values.unknown.len().min(NAMED_IN_NOTICE));
        if more > 0 {
            named = NoticeText::format("{list} and {count} more", [("list", named), ("count", more.to_string().into())]);
        }
        // Of a layer read in place, those elsewhere aren't counted.
        let template = match (streamed, values.uncounted) {
            (false, false) => "{layer}: {count} road type(s) it doesn't know are drawn as {other}: {named}",
            (false, true) => "{layer}: more than {count} road types it doesn't know are drawn as {other}: {named}",
            (true, false) => {
                "{layer}: {count} road type(s) it doesn't know among the features read for the view are drawn as {other}: {named}"
            }
            (true, true) => {
                "{layer}: more than {count} road types it doesn't know among the features read for the view are drawn as {other}: {named}"
            }
        };
        let args = [("layer", name()), ("count", count.to_string().into()), ("other", other()), ("named", named)];
        said.push(NoticeText::format(template, args));
    }
    if values.misspelt > 0 {
        said.push(NoticeText::format(
            "{layer}: {count} feature(s) are drawn as {other}, as their road type is written in more than {most} ways",
            [
                ("layer", name()),
                ("count", values.misspelt.to_string().into()),
                ("other", other()),
                ("most", MOST_SPELLINGS.to_string().into()),
            ],
        ));
    }
    let name = name();

    let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
    let dropped = end_no_fill_for_new_renderer(l);
    l.renderer = renderer;
    // Casings join under the lines, and a road crosses over a lesser one.
    l.stroke_levels = true;
    let ended = end_overrides(l);
    super::layer::notify_no_fill_dropped(s, dropped);
    if !ended.is_empty() {
        said.push(NoticeText::format(
            "{layer}: removed {what}, which would draw over the road types' own; Undo brings it back",
            [("layer", name), ("what", NoticeText::list(ended))],
        ));
    }
    for text in said {
        s.notify_text(text, false);
    }
    let classes: Vec<Value> =
        ROADS.iter().zip(&values.known).filter(|(_, v)| !v.is_empty()).map(|(road, v)| json!({"label": road.label, "values": v})).collect();
    let mut out = json!({"field": values.field, "palette": palette.name, "classes": classes, "other": values.unknown, "otherCount": count});
    if let (true, Some(out)) = (values.uncounted, out.as_object_mut()) {
        out.insert("otherCountIsLeast".into(), true.into());
    }
    Ok(out)
}
