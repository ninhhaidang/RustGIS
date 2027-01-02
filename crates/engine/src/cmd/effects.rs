//! Style tab effects: blending, masking, swipe, raster rotation, display
//! filters, point aggregation (bins or a heat map), and extrusion with face culling, lighting and
//! shadows.

use rustgis_data::GeometryType;
use rustgis_map::effects::{
    Aggregation, Blend, Cluster, Displacement, DisplayFilter, DropShadow, Extrusion, HeatMap, OuterGlow, Placement, Tone, ToneMask,
    ValueMask,
};
use serde_json::{Value, json};

use super::layer::with;
use super::{b, f, need_feature_layer, need_layer, ps};
use crate::{CmdResult, CommandSpec as C, Session};

/// A raster layer is active.
fn need_raster(s: &Session) -> Option<&'static str> {
    match s.active_layer.and_then(|id| s.map().layer(id)) {
        Some(l) if l.is_raster() => None,
        Some(_) => Some(super::RASTER_LAYER_REQUIRED),
        None => Some(super::NO_ACTIVE_LAYER),
    }
}

/// The map has a layer `layer.tone` takes: a raster, a tile layer, which is never active, or a
/// feature layer saved with a tone, which it clears.
fn need_toned(s: &Session) -> Option<&'static str> {
    let any = !s.map().tiles.is_empty() || s.map().layers.iter().any(|l| l.is_raster() || l.tone.is_some());
    (!any).then_some("a tone is for raster and tile layers, and the map has none")
}

fn need_polygons(s: &Session) -> Option<&'static str> {
    match s.active_layer.and_then(|id| s.map().layer(id)) {
        Some(l) if l.geometry_type() == GeometryType::Polygon => None,
        Some(_) => Some("this works on polygon layers"),
        None => Some(super::NO_ACTIVE_LAYER),
    }
}

/// The most rows [`weighs_nothing`] reads a field for: about 20 ms on the window's thread at
/// most (measured: 17 ms for a million failed number parses), where it runs with
/// `layer.aggregation`, `labels.placement`'s priority (#4826), a project's opening and a service
/// refresh.
pub(crate) const WEIGHT_ROWS_READ: usize = 1_000_000;

/// The most rows an expression weight is worked out for by [`weighs_nothing`]: an expression
/// costs more a row than reading a field.
pub(crate) const WEIGHT_EXPRESSION_ROWS: usize = 100_000;

/// What [`weighs_nothing`] finds of a heat map's weight, or of a label class's priority; either is
/// named quoted, for a message.
#[derive(Debug, PartialEq)]
pub(crate) enum Weighing {
    /// A row gives a number, or the weight isn't judged (a numeric field, an empty or new layer,
    /// a layer read in place, a value only drawing gives).
    Weighs,
    /// No row gives a number: every point would weigh nothing and the map stay blank.
    Nothing(String),
    /// The weight, quoted, and the rows read: none of those gives a number, but the layer has
    /// more ([`WEIGHT_ROWS_READ`] read for a field, [`WEIGHT_EXPRESSION_ROWS`] for an
    /// expression), and a later row might, so it is said rather than refused.
    Unchecked(String, usize),
}

/// What a heat map's weight `text` (parsed as `e`) gives on the layer `ds`.
///
/// - A bare field that isn't numeric is read: a text field of names or a date field weighs
///   nothing; a text field holding numbers ("12") weighs; one whose values are all empty (a new
///   field) isn't judged.
/// - An expression is worked out row by row and weighs nothing when no row gives a number, null
///   on every row included (`upper(label)` of a field of names), unless every field it reads is
///   empty (new fields). One reading a value only drawing gives (`$scale`, `@row_number`, a
///   series page's) isn't judged.
///
/// A layer read in place (the rows in view) isn't judged. The scan stops at the first number; on
/// a layer with more rows than it reads, finding none is [`Weighing::Unchecked`].
pub(crate) fn weighs_nothing(text: &str, e: &rustgis_data::query::Expr, ds: &rustgis_data::Dataset) -> Weighing {
    judge_weight(text, e, ds, false)
}

/// As [`weighs_nothing`], for a service refresh: there a field whose values have all gone empty,
/// or a layer left with no rows, weighs nothing too, where a field not filled in yet is left alone
/// when a weight is set.
pub(crate) fn weighs_nothing_after_refresh(text: &str, e: &rustgis_data::query::Expr, ds: &rustgis_data::Dataset) -> Weighing {
    judge_weight(text, e, ds, true)
}

/// What is said of a weight [`Weighing::Unchecked`] names.
pub(crate) fn unchecked_weight_note(layer: &str, named: &str, read: usize) -> crate::notice_text::NoticeText {
    crate::notice_text::NoticeText::format(
        "{layer}: heat map weight {weight} gives no number for the first {count} points (the rest of the layer isn't read for this), so the map may draw nothing; weigh by a numeric field or an expression of one",
        [("layer", layer.to_string().into()), ("weight", named.to_string().into()), ("count", read.to_string().into())],
    )
}

fn judge_weight(text: &str, e: &rustgis_data::query::Expr, ds: &rustgis_data::Dataset, empty_weighs_nothing: bool) -> Weighing {
    use rustgis_data::query::Expr;
    let rows = ds.features.len();
    let quoted = |name: &str| format!("'{}'", name.trim());
    let nothing = |named: String, limit: usize| if rows > limit { Weighing::Unchecked(named, limit) } else { Weighing::Nothing(named) };
    if ds.windowed {
        return Weighing::Weighs;
    }
    if rows == 0 {
        return if empty_weighs_nothing { Weighing::Nothing(quoted(text)) } else { Weighing::Weighs };
    }
    if let Expr::Field(i) = *e {
        let Some(f) = ds.fields.get(i).filter(|f| empty_weighs_nothing || !f.ty.is_numeric()) else { return Weighing::Weighs };
        let mut values = ds.features.rows().take(WEIGHT_ROWS_READ).map(|r| r.value(i)).filter(|v| !v.is_null()).peekable();
        // An empty field is taken as new, when the whole layer was read.
        if values.peek().is_none() && !empty_weighs_nothing && rows <= WEIGHT_ROWS_READ {
            return Weighing::Weighs;
        }
        return if values.any(|v| v.as_f64().is_some()) { Weighing::Weighs } else { nothing(quoted(&f.name), WEIGHT_ROWS_READ) };
    }
    if rustgis_data::query::reads_drawing_context(text) {
        return Weighing::Weighs;
    }
    let env = rustgis_data::query::Env::default();
    let mut any = false;
    for row in 0..rows.min(WEIGHT_EXPRESSION_ROWS) {
        let v = rustgis_data::query::value(e, ds, row, &env);
        if v.as_f64().is_some() {
            return Weighing::Weighs;
        }
        any |= !v.is_null();
    }
    // Null on every row is judged only when a field it reads holds a value: one reading new,
    // empty fields isn't, as an empty field isn't.
    let read: Vec<usize> = (0..ds.fields.len()).filter(|&i| rustgis_data::query::reads_field(e, i)).collect();
    // Within the rows worked out: a field empty throughout them is taken as new, as an empty field is.
    let filled = || {
        empty_weighs_nothing
            || read.is_empty()
            || ds.features.rows().take(WEIGHT_EXPRESSION_ROWS).any(|r| read.iter().any(|&i| !r.value(i).is_null()))
    };
    // Past the rows worked out, fields empty throughout them aren't taken as new: said, unchecked.
    if any || rows > WEIGHT_EXPRESSION_ROWS || filled() { nothing(quoted(text), WEIGHT_EXPRESSION_ROWS) } else { Weighing::Weighs }
}

/// A cluster setting from `layer.aggregation`'s keys, each left out keeping `c`'s (#882 piece 8c).
fn cluster(p: &Value, mut c: Cluster) -> Result<Cluster, String> {
    // Opened out of range (edited by hand): it starts from what it draws with.
    (c.distance, c.size) = c.drawn();
    let number = |k: &str| p.get(k).filter(|v| !v.is_null()).map(|v| v.as_f64().ok_or(format!("{k} is a number of points")));
    if let Some(d) = number("distance") {
        c.distance = d?;
    }
    if let Some(d) = number("symbolSize") {
        c.size = d?;
    }
    let colour = |k: &str, v: &Value| v.as_str().and_then(rustgis_map::Rgba::from_hex).ok_or(format!("{k} must be #RRGGBB or #RRGGBBAA"));
    match p.get("fill") {
        None => {}
        Some(Value::Null) => c.fill = None,
        Some(v) => c.fill = Some(colour("fill", v)?),
    }
    match p.get("outline") {
        None | Some(Value::Null) => {}
        Some(v) => c.outline = colour("outline", v)?,
    }
    match p.get("count") {
        None => {}
        Some(Value::Null | Value::Bool(false)) => c.count = None,
        Some(Value::Bool(true)) => c.count = c.count.or(Cluster::default().count),
        Some(v) => {
            c.count = Some(
                colour("count", v).map_err(|_| "count is a colour (#RRGGBB or #RRGGBBAA), true, or false or null for none".to_string())?,
            )
        }
    }
    c.check()?;
    Ok(c)
}

/// A displacement setting from `layer.aggregation`'s keys, each left out keeping `d`'s (#882
/// piece 8c).
fn displacement(p: &Value, mut d: Displacement) -> Result<Displacement, String> {
    // Opened out of range (edited by hand): it starts from what it draws with.
    (d.distance, d.ring_width, d.gap, d.centre_size) = d.drawn();
    let number = |k: &str| p.get(k).filter(|v| !v.is_null()).map(|v| v.as_f64().ok_or(format!("{k} is a number of points")));
    if let Some(v) = number("distance") {
        d.distance = v?;
    }
    if let Some(v) = number("ringWidth") {
        d.ring_width = v?;
    }
    if let Some(v) = number("gap") {
        d.gap = v?;
    }
    if let Some(v) = number("centerSize") {
        d.centre_size = v?;
    }
    match p.get("placement").filter(|v| !v.is_null()) {
        None => {}
        Some(v) => {
            d.placement = match v.as_str() {
                Some("ring") => Placement::Ring,
                Some("rings") => Placement::Rings,
                Some("grid") => Placement::Grid,
                _ => return Err("placement is \"ring\", \"rings\" or \"grid\"".into()),
            }
        }
    }
    // A colour, true for the default's, or false or null for none.
    let colour = |k: &str, v: &Value, default: Option<rustgis_map::Rgba>, current: Option<rustgis_map::Rgba>| match v {
        Value::Null | Value::Bool(false) => Ok(None),
        Value::Bool(true) => Ok(current.or(default)),
        v => v
            .as_str()
            .and_then(rustgis_map::Rgba::from_hex)
            .map(Some)
            .ok_or(format!("{k} is a colour (#RRGGBB or #RRGGBBAA), true, or false or null for none")),
    };
    let start = Displacement::default();
    if let Some(v) = p.get("ring") {
        d.ring = colour("ring", v, start.ring, d.ring)?;
    }
    if let Some(v) = p.get("center") {
        d.centre = colour("center", v, start.centre, d.centre)?;
    }
    if let Some(v) = p.get("centerOutline") {
        d.centre_outline = colour("centerOutline", v, start.centre_outline, d.centre_outline)?;
    }
    d.check()?;
    Ok(d)
}

/// The heat map `layer.aggregation` sets on layer `id`: `heat` (the layer's current one, else
/// the default) with the keys `p` gives; and the weight, quoted, when it couldn't be checked
/// against the whole layer ([`Weighing::Unchecked`]).
fn heat_map(s: &Session, p: &Value, id: u32, mut heat: HeatMap) -> Result<(HeatMap, Option<(String, usize)>), String> {
    let mut unchecked = None;
    // A heat map opened out of range (edited by hand) starts from what it draws with, so changing
    // only its colours works and keeps those values.
    (heat.radius, heat.max) = (heat.drawn_radius(), heat.drawn_max());
    let was_metres = heat.metres;
    match p.get("radiusUnit") {
        None | Some(Value::Null) => {}
        Some(Value::String(u)) => match u.as_str() {
            "points" => heat.metres = false,
            "metres" | "meters" => heat.metres = true,
            o => return Err(format!("unknown radiusUnit '{o}': points or metres")),
        },
        Some(_) => return Err("radiusUnit is \"points\" or \"metres\"".into()),
    }
    if let Some(v) = p.get("radius").filter(|v| !v.is_null()) {
        heat.radius = v.as_f64().ok_or("radius is a number")?;
    } else if heat.metres != was_metres {
        // A new unit given alone: the default radius in that unit, not the old number in a new
        // unit. The unit the heat map already has keeps its radius.
        heat.radius = if heat.metres { 1000.0 } else { HeatMap::default().radius };
    }
    match p.get("weight") {
        None => {}
        Some(Value::Null) => heat.weight = None,
        Some(Value::String(t)) if t.trim().is_empty() => heat.weight = None,
        Some(Value::String(t)) => {
            let ds = &s.map().layer(id).ok_or("no such layer")?.dataset;
            let e = rustgis_data::query::parse_fields_with_diagnostics(t, ds)
                .map_err(|e| rustgis_data::error::ErrorCode::with_context(&e, "weight doesn't read"))?;
            // A field it reads whose name another field shares ignoring case is refused, as other
            // settings kept by a field's name are (#1955).
            for (i, f) in ds.fields.iter().enumerate() {
                if rustgis_data::query::reads_field(&e, i) {
                    super::edit::kept_field(ds, &f.name, "a heat map's weight")?;
                }
            }
            match weighs_nothing(t, &e, ds) {
                Weighing::Weighs => {}
                Weighing::Unchecked(named, read) => unchecked = Some((named, read)),
                Weighing::Nothing(named) => {
                    return Err(format!(
                        "weight: {named} gives no number for any of the layer's {} points, so every point would weigh nothing; weigh by a numeric field or an expression of one",
                        ds.features.len()
                    ));
                }
            }
            heat.weight = Some(t.trim().to_string());
        }
        Some(_) => return Err("weight is a numeric field's name or an expression, or null".into()),
    }
    match p.get("max") {
        None => {}
        Some(Value::Null) => heat.max = None,
        Some(v) => heat.max = Some(v.as_f64().ok_or("max is a number above 0, or null")?),
    }
    match p.get("ramp") {
        None | Some(Value::Null) => {}
        Some(Value::String(name)) => heat.ramp = s.ramp(name)?,
        Some(_) => return Err("ramp is a colour ramp's name".into()),
    }
    heat.check()?;
    Ok((heat, unchecked))
}

/// A vector layer's drop shadow or outer glow (#3734), as `layer.shadow` and `layer.glow` set it.
trait Beneath: Copy + Default + PartialEq {
    /// What a message calls it (with its article), and the key the command answers with.
    const NAME: &'static str;
    const KEY: &'static str;
    /// The keys that set it, as `layer.shadow` and `layer.glow` list them.
    const KEYS: &'static [&'static str];
    fn of(l: &rustgis_map::Layer) -> Option<Self>;
    fn put(l: &mut rustgis_map::Layer, v: Option<Self>);
    /// Its numbers, by the keys that set them.
    fn numbers(&mut self) -> Vec<(&'static str, &mut f64)>;
    fn color(&mut self) -> &mut rustgis_map::Rgba;
    fn drawn(&self) -> Self;
    fn check(&self) -> Result<(), String>;
    /// As the command takes it.
    fn json(mut self) -> Value {
        let mut v = json!({});
        for (k, n) in self.numbers() {
            v[k] = json!(*n);
        }
        v["color"] = json!(self.color().hex());
        v
    }
}

impl Beneath for DropShadow {
    const NAME: &'static str = "a drop shadow";
    const KEY: &'static str = "shadow";
    const KEYS: &'static [&'static str] = &["dx", "dy", "blur", "color", "opacity"];
    fn of(l: &rustgis_map::Layer) -> Option<Self> {
        l.shadow
    }
    fn put(l: &mut rustgis_map::Layer, v: Option<Self>) {
        l.shadow = v;
    }
    fn numbers(&mut self) -> Vec<(&'static str, &mut f64)> {
        vec![("dx", &mut self.dx), ("dy", &mut self.dy), ("blur", &mut self.blur), ("opacity", &mut self.opacity)]
    }
    fn color(&mut self) -> &mut rustgis_map::Rgba {
        &mut self.color
    }
    fn drawn(&self) -> Self {
        DropShadow::drawn(self)
    }
    fn check(&self) -> Result<(), String> {
        DropShadow::check(self)
    }
}

impl Beneath for OuterGlow {
    const NAME: &'static str = "an outer glow";
    const KEY: &'static str = "glow";
    const KEYS: &'static [&'static str] = &["spread", "blur", "color", "opacity"];
    fn of(l: &rustgis_map::Layer) -> Option<Self> {
        l.glow
    }
    fn put(l: &mut rustgis_map::Layer, v: Option<Self>) {
        l.glow = v;
    }
    fn numbers(&mut self) -> Vec<(&'static str, &mut f64)> {
        vec![("spread", &mut self.spread), ("blur", &mut self.blur), ("opacity", &mut self.opacity)]
    }
    fn color(&mut self) -> &mut rustgis_map::Rgba {
        &mut self.color
    }
    fn drawn(&self) -> Self {
        OuterGlow::drawn(self)
    }
    fn check(&self) -> Result<(), String> {
        OuterGlow::check(self)
    }
}

/// `layer.shadow` and `layer.glow` (#3734): sets, changes or removes a vector layer's drop shadow
/// or outer glow. A key left out or null keeps the current value (the default when it has none).
/// A value out of range or of the wrong type is refused, changing nothing. A raster layer takes
/// only `"off": true`, which clears one saved with it (one it doesn't draw).
fn set_beneath<E: Beneath>(s: &mut Session, p: &Value) -> CmdResult {
    let id = s.layer_id(p)?;
    let layer = s.map().layer(id).ok_or("no such layer")?;
    let off = match p.get("off") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err("off is true or false".into()),
    };
    if layer.is_raster() && !off {
        return Err(format!("{} is cast by feature layers, not rasters (\"off\": true clears one saved with a raster)", E::NAME));
    }
    // A value opened out of range (edited by hand) starts from what it draws with.
    let mut effect = E::of(layer).map(|d| d.drawn()).unwrap_or_default();
    if off {
        let given: Vec<&str> = E::KEYS.iter().copied().filter(|k| p.get(*k).is_some_and(|v| !v.is_null())).collect();
        if !given.is_empty() {
            return Err(format!("{} can't be given with \"off\": true", given.join(", ")));
        }
        with(s, p, |l| E::put(l, None))?;
        return Ok(json!({E::KEY: null}));
    }
    for (key, value) in effect.numbers() {
        match p.get(key) {
            None | Some(Value::Null) => {}
            Some(_) => *value = f(p, key).ok_or_else(|| format!("{key} is a number"))?,
        }
    }
    if let Some(Some(c)) = super::opaque_color(p, "color")? {
        *effect.color() = c;
    }
    effect.check()?;
    with(s, p, |l| E::put(l, Some(effect)))?;
    Ok(json!({E::KEY: effect.json()}))
}

/// What `layer.tone` changes: a map layer by its id, or a tile layer by its place in the list.
#[derive(Clone, Copy)]
enum Toned {
    Layer(u32),
    Tiles(usize),
}

/// The layer `layer.tone` names: a tile layer by `index`, as `map.setTiles` takes it, or `layer`,
/// a map layer's id or the name of either; by default the active layer, or the tile layer picked
/// in the Layers pane. A name several of them have is refused, not guessed.
fn toned(input: &impl super::InputSource, p: &Value) -> Result<Toned, String> {
    let context = input.input_context();
    let map = context.map();
    let given = |k: &str| p.get(k).is_some_and(|v| !v.is_null());
    if given("index") {
        if given("layer") {
            return Err("give layer or index, not both".into());
        }
        let i = super::uint(p, "index").and_then(|i| usize::try_from(i).ok()).filter(|i| *i < map.tiles.len());
        return i.map(Toned::Tiles).ok_or_else(|| "no tile layer at that index".into());
    }
    if let Some(name) = p.get("layer").and_then(Value::as_str) {
        let named = |n: &str| n.eq_ignore_ascii_case(name.trim());
        let tiles = map.tiles.iter().enumerate().filter(|(_, t)| named(&t.name)).map(|(i, _)| Toned::Tiles(i));
        let mut found = tiles.chain(map.layers.iter().filter(|l| l.is_raster() && named(&l.name)).map(|l| Toned::Layer(l.id)));
        if let Some(one) = found.next() {
            // (A feature layer of that name takes no tone, so the other is meant.)
            if found.next().is_some() {
                return Err(format!(
                    "more than one raster or tile layer is named '{name}': give the raster layer's id, or the tile layer's index (0 = top)"
                ));
            }
            return Ok(one);
        }
    } else if !given("layer")
        && context.active_layer.is_none()
        && let Some(i) = map.tiles.iter().position(|t| t.selected)
    {
        return Ok(Toned::Tiles(i));
    }
    context.layer_id(p).map(Toned::Layer)
}

/// The polygon layer a tone's `mask` (an object) names, by its name or its id.
fn tone_mask_layer<'a>(map: &'a rustgis_map::Map, mask: &Value) -> Result<&'a rustgis_map::Layer, String> {
    match mask.get("layer") {
        Some(Value::String(name)) if !name.trim().is_empty() => mask_layer(map, name, false, None),
        Some(id @ Value::Number(_)) => {
            let found = super::uint(mask, "layer").and_then(|id| map.layer(u32::try_from(id).ok()?));
            let l = found.filter(|l| l.geometry_type() == GeometryType::Polygon).ok_or_else(|| format!("no polygon layer {id}"))?;
            // Kept by name, as a layer's own mask is, which finds the first one named so.
            if mask_layer(map, &l.name, false, None)?.id != l.id {
                return Err(format!("another polygon layer is named '{}': rename one, as a mask keeps its layer by name", l.name));
            }
            Ok(l)
        }
        _ => Err("a tone's mask names its polygon layer: {\"layer\": name or id, \"inside\"?, \"feather\"?}".into()),
    }
}
/// The layer of `map` whose shapes or values say where the raster `l` is drawn (Masking), if any: an
/// export that draws the raster alone would show what the map hides.
pub(super) fn raster_masked_by<'a>(map: &rustgis_map::Map, l: &'a rustgis_map::Layer) -> Option<&'a str> {
    let shapes = l.mask.as_deref().filter(|name| map.mask_polygon_layer(name).is_some());
    let values = || l.raster_mask.as_ref().map(|m| m.raster.as_str()).filter(|name| map.layer_by_name(name).is_some());
    shapes.or_else(values)
}

/// Refuses for web tiles a raster the map masks ([`raster_masked_by`]), as one whose tone is, and a
/// Shaded Relief with rock hachures (#5195), which the tiles would be written without.
pub(crate) fn whole_for_tiles(map: &rustgis_map::Map, l: &rustgis_map::Layer) -> Result<(), String> {
    use rustgis_map::raster::RasterRenderer;
    if l.raster.as_ref().is_some_and(|r| matches!(r.style.renderer, RasterRenderer::ShadedRelief { rock_hachures: Some(_), .. })) {
        return Err(format!(
            "'{}' has rock hachures, which web tiles can't take: take them off (raster.symbology with \"type\": \"shadedRelief\", \"rockHachures\": false, and the relief's ramp, azimuth, altitude and zFactor) before exporting tiles",
            l.name
        ));
    }
    raster_masked_by(map, l).map_or(Ok(()), |by| {
        Err(format!(
            "'{}' is masked by '{by}', which web tiles can't take: take the mask off (layer.mask with \"mask\": null) before exporting tiles",
            l.name
        ))
    })
}

/// Takes off a tone's mask when the map in view has no polygon layer of the name it gives, and says
/// so of `what`, which brought the tone.
pub(super) fn unmask_tone(s: &mut Session, what: &str, tone: &mut Option<Tone>) {
    let mask = tone.as_mut().and_then(|t| t.mask.take_if(|m| s.map().mask_polygon_layer(&m.layer).is_none()));
    let Some(mask) = mask else { return };
    let text = "{what}: this map has no polygon layer '{mask}', which its tone is masked by, so the tone covers the whole layer";
    let text = crate::notice_text::NoticeText::format(text, [("what", what.to_string().into()), ("mask", mask.layer.into())]);
    s.notify_loss(rustgis_data::loss::LossCode::DroppedMask, text);
}

/// `layer.tone`'s `mask`: `None` when it is left out, `Some(None)` for null (the whole layer).
fn tone_mask(map: &rustgis_map::Map, p: &Value) -> Result<Option<Option<ToneMask>>, String> {
    let Some(given) = p.get("mask") else { return Ok(None) };
    if given.is_null() {
        return Ok(Some(None));
    }
    let keys = given.as_object().ok_or("mask is {\"layer\": a polygon layer, \"inside\"?, \"feather\"?}, or null for the whole layer")?;
    if let Some(key) = keys.keys().find(|k| !["layer", "inside", "feather"].contains(&k.as_str())) {
        return Err(format!("a tone's mask has no '{key}': it takes layer, inside and feather"));
    }
    let set = |k: &str| given.get(k).filter(|v| !v.is_null());
    let inside = set("inside").map_or(Some(true), super::bool_value).ok_or("inside is true or false")?;
    let feather = set("feather").map_or(Some(0.0), |_| f(given, "feather")).ok_or("feather is a number of millimetres")?;
    Ok(Some(Some(ToneMask { layer: tone_mask_layer(map, given)?.name.clone(), inside, feather })))
}

/// Binds the layer or tile layer `layer.tone` changes, and its mask's polygon layer.
pub(crate) fn tone_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let mut inputs = match toned(input, p) {
        Ok(Toned::Tiles(i)) => super::tiles::tile_inputs(input.map(), [i]),
        // By its id: a feature layer of its name, which takes no tone, may come first.
        Ok(Toned::Layer(id)) if p.get("layer").is_some_and(Value::is_string) => super::Inputs::single_layer(input, &json!({"layer": id}))?,
        _ => super::Inputs::single_layer(input, p)?,
    };
    let map = input.map();
    match p.get("mask").and_then(|m| Some((m, m.get("layer")?))) {
        Some((_, Value::String(name))) => tile_mask_inputs(map, &json!({"mask": name}), &mut inputs)?,
        Some((mask, Value::Number(_))) => inputs.extend(super::Inputs::layers([(map, tone_mask_layer(map, mask)?)])),
        _ => {}
    }
    Ok(inputs)
}

/// `layer.tone` (#5200): greys, lightens or changes the contrast of one raster or tile layer. A
/// key left out or null keeps the current value (a null `mask` takes the mask off); one out of
/// range or of the wrong type is refused, changing nothing. All at 0, or `"reset": true`, takes the
/// tone off, its mask with it (a feature layer takes only that, which clears one saved with it).
fn set_tone(s: &mut Session, p: &Value) -> CmdResult {
    const KEYS: [&str; 3] = ["saturation", "brightness", "contrast"];
    let target = toned(s, p)?;
    let reset = match p.get("reset") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err("reset is true or false".into()),
    };
    let given: Vec<&str> = KEYS.into_iter().chain(["mask"]).filter(|k| p.get(*k).is_some_and(|v| !v.is_null())).collect();
    if reset && !given.is_empty() {
        return Err(format!("{} can't be given with \"reset\": true", given.join(", ")));
    }
    if !reset && given.is_empty() && p.get("mask").is_none() {
        return Err("give saturation, brightness or contrast (-100 to 100), mask, or \"reset\": true".into());
    }
    let (name, now) = match target {
        Toned::Layer(id) => {
            let l = s.map().layer(id).ok_or("no such layer")?;
            if !l.is_raster() && !reset {
                return Err(rustgis_data::error::ErrorCode::WrongLayerType.message(format!(
                    "layer '{}' is a feature layer: a tone is for raster layers and tile layers (imagery, basemaps, WMS)",
                    l.name
                )));
            }
            (l.name.clone(), l.tone.as_ref())
        }
        Toned::Tiles(i) => s.map().tiles.get(i).map(|t| (t.name.clone(), t.tone.as_ref())).ok_or("no tile layer at that index")?,
    };
    // One opened out of range (edited by hand) starts from what it draws with.
    let mut tone = if reset { Tone::default() } else { now.map(|t| t.drawn()).unwrap_or_default() };
    for (key, value) in KEYS.into_iter().zip([&mut tone.saturation, &mut tone.brightness, &mut tone.contrast]) {
        if given.contains(&key) {
            *value = f(p, key).ok_or_else(|| format!("{key} is a number from -100 to 100"))?;
        }
    }
    if let Some(mask) = tone_mask(s.map(), p)? {
        tone.mask = mask;
    }
    tone.check()?;
    if tone.mask.is_some() && !tone.shows() {
        if given.contains(&"mask") {
            return Err("a mask says where a tone applies: give saturation, brightness or contrast with it, one of them not 0".into());
        }
        let text = format!("{name}: the tone is taken off, and its mask with it");
        s.notify_loss(rustgis_data::loss::LossCode::DroppedMask, text.into());
    }
    let tone = Some(tone).filter(Tone::shows);
    let answer = json!({"layer": name, "tone": tone.as_ref().map(tone_json)});
    let m = s.map_mut();
    match target {
        Toned::Layer(id) => m.layer_mut(id).ok_or("no such layer")?.tone = tone,
        Toned::Tiles(i) => m.tiles.get_mut(i).ok_or("no tile layer at that index")?.tone = tone,
    }
    Ok(answer)
}

/// A tone as `layer.tone` takes it.
pub(super) fn tone_json(t: &Tone) -> Value {
    let mut tone = json!({"saturation": t.saturation, "brightness": t.brightness, "contrast": t.contrast});
    if let (Some(m), Some(o)) = (&t.mask, tone.as_object_mut()) {
        o.insert("mask".into(), json!({"layer": m.layer, "inside": m.inside, "feather": m.feather}));
    }
    tone
}

pub fn commands() -> Vec<C> {
    vec![
        C::new("layer.blend", "Layer Blend", "Style › Effects", |s, p| {
            let read = |key: &str| ps(p, key).map(|m| Blend::from_code(m).ok_or_else(|| format!("unknown blend mode '{m}'"))).transpose();
            let given = |key: &str| p.get(key).is_some_and(|v| !v.is_null());
            let (mode, features) = (read("mode")?, read("features")?);
            if features.is_none() && given("features") {
                return Err("features takes a blend mode's name".into());
            }
            if mode.is_none() && (features.is_none() || given("mode")) {
                return Err("mode is required".into());
            }
            let id = s.layer_id(p)?;
            if features.is_some() && s.map().layer(id).is_some_and(|l| l.raster.is_some()) {
                return Err("a raster layer has no features to blend with each other".into());
            }
            with(s, p, |l| {
                l.blend = mode.unwrap_or(l.blend);
                l.feature_blend = features.unwrap_or(l.feature_blend);
            })
        })
        .roles(&[])
        .effects(crate::policy::Effects::NONE)
        .when(need_layer)
        .params(r#"{"layer"?, "mode": "normal"|"multiply"|"screen"|"add"|"overlay"|"softLight"|"hardLight"|"color"|"luminosity"|"darken"|"lighten"|"difference" | "features": one of the same modes} (either or both; one left out stays as it is. mode: how a raster or feature layer's colours combine with what is beneath it; "add" sums them, as Plus, Addition or Linear Dodge in other programs; "softLight" suits a relief over imagery; "color" keeps the brightness beneath, "luminosity" the hues beneath. features: how a feature layer's features combine with each other where they overlap, on the layer's own picture; "add" lights up where many gather)"#),
        C::new("layer.tone", "Layer Tone", "Style › Effects", set_tone)
            .inputs(tone_inputs)
            .roles(&[])
            .effects(crate::policy::Effects::NONE)
            .when(need_toned)
            .params(
                r#"{"layer"?: a raster layer's name or id, or a tile layer's name (the active layer, or the tile layer picked in the Layers pane, by default), "index"?: a tile layer by its number (0 = top), as map.setTiles takes it, in place of layer, "saturation"?: -100 (greys) to 100, "brightness"?: -100 (black) to 100 (white), "contrast"?: -100 (flat grey) to 100, "mask"?: {"layer": a polygon layer's name or id, "inside"?: bool (default true; false: outside its shapes), "feather"?: 0 to 50 millimetres on the page its edge fades over, outward (default 0)} or null (the whole layer again), "reset"?: bool} (changes the colours of that layer alone, wherever it is drawn, leaving what is transparent as it is; map.effects does the same to the whole view. A key left out or null keeps the layer's value, 0 at first, except mask, which null takes off; all at 0, or "reset": true, which takes no other key, removes the tone and its mask. A mask applies the tone only inside, or only outside, the shapes of a polygon layer, hidden or not. The colours of its legend stay as they are)"#,
            ),
        C::new("layer.shadow", "Drop Shadow", "Style › Effects", set_beneath::<DropShadow>)
            .roles(&[])
            .effects(crate::policy::Effects::NONE)
            .when(need_layer)
            .params(
                r##"{"layer"?, "dx"?: points (1/96 inch) across, -100 to 100 (default 1), "dy"?: points (1/96 inch) down, -100 to 100 (default 1.5), "blur"?: points (1/96 inch) the edge spreads, 0 to 50 (default 2; 0: a hard edge), "color"?: "#RRGGBB" (default black), "opacity"?: 0 to 1 (default 0.5), "off"?: bool} (a soft shadow drawn under a vector layer, cast by its features, not its labels; a key left out or null keeps the layer's shadow's value, or the default when it has none; "off": true removes the shadow and takes no other key; a raster layer takes only that)"##,
            ),
        C::new("layer.glow", "Outer Glow", "Style › Effects", set_beneath::<OuterGlow>)
            .roles(&[])
            .effects(crate::policy::Effects::NONE)
            .when(need_layer)
            .params(
                r##"{"layer"?, "spread"?: points (1/96 inch) the features are widened by before the blur, 0 to 50 (default 1), "blur"?: points (1/96 inch) the edge spreads, 0 to 50 (default 3; 0: a hard edge), "color"?: "#RRGGBB" (default white), "opacity"?: 0 to 1 (default 0.9), "off"?: bool} (a soft glow drawn round a vector layer, under it and over its drop shadow, cast by its features, not its labels; a key left out or null keeps the layer's glow's value, or the default when it has none; "off": true removes the glow and takes no other key; a raster layer takes only that)"##,
            ),
        C::new("layer.mask", "Masking", "Style › Drawing", |s, p| {
            let id = s.layer_id(p)?;
            let (mask, values) = mask_of(s, p, id)?;
            with(s, p, |l| {
                l.mask = mask;
                l.raster_mask = values;
            })
        })
        .inputs(mask_inputs)
        .roles(&[])
        .effects(crate::policy::Effects::NONE)
        .when(need_layer)
        .params(r#"{"layer"?, "mask": polygon layer|{"raster", "min"?, "max"?, "inside"?: bool, "feather"?: raster units}|null}"#),
        C::new("layer.swipe", "Swipe", "Style › Compare", |s, p| {
            let id = s.layer_id(p)?;
            let pos = match p.get("position") {
                None | Some(Value::Null) => None,
                Some(v) => Some(v.as_f64().filter(|x| x.is_finite()).ok_or("position is 0 to 1 across the view")?),
            };
            s.map_mut().swipe = match (pos, b(p, "off")) {
                (_, Some(true)) => None,
                (Some(x), _) => Some((id, x.clamp(0.0, 1.0))),
                (None, _) => Some((id, 0.5)),
            };
            Ok(json!({"swipe": s.map().swipe.map(|(l, x)| json!({"layer": l, "position": x}))}))
        })
        .roles(&[])
        .effects(crate::policy::Effects::NONE)
        .when(need_layer)
        .params(r#"{"layer"?, "position"?: 0..1, "off"?: bool}"#),
        C::new("raster.rotation", "Rotation Type", "Style › Rotation", |s, p| {
            let a = f(p, "angle").ok_or("angle is required (degrees clockwise)")?;
            let id = s.layer_id(p)?;
            let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
            let rl = l.raster.as_mut().ok_or("this works on raster layers")?;
            rl.style.rotation = a.rem_euclid(360.0);
            Ok(json!({"angle": rl.style.rotation}))
        })
        .roles(&[])
        .effects(crate::policy::Effects::NONE)
        .when(need_raster)
        .params(r#"{"layer"?, "angle": degrees clockwise}"#),
        C::new("layer.displayFilters", "Display Filters", "Style › Drawing", display_filters)
            .roles(&[])
            .effects(crate::policy::Effects::NONE)
            .when(need_feature_layer)
            .params(r#"{"layer"?, "filters": [{"name", "minScale"?, "maxScale"?, "where"}] (empty to clear)}"#),
        C::new("layer.aggregation", "Aggregation", "Style › Drawing", |s, p| {
            let id = s.layer_id(p)?;
            if s.map().layer(id).map(|l| l.geometry_type()) != Some(GeometryType::Point) {
                return Err("aggregation bins point layers".into());
            }
            let current = s.map().layer(id).and_then(|l| l.aggregation.clone());
            if p.get("shape").is_some_and(|v| !v.is_null() && !v.is_string()) {
                return Err("shape is \"hexagon\", \"square\", \"heatmap\", \"cluster\", \"displacement\" or \"none\"".into());
            }
            // A key the chosen shape doesn't take is refused, changing nothing.
            let given = |keys: &[&'static str]| keys.iter().copied().filter(|k| p.get(*k).is_some_and(|v| !v.is_null())).collect::<Vec<_>>();
            const HEAT: [&str; 5] = ["radius", "radiusUnit", "weight", "max", "ramp"];
            // Clusters' own keys, displacement's own, and the distance both take.
            const CLUSTER: [&str; 4] = ["symbolSize", "fill", "outline", "count"];
            const DISPLACE: [&str; 7] = ["placement", "ring", "ringWidth", "gap", "center", "centerSize", "centerOutline"];
            const DISTANCE: [&str; 1] = ["distance"];
            let (wrong, shape) = match ps(p, "shape") {
                Some("heatmap") => (given(&[&["size"][..], &CLUSTER, &DISPLACE, &DISTANCE].concat()), "a heat map doesn't"),
                Some("hexagon" | "square") => (given(&[&HEAT[..], &CLUSTER, &DISPLACE, &DISTANCE].concat()), "bins don't"),
                Some("cluster") => (given(&[&["size"][..], &HEAT, &DISPLACE].concat()), "clusters don't"),
                Some("displacement") => (given(&[&["size"][..], &HEAT, &CLUSTER].concat()), "displacement doesn't"),
                // Aggregation off (or "shape" left out, which turns it off) takes no heat map,
                // cluster or displacement key. `size` stays ignored there: the menu sent it with
                // "none" before heat maps, so saved steps and scripts carry it.
                Some("none") | None => (given(&[&HEAT[..], &CLUSTER, &DISPLACE, &DISTANCE].concat()), "no aggregation doesn't"),
                _ => (Vec::new(), ""),
            };
            if !wrong.is_empty() {
                let (is, it) = if wrong.len() == 1 { ("is", "it") } else { ("are", "them") };
                return Err(format!("{} {is} for another shape: {shape} take {it}", wrong.join(", ")));
            }
            let mut unchecked = None;
            let agg = match ps(p, "shape") {
                None | Some("none") => None,
                Some(sh @ ("hexagon" | "square")) => Some(Aggregation::bins(sh == "hexagon", f(p, "size").unwrap_or(24.0).clamp(4.0, 400.0))),
                Some("heatmap") => {
                    let heat;
                    (heat, unchecked) = heat_map(s, p, id, current.as_ref().and_then(|a| a.heat.clone()).unwrap_or_default())?;
                    let (hexagons, size) = current.as_ref().map_or((true, 24.0), |a| (a.hexagons, a.size));
                    Some(Aggregation { heat: Some(heat), ..Aggregation::bins(hexagons, size) })
                }
                Some("cluster") => {
                    // From the displaced points' distance when switching from them, as the other way.
                    let from_displaced = |d: &Displacement| Cluster { distance: d.distance, ..Cluster::default() };
                    let start = current.as_ref().and_then(|a| a.cluster.clone().or_else(|| a.displacement.as_ref().map(from_displaced)));
                    let start = start.unwrap_or_default();
                    let (hexagons, size) = current.as_ref().map_or((true, 24.0), |a| (a.hexagons, a.size));
                    Some(Aggregation { cluster: Some(cluster(p, start)?), ..Aggregation::bins(hexagons, size) })
                }
                Some("displacement") => {
                    // From the clusters' distance when switching from them, as QGIS keeps it.
                    let start = current.as_ref().and_then(|a| {
                        a.displacement
                            .clone()
                            .or_else(|| a.cluster.as_ref().map(|c| Displacement { distance: c.distance, ..Displacement::default() }))
                    });
                    let (hexagons, size) = current.as_ref().map_or((true, 24.0), |a| (a.hexagons, a.size));
                    let next = displacement(p, start.unwrap_or_default())?;
                    Some(Aggregation { displacement: Some(next), ..Aggregation::bins(hexagons, size) })
                }
                Some(o) => return Err(format!("unknown aggregation shape '{o}'")),
            };
            let binned = s.map().layer(id).is_some_and(rustgis_map::Layer::bins_points);
            let r = with(s, p, |l| l.aggregation = agg)?;
            if let Some((named, read)) = unchecked {
                let layer = s.map().layer(id).map(|l| l.name.clone()).unwrap_or_default();
                s.notify_text(unchecked_weight_note(&layer, &named, read), false);
            }
            super::diagram::hidden_notice(s, id);
            super::layer::size_hidden_notice(s, id);
            // Once, as the points stop showing: not at each change to a heat map or its bins.
            if !binned {
                super::layout::bar_settings_notice(s, id);
            }
            Ok(r)
        })
        .roles(&[])
        .effects(crate::policy::Effects::NONE)
        .when(need_feature_layer)
        .params(
            r#"{"layer"?, "shape": "hexagon"|"square"|"heatmap"|"cluster"|"displacement"|"none", "size"?: points (1/96 inch; bins: 4 to 400, default 24), "distance"?: points (1/96 inch; cluster and displacement: how near on the page a point must lie to a group's first point, across and down, to join it; 1 to 200, default 11.3, QGIS's 3 mm), "placement"?: "ring"|"rings"|"grid" (displacement: a group's points on one ring around its middle, on rings around its center symbol, or on a grid; default "ring"), "ring"?: colour|bool|null (displacement: the ring's, or a grid's lines', colour, default #7d7d7d; true: shown, in that colour when it was off; false or null: none), "ringWidth"?: points (1/96 inch; displacement: 0 to 20, default 1.5, QGIS's 0.4 mm), "gap"?: points (1/96 inch; displacement: more room between the middle and the ring, or between a grid's places; 0 to 100, default 0), "center"?: colour|bool|null (displacement: the center symbol's fill, a circle at the group's middle, default red; true: shown, in red when it was off; false or null: none), "centerSize"?: points (1/96 inch; displacement: the center symbol's diameter, 0 to 100, default 7.6, QGIS's 2 mm), "centerOutline"?: colour|bool|null (displacement: the center symbol's outline, default #232323; true: shown, dark grey when it was off; false or null: none, and a center clear with none draws nothing but keeps its room), "symbolSize"?: points (1/96 inch; cluster: its circle's diameter; 4 to 100, default 15.1, QGIS's 4 mm), "fill"?: colour|null (cluster: its circle's fill; null: its points' own colour where they all have one, else the layer's first symbol's), "outline"?: colour (cluster: its circle's outline, default #232323), "count"?: colour|bool|null (cluster: the colour the number of its points is written in, default white; false or null: none), "radius"?: (heatmap: the kernel's radius; 1 to 200 points of 1/96 inch, or 0.01 to 1000000 metres; default 20 points), "radiusUnit"?: "points"|"metres" (heatmap: points, of 1/96 inch, stay the same size on the screen at every zoom, metres cover the same ground), "weight"?: expression|null (heatmap: each point's weight, in the language of queries: a numeric field's name, quoted when it holds a space ("\"Pop total\""), or an expression of fields; a weight that gives no number for any point is refused (said instead on a layer too large to read whole); a point whose weight is no number, or below 0, adds nothing; null: 1 each), "max"?: number|null (heatmap: the density drawn at the ramp's end, a lone point of weight 1 giving 1 at its centre; null: the densest place in the view), "ramp"?: colour ramp name (heatmap: default Inferno)} (heatmap, cluster and displacement: a key left out keeps the layer's current setting (displacement switched to from clusters starts from their distance), except that "radiusUnit" given without "radius" and changing the unit takes that unit's default radius (20 points of 1/96 inch or 1000 metres), and a stored value out of range (a file edited by hand) is saved as drawn: a radius, distance, symbolSize, ringWidth, gap or centerSize held to its range, a maximum not above 0 as null; "shape" left out removes the aggregation; a key of another shape (bins' "size", a heat map's, clusters' or displacement's keys, which "none" or no "shape" doesn't take either), given other than null, is refused)"#,
        ),
        C::new("layer.extrusion", "Layer Extrusion", "Style › Extrusion", extrusion)
            .roles(&[])
            .effects(crate::policy::Effects::NONE)
            .when(need_polygons)
            .params(
                r#"{"layer"?: name|id | [name|id] (default: the active layer; a list is set alike in one step, or refused whole), "type": "none"|"height"|"field", "field"?: a numeric field's name (its values are metres), "height"?: metres, "factor"?: number}"#,
            ),
        C::new("layer.faces", "Faces", "Style › Faces", |s, p| {
            let (cull, light) = (b(p, "culling"), b(p, "lighting"));
            change_extrusion(s, p, |x| {
                if let Some(v) = cull {
                    x.face_culling = v;
                }
                if let Some(v) = light {
                    x.lighting = v;
                }
            })
        })
        .roles(&[])
        .effects(crate::policy::Effects::NONE)
        .when(need_polygons)
        .params(r#"{"layer"?, "culling"?: bool, "lighting"?: bool}"#),
        C::new("layer.lightShadow", "Light and Shadow", "Style › Light and Shadow", |s, p| {
            let (light, shadow) = (b(p, "lighting"), b(p, "shadows"));
            change_extrusion(s, p, |x| {
                if let Some(v) = light {
                    x.lighting = v;
                }
                if let Some(v) = shadow {
                    x.shadows = v;
                }
            })
        })
        .roles(&[])
        .effects(crate::policy::Effects::NONE)
        .when(need_polygons)
        .params(r#"{"layer"?, "lighting"?: bool, "shadows"?: bool}"#),
        C::new("layer.extrusionBase", "Extrusion Base", "Style › Extrusion", extrusion_base)
            .roles(&[])
            .effects(crate::policy::Effects::NONE)
            .when(need_polygons)
            .params(r#"{"layer"?: name|id | [name|id] (as layer.extrusion), "field"?: a numeric field's name (its values are metres; null or "" clears it), "base"?: metres (0 to 10,000,000)}"#),
    ]
}

fn display_filters(s: &mut Session, p: &Value) -> CmdResult {
    let id = s.layer_id(p)?;
    let ds = &s.map().layer(id).ok_or("no such layer")?.dataset;
    let list = p.get("filters").and_then(Value::as_array).ok_or("filters is required (an empty list clears them)")?;
    let mut filters = Vec::new();
    super::at_most("filters", "a layer", list, 50)?;
    for v in list {
        let w = v.get("where").and_then(Value::as_str).map(str::trim).filter(|w| !w.is_empty()).ok_or("each filter has a where clause")?;
        rustgis_data::query::parse_with_diagnostics(w, ds)?;
        let scale = |k: &str| v.get(k).and_then(Value::as_f64).filter(|x| x.is_finite() && *x > 0.0);
        filters.push(DisplayFilter {
            name: super::within("name", "a display filter's name", v.get("name").and_then(Value::as_str).unwrap_or("Filter"), 100)?,
            min_scale: scale("minScale"),
            max_scale: scale("maxScale"),
            where_: w.to_string(),
        });
    }
    let n = filters.len();
    with(s, p, |l| l.display_filters = filters)?;
    Ok(json!({"filters": n}))
}

/// The layers an extrusion command changes, and whether they were given as a list: `"layer"` as a
/// list of names or ids (each once), else the one layer it names, or the active layer.
fn targets(s: &Session, p: &Value) -> Result<(Vec<u32>, bool), String> {
    if p.get("layer").is_some_and(Value::is_array) { Ok((super::layer::layer_ids(s, p)?, true)) } else { Ok((vec![s.layer_id(p)?], false)) }
}

/// The names of the layers among `ids` that `bad` picks, quoted and joined ("'A', 'B'"; past five,
/// the first five and "and 3 more"), or `None` when it picks none.
fn named_where(s: &Session, ids: &[u32], bad: impl Fn(&rustgis_map::Layer) -> bool) -> Option<String> {
    let names: Vec<String> = ids
        .iter()
        .filter_map(|id| s.map().layer(*id))
        .filter(|l| bad(l))
        .map(|l| format!("'{}'", crate::project::short_name(&l.name)))
        .collect();
    match names.len() {
        0 => None,
        n if n > 5 => Some(format!("{} and {} more", names[..5].join(", "), n - 5)),
        _ => Some(names.join(", ")),
    }
}

/// A list of layers is checked whole before any changes, so a refusal leaves every one as it was:
/// each must be a polygon layer.
fn all_polygons(s: &Session, ids: &[u32]) -> Result<(), String> {
    match named_where(s, ids, |l| l.geometry_type() != GeometryType::Polygon) {
        Some(names) => Err(format!("extrusion raises polygon layers, and these aren't: {names}; no layer changed")),
        None => Ok(()),
    }
}

/// A list of layers must all have the numeric field `n`, or none changes.
fn all_have(s: &Session, ids: &[u32], n: &str) -> Result<(), String> {
    match named_where(s, ids, |l| numeric_field(&l.dataset, n).is_err()) {
        Some(names) => Err(format!("no numeric field '{n}' in {names}; no layer changed")),
        None => Ok(()),
    }
}

/// `layer.extrusion`: one layer, or a list of them set alike in one undo step. Each keeps its own
/// height and factor when they are left out, as one layer does.
fn extrusion(s: &mut Session, p: &Value) -> CmdResult {
    let (ids, listed) = targets(s, p)?;
    let t = ps(p, "type").ok_or("type is required")?;
    let field = match t {
        "none" | "height" => None,
        "field" => Some(ps(p, "field").ok_or("field is required")?),
        t => return Err(format!("unknown extrusion type '{t}'")),
    };
    if listed {
        all_polygons(s, &ids)?;
        if let Some(n) = field {
            all_have(s, &ids, n)?;
        }
    }
    let mut next = Vec::with_capacity(ids.len());
    for &id in &ids {
        let l = s.map().layer(id).ok_or("no such layer")?;
        let x = if t == "none" {
            None
        } else {
            let own = field.map(|n| numeric_field(&l.dataset, n)).transpose()?;
            // A new extrusion starts at 1,000 m, so it shows; an extruded layer keeps its own height
            // (the fallback where the field holds no number), as it keeps its factor. A constant
            // height of 0 shows nothing, so one kept at 0 (a city model's fallback) starts at
            // 1,000 m too.
            let height = l.extrusion.as_ref().map(|x| x.height).filter(|h| h.is_finite() && (t != "height" || *h > 0.0)).unwrap_or(1000.0);
            let keep = l.extrusion.clone().unwrap_or_default();
            Some(Extrusion {
                field: own,
                height: f(p, "height").unwrap_or(height).clamp(0.0, 1e7),
                factor: f(p, "factor").unwrap_or(keep.factor).clamp(0.0, 1e6),
                ..keep
            })
        };
        next.push((id, x));
    }
    for (id, x) in &mut next {
        if let Some(l) = s.map_mut().layer_mut(*id) {
            l.extrusion = x.take();
        }
    }
    // Diagrams the extrusion hides: one notice, as for one layer, with how many more it holds for.
    let hidden: Vec<String> = next.iter().filter_map(|(id, _)| s.map().layer(*id).and_then(super::diagram::hidden_text)).collect();
    match hidden.as_slice() {
        [] => {}
        [one] => s.notify(one.clone(), false),
        [first, rest @ ..] => {
            let more = if rest.len() == 1 { "1 more layer".to_string() } else { format!("{} more layers", rest.len()) };
            s.notify(format!("{first} (and {more} like it)"), false)
        }
    }
    // The globe draws polygons flat; extrusion shows on flat maps.
    Ok(if s.map().projection.is_globe() {
        json!({"note": "extrusion shows on flat maps; the globe draws the polygons flat"})
    } else {
        Value::Null
    })
}

/// The name of the numeric field `n` (matched as `field_index` matches), or why there is none.
pub(crate) fn numeric_field(ds: &rustgis_data::Dataset, n: &str) -> Result<String, String> {
    ds.field_index(n)
        .and_then(|i| ds.fields.get(i))
        .filter(|f| f.ty.is_numeric())
        .map(|f| f.name.clone())
        .ok_or_else(|| format!("no numeric field '{n}'"))
}

/// `layer.extrusionBase`: what an extruded layer's walls stand on, a numeric field (`field`) else
/// a constant (`base`), in metres times the extrusion's factor. Each left out stays as it is, so
/// the height, its field and the factor never change here; null or an empty name clears the
/// field, and a base that is no number, or is outside 0 to 1e7 metres (the height's limit), is
/// refused rather than changed. A list of layers is set alike in one undo step, and only when every
/// one is an extruded polygon layer with the field given.
fn extrusion_base(s: &mut Session, p: &Value) -> CmdResult {
    let (ids, listed) = targets(s, p)?;
    if listed {
        all_polygons(s, &ids)?;
        if let Some(names) = named_where(s, &ids, |l| l.extrusion.is_none()) {
            return Err(format!("turn extrusion on first (Layer Extrusion) in {names}; no layer changed"));
        }
    } else if ids.first().and_then(|id| s.map().layer(*id)).ok_or("no such layer")?.extrusion.is_none() {
        return Err("turn extrusion on first (Layer Extrusion)".into());
    }
    let name = match p.get("field") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(v) => match v.as_str().ok_or("field is a field name, or null to clear it")? {
            "" => Some(None),
            n => Some(Some(n)),
        },
    };
    if listed && let Some(Some(n)) = name {
        all_have(s, &ids, n)?;
    }
    // Each layer's own spelling of the field, as `field_index` matches it.
    let mut fields = Vec::with_capacity(ids.len());
    for &id in &ids {
        let l = s.map().layer(id).ok_or("no such layer")?;
        fields.push(match name {
            Some(Some(n)) => Some(Some(numeric_field(&l.dataset, n)?)),
            Some(None) => Some(None),
            None => None,
        });
    }
    let base = match p.get("base") {
        None => None,
        Some(_) => {
            let b = f(p, "base").ok_or("base is a number of metres")?;
            if !(0.0..=1e7).contains(&b) {
                return Err("base is between 0 and 10,000,000 metres".into());
            }
            Some(b)
        }
    };
    for (id, field) in ids.into_iter().zip(fields) {
        if let Some(x) = s.map_mut().layer_mut(id).and_then(|l| l.extrusion.as_mut()) {
            if let Some(v) = field {
                x.base_field = v;
            }
            if let Some(v) = base {
                x.base = v;
            }
        }
    }
    Ok(Value::Null)
}

fn change_extrusion(s: &mut Session, p: &Value, f: impl FnOnce(&mut Extrusion)) -> CmdResult {
    let id = s.layer_id(p)?;
    let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
    let x = l.extrusion.as_mut().ok_or("turn extrusion on first (Layer Extrusion)")?;
    f(x);
    Ok(Value::Null)
}

/// Binds the primary target and literal mask, retaining names resolved by earlier planned steps.
fn mask_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let mut inputs = super::Inputs::single_layer(input, p)?;
    if let Some((name, values)) = mask_name(p)? {
        // Preserve known live validation, binding the polygon or raster found; future names are
        // bound by the planner and checked against the actual mask and target when the handler runs.
        let map = input.map();
        if map.layer_by_name(name).is_some() {
            let mask = mask_layer(map, name, values.is_some(), input.layer_id(p).ok())?;
            inputs.extend(super::Inputs::layers([(map, mask)]));
        } else {
            inputs.extend(super::Inputs::named(map, [name])?);
        }
    }
    Ok(inputs)
}

/// Parses the optional literal mask exactly as the mask handler consumes it: the layer it names,
/// and for a raster's values (#3147) the range they show the layer in.
fn mask_name(p: &Value) -> Result<Option<(&str, Option<ValueMask>)>, String> {
    match p.get("mask") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(n)) if n.trim().is_empty() => Ok(None),
        Some(Value::String(n)) => Ok(Some((n, None))),
        Some(m @ Value::Object(_)) => {
            let name = ps(m, "raster").ok_or(r#"a raster mask names its raster: {"raster": layer, "min"?, "max"?}"#)?;
            // A number, or a numeric string as forms send it; left out or null, an open end.
            let number = |k: &str, what: &str| match m.get(k) {
                None | Some(Value::Null) => Ok(None),
                Some(_) => f(m, k).map(Some).ok_or_else(|| format!("{k} is {what}")),
            };
            let inside = match m.get("inside") {
                None | Some(Value::Null) => true,
                Some(v) => super::bool_value(v).ok_or("inside is true or false")?,
            };
            let values = ValueMask {
                raster: name.to_string(),
                min: number("min", "a number, or null for an open end")?,
                max: number("max", "a number, or null for an open end")?,
                inside,
                feather: number("feather", "0 or more, in the raster's units")?.unwrap_or(0.0),
            };
            values.check()?;
            Ok(Some((name, Some(values))))
        }
        Some(_) => Err(r#"mask is a polygon layer's name, {"raster": layer, …} or null"#.into()),
    }
}

/// Validates a live polygon (or with `values`, raster) mask, including the self-mask refusal: the
/// first layer of that name and kind, past any other named so, as the renderer finds it, which
/// also passes over the layer itself for a raster mask.
fn mask_layer<'a>(map: &'a rustgis_map::Map, name: &str, values: bool, id: Option<u32>) -> Result<&'a rustgis_map::Layer, String> {
    let kind = |l: &&rustgis_map::Layer| if values { l.is_raster() } else { l.geometry_type() == GeometryType::Polygon };
    let mut named = map.layers.iter().filter(|l| l.name.eq_ignore_ascii_case(name)).filter(kind);
    let first = named.next().ok_or_else(|| format!("no {} layer '{name}'", if values { "raster" } else { "polygon" }))?;
    if Some(first.id) != id {
        return Ok(first);
    }
    match named.next() {
        Some(other) if values => Ok(other),
        _ => Err("a layer can't mask itself".into()),
    }
}

/// A tile layer's `mask` (#2530), checked as `layer.mask` checks a polygon mask: `None` when it is
/// left out, `Some(None)` for null or "" (no mask), the polygon layer's own name otherwise. A
/// raster's values don't mask a tile layer.
pub(super) fn tile_mask(map: &rustgis_map::Map, p: &Value) -> Result<Option<Option<String>>, String> {
    match p.get("mask") {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(Value::String(n)) if n.trim().is_empty() => Ok(Some(None)),
        Some(Value::String(n)) => Ok(Some(Some(mask_layer(map, n, false, None)?.name.clone()))),
        Some(_) => Err("a tile layer's mask is a polygon layer's name, or null for none".into()),
    }
}

/// The layer a tile layer's `mask` names (#2530), bound as `layer.mask` binds a polygon mask's.
pub(super) fn tile_mask_inputs(map: &rustgis_map::Map, p: &Value, inputs: &mut super::Inputs) -> Result<(), String> {
    let Some(name) = ps(p, "mask").filter(|n| !n.trim().is_empty()) else { return Ok(()) };
    if map.layer_by_name(name).is_some() {
        inputs.extend(super::Inputs::layers([(map, mask_layer(map, name, false, None)?)]));
    } else {
        inputs.extend(super::Inputs::named(map, [name])?);
    }
    Ok(())
}

/// Resolves and validates the literal mask against the actual execution map: a polygon layer's
/// name, or a raster's values, under the layer's own name.
fn mask_of(input: &impl super::InputSource, p: &Value, id: u32) -> Result<(Option<String>, Option<ValueMask>), String> {
    let context = input.input_context();
    let Some((name, values)) = mask_name(p)? else { return Ok((None, None)) };
    let name = mask_layer(context.map(), name, values.is_some(), Some(id))?.name.clone();
    Ok(match values {
        Some(values) => (None, Some(ValueMask { raster: name, ..values })),
        None => (Some(name), None),
    })
}
