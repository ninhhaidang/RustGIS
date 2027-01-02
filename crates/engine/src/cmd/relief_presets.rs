//! Shaded Relief presets (#3150): a saved set of a relief's lighting settings, applied in one click.
//! A preset holds only the light (sun, Z factor, cast shadows and their softness, sky, fill light,
//! ambient, balanced light, aerial perspective, terrain type, flat-area detail, generalisation,
//! texture shading, adapted light, coloured light, rock and rock hachures), not the colour ramp,
//! stretch or resampling: the ramp belongs to the data and the map's purpose, the light to the
//! terrain, so one preset serves many maps. Colours at fixed values (`stops`, #4002) are kept with
//! it when the relief saved has them, as they are the same on any elevation model. A few come built in ([`BUILT_IN`]); those the user saves
//! are kept with the app's preferences (`Session::relief_presets`), not the project, which holds
//! only the values applied. A preset is `raster.symbology`'s keys for a Shaded Relief, so a setting
//! a later RustGIS adds joins them without a new format; one this version doesn't know is kept, and
//! said when applied.

use serde_json::{Map, Value, json};

use super::ps;
use crate::notice_text::NoticeText;
use crate::{CmdResult, CommandSpec as C, Session};
use rustgis_map::raster::RasterRenderer;

/// The keys a preset holds, with what each is when a preset leaves it out: the defaults of a new
/// Shaded Relief, so applying a preset sets every light, whatever the layer had.
const LIGHT_DEFAULTS: &[(&str, fn() -> Value)] = &[
    ("azimuth", || json!(315.0)),
    ("altitude", || json!(45.0)),
    ("zFactor", || json!(1.0)),
    ("shadow", || json!(0.0)),
    ("shadowSoftness", || Value::Null),
    ("sky", || json!(0.0)),
    ("fill", || json!(0.0)),
    ("ambient", || Value::Null),
    ("balanced", || json!(false)),
    ("aerial", || Value::Null),
    ("terrain", || Value::Null),
    ("flats", || json!(false)),
    ("generalize", || Value::Null),
    ("texture", || Value::Null),
    ("sunColor", || Value::Null),
    ("shadowColor", || Value::Null),
    ("adapt", || Value::Null),
    ("zScaling", || Value::Null),
    ("zPower", || Value::Null),
    ("zPixelFactor", || Value::Null),
    ("tones", || Value::Null),
    ("rock", || json!(false)),
    ("rockHachures", || json!(false)),
];

/// The keys a preset holds beside [`LIGHT_DEFAULTS`], only when its relief has them (#4002): the
/// layer's own colours stay under a preset without.
const COLOR_KEYS: [&str; 2] = ["stops", "stepped"];

/// The presets that come built in: id, label, and the settings they give (the rest at
/// [`LIGHT_DEFAULTS`]). Values as first chosen; tests on real DEMs may tune them.
pub const BUILT_IN: &[(&str, &str, &str)] = &[
    ("classic", "Classic", r##"{}"##),
    (
        "alpine",
        "Alpine",
        r##"{"altitude": 30, "shadow": 0.8, "shadowSoftness": 3, "sky": 0.5, "fill": 0.15, "rock": {"from": 25, "to": 40, "color": "#B2ACA4"}}"##,
    ),
    ("plain", "Plain", r##"{"zFactor": 4, "balanced": true, "terrain": 0.5, "flats": {"amount": 0.8, "size": 6}}"##),
    ("softPrint", "Soft for print", r##"{"shadow": 0.3, "shadowSoftness": 10, "sky": 0.3, "fill": 0.2, "ambient": 0.6}"##),
    (
        "rollingHills",
        "Rolling hills (humid tropics)",
        r##"{"azimuth": 309, "altitude": 22, "zFactor": 2, "terrain": 0.35, "generalize": 60, "sky": 0.6, "fill": 0.1, "shadow": 0.3, "shadowSoftness": 8, "aerial": 0.2, "flats": {"amount": 0.4, "size": 6}, "balanced": true, "ambient": 0.45}"##,
    ),
    (
        "coastalEscarpment",
        "Coastal plain and escarpment",
        r##"{"azimuth": 309, "altitude": 22, "zFactor": 1.3, "terrain": 0.3, "generalize": 30, "sky": 0.4, "fill": 0.35, "shadow": 0.2, "shadowSoftness": 8, "flats": {"amount": 0.8, "size": 4}, "rock": {"from": 32, "to": 48, "color": "#B2ACA4"}, "balanced": true, "ambient": 0.45}"##,
    ),
];

/// Longest name a saved preset takes.
pub const MAX_NAME: usize = 40;
/// Most presets saved.
pub const MAX_SAVED: usize = 50;

pub fn commands() -> Vec<C> {
    vec![
        C::new("raster.reliefPreset", "Relief Preset", "Style › Rendering", apply).roles(&[]).effects(crate::policy::Effects::NONE)
            .when(super::raster::need_raster)
            .params(r##"{"layer"?, "preset": "a preset's name: one built in (\"classic\", today's defaults; \"alpine\", low sun, strong shadows, rock; \"plain\", high Z factor, balanced, flat-area detail; \"softPrint\", light shadows, high ambient; \"rollingHills\", for seas of convex hills in the humid tropics; \"coastalEscarpment\", for a coastal plain under a steep range) or one saved with raster.saveReliefPreset (the layer becomes a Shaded Relief lit by the preset's sun, Z factor, cast shadows, sky, fill light, ambient, balanced light, aerial perspective, terrain type, flat-area detail, generalisation, texture shading, light adapted to the landforms, coloured light, rock and rock hachures, each one the preset leaves out at its default; its band, colour ramp (a qualitative one gives a grey relief), colours at fixed values (\"stops\", unless the preset holds its own) and resampling are kept, and an existing Shaded Relief's stretch; a layer drawn otherwise takes raster.symbology's stretch for a new relief)", "settings"?: "the preset's settings as an object, used in place of the named preset's (a recorded step holds them, so a replay doesn't depend on the presets saved where it runs)"}"##),
        C::new("raster.saveReliefPreset", "Save Relief Preset", "Style › Rendering", save).roles(&[]).effects(crate::policy::Effects::NONE).param_effects(|p| {
            if ["save", "remove"].iter().any(|k| p.get(*k).is_some_and(|v| !v.is_null())) {
                crate::policy::Effects::NONE.with(crate::policy::Effect::Reserved)
            } else {
                crate::policy::Effects::NONE
            }
        })
            .view()
            .params(r##"{"layer"?, "save"?: "a name (1 to 40 characters, not a built-in preset's) to save the Shaded Relief layer's light, and its \"stops\" when it has them, under, with the app's preferences (at most 50; one saved under it already, case aside, is replaced)", "remove"?: "a saved preset's name, to remove it"}"##),
    ]
}

/// Whether two preset names are the same, case aside.
pub fn same(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// The settings of the preset `name` names, built in or saved, as `raster.reliefPreset` applies
/// them; none for a name that names no preset.
pub fn settings_of(s: &Session, name: &str) -> Option<Map<String, Value>> {
    match built_in(name) {
        Some((_, m)) => Some(m),
        None => s.relief_presets.iter().find(|(k, _)| same(k, name)).and_then(|(_, v)| v.as_object().cloned()),
    }
}

/// The built-in preset `name` names (its id or its label), with its settings.
pub fn built_in(name: &str) -> Option<(&'static str, Map<String, Value>)> {
    let (id, _, settings) = BUILT_IN.iter().find(|(id, label, _)| same(id, name) || same(label, name))?;
    match serde_json::from_str(settings) {
        Ok(Value::Object(m)) => Some((id, m)),
        _ => None,
    }
}

/// Every preset's name, the built-in ones' ids first, then those saved.
pub fn names(s: &Session) -> Vec<String> {
    BUILT_IN.iter().map(|(id, _, _)| (*id).to_string()).chain(s.relief_presets.keys().cloned()).collect()
}

/// Whether this version would use a saved preset `name` with `settings`: a name it saves, and an
/// object of settings.
pub fn usable_saved(name: &str, settings: &Value) -> bool {
    check_name(name).is_ok() && settings.is_object()
}

/// The presets saved as the preferences keep them (a JSON object of names and settings), and the
/// entries passed over, as they were: not an object of settings, a name it wouldn't save, a name
/// twice (case aside), or past [`MAX_SAVED`]. `None` for text that isn't such an object.
pub fn read_saved(text: &str) -> Option<(Map<String, Value>, Map<String, Value>)> {
    let Ok(Value::Object(entries)) = serde_json::from_str::<Value>(text) else { return None };
    let (mut kept, mut passed) = (Map::new(), Map::new());
    for (name, settings) in entries {
        if usable_saved(&name, &settings) && !kept.keys().any(|k| same(k, &name)) && kept.len() < MAX_SAVED {
            kept.insert(name, settings);
        } else {
            passed.insert(name, settings);
        }
    }
    Some((kept, passed))
}

/// The settings of a saved preset this version doesn't apply (a newer RustGIS saved them), top
/// level or within `flats`, `rock` and `rockHachures` (`"flats.mode"`): keys it doesn't know, and
/// keys it knows holding a value of a kind it can't read (`"balanced": "auto"`, `"rock": {"from":
/// "30deg"}`).
fn foreign_keys(settings: Option<&Value>) -> Vec<String> {
    let Some(m) = settings.and_then(Value::as_object) else { return Vec::new() };
    m.iter()
        .flat_map(|(k, v)| match (object_defaults(k), v) {
            (Some(d), Value::Object(inner)) => inner
                .iter()
                .filter(|(ik, iv)| match d.iter().find(|(dk, _)| dk == ik) {
                    // The tones' defaults are null, and a tone is an opaque #RRGGBB: anything else is a
                    // value this version can't read, as `raster.symbology` would refuse it.
                    Some(_) if k == "tones" => {
                        !iv.is_null() && super::raster::relief_tones(&json!({"tones": {ik.as_str(): iv}}), None).is_err()
                    }
                    // A known key holding a value of another kind than its default's (a number,
                    // or a colour's text) is one this version can't read either.
                    // `from` follows the rock when null, and is a number otherwise.
                    Some(_) if k == "rockHachures" && ik.as_str() == "from" => !iv.is_null() && !iv.is_number(),
                    Some((_, dv)) => !iv.is_null() && (dv.is_number() != iv.is_number() || dv.is_string() != iv.is_string()),
                    None => true,
                })
                .map(|(ik, _)| format!("{k}.{ik}"))
                .collect(),
            _ if COLOR_KEYS.contains(&k.as_str()) && super::raster::color_stops(settings.unwrap_or(&Value::Null), None).is_ok() => {
                Vec::new()
            }
            _ if !LIGHT_DEFAULTS.iter().any(|(d, _)| d == k) || unreadable_value(k, v) => vec![k.clone()],
            _ => Vec::new(),
        })
        .collect()
}

/// Whether a known setting `key` holds a value of a kind this version can't apply: a number
/// setting that isn't a finite number (or one in text), `balanced` that isn't true or false, or
/// `flats`, `rock` or `rockHachures` that isn't an object or false. Null is each one's default.
fn unreadable_value(key: &str, v: &Value) -> bool {
    if v.is_null() {
        return false;
    }
    if NUMBERS.contains(&key) {
        return !(v.is_number() || v.as_str().is_some_and(|t| t.trim().parse::<f64>().is_ok_and(f64::is_finite)));
    }
    match key {
        "balanced" => !v.is_boolean(),
        _ if object_defaults(key).is_some() => !(v.is_object() || *v == Value::Bool(false)),
        _ => false,
    }
}

/// The entries passed over that this version could use and a restart would read into a slot: past
/// [`MAX_SAVED`], not a second spelling of a preset kept (that one never takes a slot of its own).
fn usable_unread(unread: &Map<String, Value>, kept: &Map<String, Value>) -> usize {
    unread.iter().filter(|(name, settings)| usable_saved(name, settings) && !kept.keys().any(|k| same(k, name))).count()
}

/// What the preferences keep of the presets: those passed over as they were, then those saved,
/// as a JSON object.
pub fn to_saved(s: &Session) -> String {
    let mut all = s.relief_presets_unread.clone();
    all.extend(s.relief_presets.clone());
    Value::Object(all).to_string()
}

/// A name a preset can be saved under: 1 to [`MAX_NAME`] characters without control characters or
/// spaces at its ends, and not a built-in preset's id or label.
fn check_name(name: &str) -> Result<(), String> {
    if name.trim().is_empty() || name.trim() != name || name.chars().count() > MAX_NAME || name.chars().any(char::is_control) {
        return Err(format!("a relief preset's name is 1 to {MAX_NAME} characters, without control characters"));
    }
    if built_in(name).is_some() {
        return Err(format!("\"{name}\" is a built-in relief preset: choose another name"));
    }
    Ok(())
}

/// The keys of [`LIGHT_DEFAULTS`] that are numbers.
const NUMBERS: &[&str] = &[
    "azimuth",
    "altitude",
    "zFactor",
    "shadow",
    "shadowSoftness",
    "sky",
    "fill",
    "ambient",
    "aerial",
    "terrain",
    "generalize",
    "texture",
    "adapt",
    "zPower",
    "zPixelFactor",
];

/// The lights `raster.symbology` clamps into a range, with it: a preset outside it is refused.
pub(crate) const CLAMPED: &[(&str, f64, f64)] = &[
    ("altitude", 0.0, 90.0),
    ("zFactor", 0.001, 1000.0),
    ("shadow", 0.0, 1.0),
    ("sky", 0.0, 1.0),
    ("fill", 0.0, 1.0),
    ("ambient", 0.0, 1.0),
];

/// The keys an object setting of a preset holds: `flats`, `tones`, `rock` and `rockHachures`, with
/// their defaults.
fn object_defaults(key: &str) -> Option<Vec<(&'static str, Value)>> {
    match key {
        "flats" => {
            let d = rustgis_map::raster::Flats::DEFAULT;
            Some(vec![("amount", json!(d.amount)), ("size", json!(d.size))])
        }
        // A tone left out or null is its default colour, so there is nothing to fill in.
        "tones" => Some(vec![("shadow", Value::Null), ("flat", Value::Null), ("highlight", Value::Null)]),
        "rockHachures" => {
            let d = rustgis_map::raster::RockHachures::DEFAULT;
            // `from` is null by default: it follows the rock.
            Some(vec![
                ("from", Value::Null),
                ("spacing", json!(d.spacing)),
                ("length", json!(d.length)),
                ("width", json!(d.width)),
                ("color", json!(d.color.hex())),
            ])
        }
        "rock" => {
            let d = rustgis_map::raster::Rock::DEFAULT;
            Some(vec![("from", json!(d.from)), ("to", json!(d.to)), ("color", json!(d.color.hex()))])
        }
        _ => None,
    }
}

/// `raster.reliefPreset`: draws the layer as a Shaded Relief lit by a preset, its band and colour
/// ramp kept (a qualitative ramp, which can't colour heights, gives a grey relief), and an existing
/// relief's stretch; a layer drawn otherwise takes `raster.symbology`'s stretch for a new relief.
/// Every light the preset leaves out or sets to null is at its default, an object's keys too. A
/// setting this version doesn't know is left out, and said; the preset itself is unchanged.
fn apply(s: &mut Session, p: &Value) -> CmdResult {
    let name = ps(p, "preset").ok_or("preset is required: a built-in preset's name, or one saved")?;
    let given = match p.get("settings") {
        None | Some(Value::Null) => None,
        Some(Value::Object(m)) => Some(m.clone()),
        Some(_) => return Err("settings must be an object of a preset's settings".into()),
    };
    let label = built_in(name)
        .map(|(id, _)| id.to_string())
        .or_else(|| s.relief_presets.keys().find(|k| same(k, name)).cloned())
        .unwrap_or_else(|| name.to_string());
    let settings = match given {
        Some(m) => m,
        None => settings_of(s, name).ok_or_else(|| match s.relief_presets.keys().find(|k| same(k, name)) {
            Some(key) => format!("the relief preset \"{key}\" holds no settings"),
            None => match s.relief_presets_unread.keys().find(|k| same(k, name)) {
                // Saved, but by a newer RustGIS or past what this version reads: said as such.
                Some(held) => format!(
                    "the relief preset \"{held}\" is saved, but this version can't use it (a newer RustGIS may have saved it, or it is past the limit of {MAX_SAVED})"
                ),
                None => format!("no relief preset \"{name}\": the built-in ones are {}", builtin_ids()),
            },
        })?,
    };
    let id = s.layer_id(p)?;
    let (renderer, stretch) = match s.map().layer(id).and_then(|l| l.raster.as_ref()) {
        Some(r) => (Some(r.style.renderer.clone()), Some(r.style.stretch)),
        None => (None, None),
    };
    let mut params = Map::new();
    params.insert("layer".into(), json!(id));
    params.insert("type".into(), json!("shadedRelief"));
    // The band and the layer's own colour ramp stay: a preset is the light alone. The ramp is set
    // back as the layer holds it after `symbology` (which would look a custom ramp up by name, and
    // find another or none if the catalogue changed). A qualitative ramp (a Unique Values layer's)
    // or none (RGB, a colour table) gives a grey relief.
    let was_relief = matches!(renderer, Some(RasterRenderer::ShadedRelief { .. }));
    // The layer's own tones, which a preset without tones takes (#3997): said when it does.
    let had_tones = matches!(renderer, Some(RasterRenderer::ShadedRelief { tones: Some(_), .. }));
    let own = renderer.as_ref().and_then(RasterRenderer::ramp);
    let ramp = own.clone().filter(|r| !r.is_qualitative());
    if let Some(b) = renderer.as_ref().and_then(|r| r.bands().first().copied()) {
        params.insert("band".into(), json!(b + 1));
    }
    // The preset's colours at fixed values, or else the layer's own (#4002).
    let own_stops = renderer.as_ref().and_then(RasterRenderer::stops).cloned();
    let given =
        super::raster::color_stops(&Value::Object(settings.clone()), None).map_err(|e| format!("relief preset \"{label}\": {e}"))?;
    let stops_replaced = given.is_some() && own_stops.is_some() && given != own_stops;
    let stops = given.or(own_stops);
    match &stops {
        Some(stops) => {
            params.insert("stops".into(), super::raster::stops_json(stops));
            params.insert("stepped".into(), json!(stops.stepped()));
        }
        None => {
            params.insert("grey".into(), json!(true));
        }
    }
    // A qualitative ramp left for grey is said, and named in the answer.
    let greyed = own
        .as_ref()
        .filter(|r| r.is_qualitative() && stops.is_none())
        .map(|r| format!("the qualitative colour ramp \"{}\" can't colour heights, so the relief is grey", r.name()));
    let mut unknown: Vec<String> = Vec::new();
    for (key, default) in LIGHT_DEFAULTS {
        let value = settings.get(*key).filter(|v| !v.is_null()).cloned().unwrap_or_else(default);
        // A light `raster.symbology` reads as a number that isn't one would leave the layer's own
        // value, so the same preset would light layers differently: refused by name.
        // "NaN" and "inf" parse, but `raster.symbology` drops what isn't finite: refused too.
        let number = |v: &Value| v.is_number() || v.as_str().is_some_and(|t| t.trim().parse::<f64>().is_ok_and(f64::is_finite));
        if NUMBERS.contains(key) && !value.is_null() && !number(&value) {
            return Err(format!("relief preset \"{label}\": \"{key}\" must be a number, or null for its default"));
        }
        // Lights `raster.symbology` would clamp without a word are refused by name outside their
        // range, as the others (aerial, texture, …) are, so the light applied is the one named.
        if let Some((lo, hi)) = CLAMPED.iter().find(|(k, ..)| k == key).map(|(_, lo, hi)| (*lo, *hi)) {
            let v = value.as_f64().or_else(|| value.as_str().and_then(|t| t.trim().parse::<f64>().ok()));
            if v.is_some_and(|v| !(lo..=hi).contains(&v)) {
                return Err(format!("relief preset \"{label}\": \"{key}\" must be from {lo} to {hi}, or null for its default"));
            }
        }
        if *key == "balanced" && !value.is_null() && !value.is_boolean() {
            return Err(format!("relief preset \"{label}\": \"balanced\" must be true or false, or null for its default"));
        }
        // An object's keys left out or null go to their defaults too, not to the layer's.
        let value = match (value, object_defaults(key)) {
            (Value::Object(mut given), Some(defaults)) => {
                // Rock's angles `raster.symbology` would clamp without a word: refused by name, as
                // the lights above are.
                if *key == "rock" {
                    for k in ["from", "to"] {
                        if given.get(k).and_then(Value::as_f64).is_some_and(|a| !(0.0..=90.0).contains(&a)) {
                            return Err(format!(
                                "relief preset \"{label}\": \"rock.{k}\" must be from 0 to 90 degrees, or null for its default"
                            ));
                        }
                    }
                }
                unknown.extend(given.keys().filter(|k| !defaults.iter().any(|(d, _)| d == k)).map(|k| format!("{key}.{k}")));
                given.retain(|k, _| defaults.iter().any(|(d, _)| d == k));
                for (k, d) in defaults {
                    if given.get(k).is_none_or(Value::is_null) {
                        given.insert(k.to_string(), d);
                    }
                }
                Value::Object(given)
            }
            (value, _) => value,
        };
        params.insert((*key).to_string(), value);
    }
    let known = |k: &str| LIGHT_DEFAULTS.iter().any(|(d, _)| *d == k) || COLOR_KEYS.contains(&k);
    unknown.splice(0..0, settings.keys().filter(|k| !known(k)).cloned());
    // A layer's own ramp stays (a preset is the light alone), and tones colour a relief that has
    // none: they are left out, and said, so the layer isn't left with both (#3997).
    let tones_left_out = (ramp.is_some() || stops.is_some()) && params.get("tones").is_some_and(|v| !v.is_null());
    if tones_left_out {
        params.insert("tones".into(), Value::Null);
    }
    // A preset's light color or stops take the tones too, which `raster.symbology` says itself.
    let light_color = ["sunColor", "shadowColor"].iter().any(|k| params.get(*k).is_some_and(|v| !v.is_null()));
    let colored = light_color || stops.is_some();
    super::raster::symbology(s, &Value::Object(params))?;
    if let Some(rl) = s.map_mut().layer_mut(id).and_then(|l| l.raster.as_mut()) {
        if let RasterRenderer::ShadedRelief { ramp: kept, .. } = &mut rl.style.renderer {
            // Under stops, a relief's own ramp waits whatever it is.
            *kept = if stops.is_some() && was_relief { own } else { ramp.clone() };
        }
        if let Some(stretch) = stretch.filter(|_| was_relief) {
            rl.style.stretch = stretch;
        }
    }
    if stops_replaced {
        s.notify_loss(
            rustgis_data::loss::LossCode::DroppedColorStops,
            NoticeText::format(
                "relief preset \"{label}\": the layer's colors at fixed values were replaced by the preset's",
                [("label", label.to_string().into())],
            ),
        );
    }
    // The light applied lacks them: a loss, with its code, though the preset keeps them.
    if !unknown.is_empty() {
        s.notify_loss(
            rustgis_data::loss::LossCode::DroppedPresetSetting,
            format!(
                "relief preset \"{label}\": settings this version doesn't apply from a preset were left out: {} (the preset keeps them)",
                unknown.join(", ")
            )
            .into(),
        );
    }
    let has_tones = s
        .map()
        .layer(id)
        .and_then(|l| l.raster.as_ref())
        .is_some_and(|rl| matches!(rl.style.renderer, RasterRenderer::ShadedRelief { tones: Some(_), .. }));
    if had_tones && !has_tones && !colored {
        s.notify_loss(
            rustgis_data::loss::LossCode::DroppedReliefColor,
            format!("relief preset \"{label}\": the layer's tones were removed, as the preset holds none").into(),
        );
    }
    if tones_left_out {
        s.notify_loss(
            rustgis_data::loss::LossCode::DroppedReliefColor,
            NoticeText::format(
                match stops {
                    Some(_) => "relief preset \"{label}\": its tones were left out, as the layer has color stops that color the relief",
                    None => "relief preset \"{label}\": its tones were left out, as the layer has a color ramp that colors the relief",
                },
                [("label", label.to_string().into())],
            ),
        );
    }
    if let Some(said) = &greyed {
        s.notify(said.clone(), false);
    }
    Ok(json!({"preset": label, "warnings": greyed.into_iter().collect::<Vec<_>>()}))
}

/// The keys a preset holds ([`LIGHT_DEFAULTS`]).
pub fn light_keys() -> impl Iterator<Item = &'static str> {
    LIGHT_DEFAULTS.iter().map(|(k, _)| *k)
}

/// The built-in presets' ids, for a message.
fn builtin_ids() -> String {
    BUILT_IN.iter().map(|(id, _, _)| *id).collect::<Vec<_>>().join(", ")
}

/// The light of a Shaded Relief as a preset: every key of [`LIGHT_DEFAULTS`] (the test
/// `relief_presets_keep_the_layer_and_say_what_they_leave_out` checks that the two lists agree).
pub fn preset_of(renderer: &RasterRenderer) -> Option<Map<String, Value>> {
    let RasterRenderer::ShadedRelief {
        azimuth,
        altitude,
        z_factor,
        shadow,
        sky,
        fill,
        rock,
        ambient,
        balanced,
        shadow_softness,
        aerial,
        terrain_type,
        flats,
        generalize,
        texture,
        sun_color,
        shadow_color,
        adapt,
        z_adjust,
        tones,
        rock_hachures,
        stops,
        // Every field named, so one a later change adds isn't left out of presets unnoticed. The
        // band and ramp belong to the data, not the light.
        band: _,
        ramp: _,
    } = renderer
    else {
        return None;
    };
    let mut m = Map::new();
    m.insert("azimuth".into(), json!(azimuth));
    m.insert("altitude".into(), json!(altitude));
    m.insert("zFactor".into(), json!(z_factor));
    m.insert("shadow".into(), json!(shadow));
    m.insert("shadowSoftness".into(), json!(shadow_softness));
    m.insert("sky".into(), json!(sky));
    m.insert("fill".into(), json!(fill));
    m.insert("ambient".into(), json!(ambient));
    m.insert("balanced".into(), json!(balanced));
    m.insert("aerial".into(), json!(aerial));
    m.insert("terrain".into(), json!(terrain_type));
    m.insert("flats".into(), flats.map_or(json!(false), |f| json!({"amount": f.amount, "size": f.size})));
    m.insert("generalize".into(), json!(generalize));
    m.insert("texture".into(), json!(texture));
    m.insert("sunColor".into(), sun_color.map_or(Value::Null, |c| json!(c.hex())));
    m.insert("shadowColor".into(), shadow_color.map_or(Value::Null, |c| json!(c.hex())));
    m.insert("adapt".into(), json!(adapt));
    m.insert("zScaling".into(), z_adjust.map_or(Value::Null, |_| json!("adjusted")));
    m.insert("zPower".into(), z_adjust.map_or(Value::Null, |z| json!(z.power)));
    m.insert("zPixelFactor".into(), z_adjust.map_or(Value::Null, |z| json!(z.factor)));
    m.insert(
        "tones".into(),
        tones.map_or(Value::Null, |t| {
            let hex = |c: Option<rustgis_map::Rgba>| c.map_or(Value::Null, |c| json!(c.hex()));
            json!({"shadow": hex(t.shadow), "flat": hex(t.flat), "highlight": hex(t.highlight)})
        }),
    );
    m.insert(
        "rockHachures".into(),
        rock_hachures.map_or(
            json!(false),
            |h| json!({"from": h.from, "spacing": h.spacing, "length": h.length, "width": h.width, "color": h.color.hex()}),
        ),
    );
    m.insert("rock".into(), rock.map_or(json!(false), |r| json!({"from": r.from, "to": r.to, "color": r.color.hex()})));
    if let Some(stops) = stops {
        m.insert("stops".into(), super::raster::stops_json(stops));
        m.insert("stepped".into(), json!(stops.stepped()));
    }
    Some(m)
}

/// `raster.saveReliefPreset`: saves the Shaded Relief layer's light as a preset, or removes a saved
/// one; a removal first. Kept with the app's preferences, not the project, so it leaves no Undo
/// step. Answers every preset's name.
fn save(s: &mut Session, p: &Value) -> CmdResult {
    let text = |key: &str| match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(v)) => Ok(Some(v.trim().to_string())),
        Some(_) => Err(format!("{key} must be a relief preset's name, as text")),
    };
    let (remove, name) = (text("remove")?, text("save")?);
    if remove.is_none() && name.is_none() {
        return Err("save (a name) or remove (a saved preset's name) is required".into());
    }
    // Both changed here and set together at the end, so a refusal leaves them as they were.
    let (mut saved, mut unread) = (s.relief_presets.clone(), s.relief_presets_unread.clone());
    let mut warnings = Vec::new();
    // Said once the call has done all it was asked: a save refused after it removes nothing.
    let mut removed_with: Option<String> = None;
    if let Some(gone) = &remove {
        if built_in(gone).is_some() {
            return Err(format!("\"{gone}\" is a built-in relief preset, which can't be removed"));
        }
        let key = saved.keys().find(|k| same(k, gone)).cloned().ok_or_else(|| match unread.keys().find(|k| same(k, gone)) {
            Some(held) => format!(
                "\"{held}\" is a saved relief preset this version can't use (a newer RustGIS may have saved it), so it is kept as it is and can't be removed here"
            ),
            None => format!("no relief preset is saved as \"{gone}\""),
        })?;
        // Removed as asked; settings this version doesn't apply go with it, which is said.
        let foreign = foreign_keys(saved.get(&key));
        if !foreign.is_empty() {
            let said = format!(
                "the relief preset \"{key}\" is removed with settings this version doesn't apply: {} (a newer RustGIS saved them)",
                foreign.join(", ")
            );
            removed_with = Some(said.clone());
            warnings.push(said);
        }
        saved.remove(&key);
        // What a restart would read now, read now: a second entry under the name, or one passed
        // over at the limit, takes the room, so it can be applied and removed in turn.
        for (name, settings) in std::mem::take(&mut unread) {
            if usable_saved(&name, &settings) && !saved.keys().any(|k| same(k, &name)) && saved.len() < MAX_SAVED {
                saved.insert(name, settings);
            } else {
                unread.insert(name, settings);
            }
        }
    }
    if let Some(name) = name {
        check_name(&name)?;
        let id = s.layer_id(p)?;
        let l = s.map().layer(id).ok_or("no such layer")?;
        let light = l
            .raster
            .as_ref()
            .and_then(|r| preset_of(&r.style.renderer))
            .ok_or_else(|| format!("{} isn't drawn as a Shaded Relief: a preset is a relief's light", l.name))?;
        // An entry this version passes over keeps its name: replacing it would lose what a newer
        // RustGIS saved there.
        // Only where no kept preset holds the name: saving over one's own preset replaces it, and
        // the entry passed over stays as it was either way.
        if !saved.keys().any(|k| same(k, &name))
            && let Some(held) = unread.keys().find(|k| same(k, &name))
        {
            return Err(format!(
                "\"{held}\" is the name of a saved relief preset this version can't use (a newer RustGIS may have saved it): it is kept as it is, so pick another name"
            ));
        }
        // A preset replaced keeps the name it was saved under, case and all: which of two names
        // differing only in case is read at the next start goes by that spelling, so the light
        // saved now is the one read back.
        let mut name = name;
        match saved.keys().find(|k| same(k, &name)).cloned() {
            Some(old) => {
                // A preset holding settings this version doesn't apply (a newer RustGIS saved
                // them) isn't saved over: they would be lost from the preferences.
                let foreign = foreign_keys(saved.get(&old));
                if !foreign.is_empty() {
                    return Err(format!(
                        "the relief preset \"{old}\" holds settings this version can't keep ({}; a newer RustGIS saved them): it is kept as it is, so save under another name",
                        foreign.join(", ")
                    ));
                }
                saved.remove(&old);
                let said = if old == name {
                    format!("the relief preset saved as \"{old}\" is replaced")
                } else {
                    format!("the relief preset saved as \"{old}\" is replaced, and keeps that name")
                };
                name = old;
                // Said where it happens too: the Save button keeps no answer.
                s.notify(said.clone(), false);
                warnings.push(said);
            }
            // Presets passed over at the limit count too: the preferences never hold more usable
            // ones than are read back, and none is dropped to make room.
            None if saved.len() + usable_unread(&unread, &saved) >= MAX_SAVED => {
                return Err(format!(
                    "at most {MAX_SAVED} relief presets are saved (with those this version passed over): remove one first"
                ));
            }
            None => {}
        }
        saved.insert(name, Value::Object(light));
    }
    (s.relief_presets, s.relief_presets_unread) = (saved, unread);
    if let Some(said) = removed_with {
        s.notify_loss(rustgis_data::loss::LossCode::DroppedPresetSetting, said.into());
    }
    Ok(json!({"presets": names(s), "warnings": warnings}))
}
