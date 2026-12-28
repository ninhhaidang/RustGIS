//! The map's search box: one query matched against a coordinate (a latitude and longitude, or a
//! UTM or MGRS grid reference), the map's layers, its
//! bookmarks and the values in its layers' attribute tables. Places (geocoding) are the UI's,
//! asked for on Enter: the public servers don't allow searching as one types.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use rustgis_data::ValueRef;
use rustgis_geom::{Coord, Extent, GridError};
use serde_json::{Value, json};

use super::{f, ps};
use crate::{CmdResult, CommandSpec as C, Session};

pub fn commands() -> Vec<C> {
    vec![
        // Not a view command: going to a feature selects it.
        C::new("map.search", "Search", "Map", search_cmd).inputs(search_inputs).roles(&[]).effects(crate::policy::Effects::NONE).params(
            r#"{"query": "a latitude and longitude (40.7, -74.0; 40°42'N 74°0'W), a UTM position (33U 412345 5523456; 33 north 412345 5523456) or an MGRS reference (33UVP1234523456; 33U VP 12345 23456), north of 84° N or south of 80° S UPS (north 2077146 1562481) or polar MGRS (Z AC 77146 62481; ZAC7714662481), an easting and northing with their system as the map's right-click menu copies them (2600000 mE 1200000 mN EPSG:2056; answers positionError when that names no place), a layer, a bookmark or a value in a layer's table. Polar text that may be a name or a code (BAG123456) lists table hits first and answers coordinateMayBeText", "limit"?: 1–50, "go"?: true (the first hit) | index}"#,
        ),
    ]
}

/// The fewest characters a query needs to search attribute values.
pub const MIN_FEATURE_QUERY: usize = 2;
/// Most matches listed for one layer's values.
const PER_LAYER: usize = 5;
/// Most rows of a layer whose values are searched; a larger layer's later rows aren't. The
/// search box searches as one types, on the frame, so this stays small enough to be quick.
const MAX_ROWS: usize = 50_000;
/// The most hits `map.search` lists unless told otherwise; the search box lists as many, so an
/// index it picks is one the command finds.
pub const LIMIT: usize = 30;
/// Most characters of a query, and of a value shown.
pub(crate) const MAX_CHARS: usize = 200;

/// Identifies a tile layer across stack reordering without relying on catalog metadata. It uses
/// temporal source metadata rather than the current URL, which changes with the time slider.
#[derive(Clone, Debug, PartialEq)]
pub struct TileIdentity {
    name: String,
    kind: rustgis_map::tiles::TileKind,
    /// Static URL, present only for non-dated sources.
    url: Option<String>,
    time_url: Option<String>,
    /// Digest of the per-date addresses, which stay put while the time slider moves. A dated cube
    /// lists thousands of them, too many to keep a copy of (so a digest, compared within a
    /// session, the only place an identity is used).
    dated_sources: u64,
    overlay: bool,
    bounds: Option<[f64; 4]>,
    layers: Vec<String>,
    style_layers: String,
}

impl TileIdentity {
    fn of(tile: &rustgis_map::tiles::TileLayer) -> Self {
        Self {
            name: tile.name.clone(),
            kind: tile.kind,
            url: (tile.time_url.is_none() && tile.time_urls.is_empty()).then(|| tile.url.clone()),
            time_url: tile.time_url.clone(),
            dated_sources: digest(&tile.time_urls, &tile.time_public),
            overlay: tile.overlay,
            bounds: tile.bounds,
            layers: tile.layers.clone(),
            style_layers: tile.style_layers.clone(),
        }
    }

    pub(crate) fn matches(&self, tile: &rustgis_map::tiles::TileLayer) -> bool {
        self.name == tile.name
            && self.kind == tile.kind
            && self.url.as_ref().is_none_or(|url| url == &tile.url)
            && self.time_url == tile.time_url
            && self.dated_sources == digest(&tile.time_urls, &tile.time_public)
            && self.overlay == tile.overlay
            && self.bounds == tile.bounds
            && self.layers == tile.layers
            && self.style_layers == tile.style_layers
    }
}

/// Digest of a layer's per-date addresses and dates, which stand in for the list itself: two
/// dated layers that share a name are told apart by their sources, not just by having some.
fn digest(time_urls: &[(f64, String)], public: &[f64]) -> u64 {
    let mut h = DefaultHasher::new();
    time_urls.len().hash(&mut h);
    for (date, url) in time_urls {
        date.to_bits().hash(&mut h);
        url.hash(&mut h);
        rustgis_map::TileLayer::is_public_date(public, *date).hash(&mut h);
    }
    h.finish()
}

/// What a search found.
#[derive(Clone, Debug, PartialEq)]
pub enum Hit {
    /// A point typed as a latitude and longitude, a UTM position or an MGRS reference (the centre
    /// of the square it names).
    Coordinate { lon: f64, lat: f64 },
    /// A layer whose name matches.
    Layer { id: u32, name: String },
    /// A web tile layer whose name matches; `index` is the stack position it held when the search
    /// ran, which tells alike layers apart when a hit is picked.
    Tile { index: usize, identity: TileIdentity, name: String, overlay: bool },
    /// A bookmark whose name matches.
    Bookmark { name: String },
    /// A feature with a matching value.
    /// `name` is the feature's name, when the layer has a name field and it isn't the one matched.
    Feature { layer: u32, layer_name: String, row: usize, field: String, value: String, name: Option<String> },
}

impl Hit {
    /// The hit as `map.search` returns it.
    pub fn to_json(&self) -> Value {
        match self {
            Hit::Coordinate { lon, lat } => json!({"kind": "coordinate", "lon": lon, "lat": lat, "label": format_lat_lon(*lat, *lon)}),
            Hit::Layer { id, name } => json!({"kind": "layer", "layer": id, "label": name}),
            Hit::Tile { index, name, overlay, .. } => json!({"kind": "tile", "index": index, "label": name, "overlay": overlay}),
            Hit::Bookmark { name } => json!({"kind": "bookmark", "label": name}),
            Hit::Feature { layer, layer_name, row, field, value, name } => {
                json!({"kind": "feature", "layer": layer, "layerName": layer_name, "row": row, "field": field, "label": value, "name": name})
            }
        }
    }
}

/// The results of a search, and the layers whose values were searched only in part.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Results {
    pub hits: Vec<Hit>,
    pub partial: Vec<u32>,
    /// Why the query, written as a UTM position or an MGRS reference, names no place (a band
    /// that doesn't hold its northing, square letters the zone doesn't use, `S` that may mean
    /// south); `None` when it isn't written as one, or reads.
    pub grid_error: Option<GridError>,
    /// Why the query, written as an easting and a northing with their system (as the map's
    /// right-click menu copies them), names no place: a unit the system doesn't count in, a
    /// system of the Earth on another body's map, a place outside the system. `None` when it isn't
    /// written so, or reads.
    pub position_error: Option<String>,
    /// Whether the coordinate among the hits was read from text that may as well be a name or a
    /// code: a polar (UPS) reference, which starts with a letter (`BAG123456`), unless it is
    /// plainly a place ([`plainly_polar_place`]). The search box still
    /// offers to look the text up as a place.
    pub coordinate_may_be_text: bool,
}

/// Searches the active map for `query`: a coordinate first, then layers, bookmarks and features; a
/// polar reference that may be a name or a code comes after them (see [`Results`]).
pub fn search(s: &Session, query: &str, limit: usize) -> Results {
    search_map(s.map(), query, limit)
}

/// Builds bounded hits without selecting one or opening tile metadata.
fn search_map(map: &rustgis_map::Map, query: &str, limit: usize) -> Results {
    let q: String = query.trim().chars().take(MAX_CHARS).collect();
    let mut out = Results::default();
    if q.is_empty() {
        return out;
    }
    // A query that is plainly a coordinate (a decimal point, a degree mark, a hemisphere, a UTM
    // zone and band) isn't looked for in the tables; two whole numbers (an id, years, a range)
    // may be either, and so may a bare 100 km MGRS square, which names Sentinel-2's tiles (33UVP);
    // an MGRS reference with digits is plainly a coordinate. UTM and MGRS are the Earth's grids,
    // so on another body's map they name no place. Polar (UPS) references and positions start
    // with a letter, as names and codes do (`BAG123456`, `A ST 12`): read_grid_reference reads
    // them only as references are written ([`polar_form`]). Unless plainly a
    // place ([`plainly_polar_place`]), the tables are still searched and the
    // place comes after their hits, so a feature named so is found first.
    let mut plainly_coordinate = false;
    let mut polar_place = None;
    // Read once: it may name a system whose conversion is made then, and the search box asks as
    // you type.
    let lat_lon = parse_lat_lon(&q);
    let in_system = if lat_lon.is_none() { super::navigate::read_system_position(map, &q) } else { None };
    if let Some(c) = lat_lon {
        out.hits.push(Hit::Coordinate { lon: c.x, lat: c.y });
        plainly_coordinate = q.chars().any(|c| matches!(c, '.' | '°' | 'º' | '\'' | '′' | '"' | '″') || c.is_alphabetic());
    } else if let Some(Ok(c)) = in_system {
        // An easting and a northing in a named system, as the map's right-click menu copies them
        // (`2600000 mE  1200000 mN  EPSG:2056`). Plainly one when the system is a code; a name
        // (`12 34 robinson`) may be a feature's too, so the tables are searched as well.
        out.hits.push(Hit::Coordinate { lon: c.x, lat: c.y });
        plainly_coordinate = q.contains(':');
    } else if let Some(Err(e)) = in_system {
        out.position_error = Some(e);
    } else if map.body().is_earth() {
        match read_grid_reference(&q) {
            Ok(c) if letter_led(&q) && !plainly_polar_place(&q) => polar_place = Some(c),
            Ok(c) => {
                out.hits.push(Hit::Coordinate { lon: c.x, lat: c.y });
                plainly_coordinate = rustgis_geom::parse_mgrs(&q).map_or(true, |m| m.digits > 0);
            }
            Err(GridError::Syntax) => {}
            Err(e) => out.grid_error = Some(e),
        }
    }
    let needle = q.to_lowercase();
    for l in &map.layers {
        if contains_ci(&l.name, &needle) {
            out.hits.push(Hit::Layer { id: l.id, name: l.name.clone() });
        }
    }
    for (index, t) in map.tiles.iter().enumerate() {
        if contains_ci(&t.name, &needle) {
            out.hits.push(Hit::Tile { index, identity: TileIdentity::of(t), name: t.name.clone(), overlay: t.overlay });
        }
    }
    for b in &map.bookmarks {
        if contains_ci(&b.name, &needle) {
            out.hits.push(Hit::Bookmark { name: b.name.clone() });
        }
    }
    if q.chars().count() >= MIN_FEATURE_QUERY && !plainly_coordinate {
        let number = q.parse::<f64>().ok().filter(|n| n.is_finite());
        for l in map.layers.iter().filter(|l| !l.is_raster() && !l.graphics) {
            // A field called name (or the like) ranks ahead of the others when they match as well.
            let name_fi = name_field(&l.dataset.fields);
            // The best few: an exact value, then one that starts with the query, then the rest;
            // each feature by its best-matching field.
            let mut best: Vec<(u8, u8, usize, usize)> = Vec::new();
            for (row, feat) in l.dataset.features.rows().enumerate().take(MAX_ROWS) {
                let mut mine: Option<(u8, u8, usize, usize)> = None;
                for (fi, v) in feat.values().enumerate() {
                    let rank = match v {
                        ValueRef::Text(t) => rank_text(t, &needle),
                        ValueRef::Int(i) => number.filter(|n| *n == i as f64).map(|_| 0),
                        ValueRef::Float(x) => number.filter(|n| *n == x).map(|_| 0),
                        _ => None,
                    };
                    if let Some(rank) = rank {
                        let key = (rank, u8::from(Some(fi) != name_fi), row, fi);
                        if mine.is_none_or(|m| key < m) {
                            mine = Some(key);
                        }
                    }
                }
                best.extend(mine);
                if best.len() >= PER_LAYER * 8 {
                    best.sort();
                    best.truncate(PER_LAYER);
                    if best.iter().all(|b| b.0 == 0 && b.1 == 0) {
                        break;
                    }
                }
            }
            best.sort();
            best.truncate(PER_LAYER);
            if l.dataset.features.len() > MAX_ROWS {
                out.partial.push(l.id);
            }
            for (_, _, row, fi) in best {
                let Some(feat) = l.dataset.features.row(row) else { continue };
                let Some(v) = feat.values().nth(fi) else { continue };
                let field = l.dataset.fields.get(fi).map(|f| f.display().to_string()).unwrap_or_default();
                let value: String = v.to_string().chars().take(MAX_CHARS).collect();
                let name = name_fi
                    .filter(|n| *n != fi)
                    .and_then(|n| feat.values().nth(n))
                    .filter(|v| !matches!(v, ValueRef::Null))
                    .map(|v| v.to_string().chars().take(MAX_CHARS).collect());
                out.hits.push(Hit::Feature { layer: l.id, layer_name: l.name.clone(), row, field, value, name });
            }
        }
    }
    let limit = limit.max(1);
    // After every other hit, and only when they leave room, so no feature named like the
    // reference is pushed out and `go` with any index still reaches the same feature.
    if let Some(c) = polar_place.filter(|_| out.hits.len() < limit) {
        out.hits.push(Hit::Coordinate { lon: c.x, lat: c.y });
        out.coordinate_may_be_text = true;
    }
    out.hits.truncate(limit);
    out
}

/// The field that names a layer's features: `name`, or one starting with it (`NAME_EN`,
/// `name_long`), or a title or label.
fn name_field(fields: &[rustgis_data::Field]) -> Option<usize> {
    let low: Vec<String> = fields.iter().map(|f| f.name.to_ascii_lowercase()).collect();
    low.iter()
        .position(|n| n == "name")
        .or_else(|| low.iter().position(|n| n.starts_with("name")))
        .or_else(|| low.iter().position(|n| matches!(n.as_str(), "title" | "label")))
}

/// 0 for the same text, 1 for one starting with the query, 2 for one containing it.
fn rank_text(t: &str, needle: &str) -> Option<u8> {
    if t.is_ascii() && needle.is_ascii() {
        // Lowercasing other text can change its length in bytes, so only here is this a bound.
        if t.len() < needle.len() {
            return None;
        }
        let (h, n) = (t.as_bytes(), needle.as_bytes());
        if h.eq_ignore_ascii_case(n) {
            return Some(0);
        }
        if h.get(..n.len()).is_some_and(|p| p.eq_ignore_ascii_case(n)) {
            return Some(1);
        }
        return h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n)).then_some(2);
    }
    let low = t.to_lowercase();
    if low == needle {
        Some(0)
    } else if low.starts_with(needle) {
        Some(1)
    } else if low.contains(needle) {
        Some(2)
    } else {
        None
    }
}

/// Whether `t` contains `needle` (already lowercase), ignoring case.
fn contains_ci(t: &str, needle: &str) -> bool {
    rank_text(t, needle).is_some()
}

/// Goes to a hit: centres a coordinate, zooms to a layer or a bookmark, selects a feature and
/// zooms to it.
pub fn go_to(s: &mut Session, hit: &Hit) -> CmdResult {
    match hit {
        Hit::Coordinate { lon, lat } => {
            let at = Coord::new(*lon, *lat);
            s.zoom_to_point(at, &around(at));
            Ok(Value::Null)
        }
        Hit::Layer { id, name } => {
            let e = s.map().layer(*id).map(|l| l.shown_extent()).ok_or_else(|| format!("no layer '{name}'"))?;
            s.active_layer = Some(*id);
            if !e.is_empty() {
                if e.width() == 0.0 && e.height() == 0.0 {
                    s.zoom_to_point(e.center(), &e);
                } else {
                    s.zoom_to(&e);
                }
            }
            // Not measured here: a layer read in place with a query is zoomed to what was measured
            // last, else to whole, and says so (#4301).
            super::shown::say_whole(s, *id);
            Ok(Value::Null)
        }
        Hit::Tile { index, identity, name, .. } => {
            let at = super::tiles::index_of_identity(s, identity, *index)
                .ok_or_else(|| format!("tile layer '{name}' has changed; search again"))?;
            super::tiles::zoom_to_index(s, at).map(|_| Value::Null)
        }
        Hit::Bookmark { name } => {
            let cam =
                s.map().bookmarks.iter().find(|b| b.name == *name).map(|b| b.camera).ok_or_else(|| format!("no bookmark '{name}'"))?;
            s.map_mut().camera = cam;
            s.record_extent();
            Ok(Value::Null)
        }
        Hit::Feature { layer, layer_name, row, .. } => {
            if s.map().layer(*layer).is_none_or(|l| *row >= l.dataset.features.len()) {
                return Err(format!("{layer_name} has changed; search again"));
            }
            s.active_layer = Some(*layer);
            super::select::set(s, *layer, vec![*row], super::select::Mode::New);
            let e = s.map().layer(*layer).map(|l| l.rows_extent([*row])).unwrap_or_default();
            // A feature without a shape (a table row) is still selected.
            if !e.is_empty() {
                if e.width() == 0.0 && e.height() == 0.0 {
                    s.zoom_to_point(e.center(), &around(e.center()));
                } else {
                    s.zoom_to(&e);
                }
            }
            Ok(Value::Null)
        }
    }
}

/// A town-sized view around a point (about 1:150,000 on a screen).
pub(crate) fn around(c: Coord) -> Extent {
    Extent::new(c.x - 0.05, c.y - 0.04, c.x + 0.05, c.y + 0.04)
}

/// Resolves the command's actual bounded hit list and optional destination without going to it.
fn search_request(map: &rustgis_map::Map, p: &Value) -> Result<(Results, Option<usize>), String> {
    let query = ps(p, "query").map(str::trim).filter(|q| !q.is_empty()).ok_or("query is required")?;
    let limit = f(p, "limit").filter(|l| l.is_finite()).map(|l| l.clamp(1.0, 50.0) as usize).unwrap_or(LIMIT);
    let r = search_map(map, query, limit);
    let pick = match p.get("go") {
        None | Some(Value::Null | Value::Bool(false)) => None,
        Some(Value::Bool(true)) => Some(0),
        Some(v) => Some(
            v.as_u64()
                .or_else(|| v.as_f64().filter(|x| x.fract() == 0.0 && *x >= 0.0 && *x <= 1e6).map(|x| x as u64))
                .and_then(|n| usize::try_from(n).ok())
                .ok_or("go is true or the index of a hit (0 for the first)")?,
        ),
    };
    if let Some(i) = pick {
        r.hits.get(i).ok_or_else(|| match (r.hits.is_empty(), r.grid_error, &r.position_error) {
            (true, Some(e), _) => format!("nothing matches '{query}': as a grid reference, {e}"),
            (true, None, Some(e)) => {
                if rustgis_data::error::ErrorCode::from_message(e).is_some() {
                    rustgis_data::error::ErrorCode::with_context(e, format!("nothing matches '{query}': as a position"))
                } else {
                    format!("nothing matches '{query}': as a position, {e}")
                }
            }
            (true, None, None) => format!("nothing matches '{query}'"),
            (false, ..) => format!("no hit {i}"),
        })?;
    }
    Ok((r, pick))
}

/// Binds a chosen tile's raw route; other hits retain the ordinary layer context.
fn search_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let (hits, pick) = search_request(input.map(), p)?;
    match pick.and_then(|i| hits.hits.get(i)) {
        Some(Hit::Tile { index, .. }) => Ok(super::tiles::tile_inputs(input.map(), [*index])),
        _ => super::Inputs::single_layer(input, p),
    }
}

/// Only going to a tile hit can ask its coverage reader to open the selected source.
pub(crate) fn metadata_reach(input: &super::InputContext<'_>, p: &Value) -> crate::policy::Effects {
    let tile = search_request(input.map(), p).ok().and_then(|(hits, pick)| match pick.and_then(|i| hits.hits.get(i)) {
        Some(Hit::Tile { index, .. }) => input.map().tiles.get(*index),
        _ => None,
    });
    tile.map_or(crate::policy::Effects::NONE, super::tiles::coverage_reach)
}

/// Uses the same bounded hit choice as approval before changing the view or selection.
fn search_cmd(s: &mut Session, p: &Value) -> CmdResult {
    let (r, pick) = search_request(s.map(), p)?;
    if let Some(hit) = pick.and_then(|i| r.hits.get(i)) {
        go_to(s, hit)?;
    }
    let mut out = json!({"hits": r.hits.iter().map(Hit::to_json).collect::<Vec<_>>(), "partial": r.partial});
    if let Some(e) = r.grid_error {
        out["gridError"] = json!(e.to_string());
    }
    if let Some(e) = &r.position_error {
        out["positionError"] = json!(e);
    }
    if r.coordinate_may_be_text {
        // The coordinate hit came from polar grid text that may as well be a name or a code.
        out["coordinateMayBeText"] = json!(true);
    }
    Ok(out)
}

/// A place typed as an MGRS reference (the centre of the square it names) or a UTM position, in
/// the forms [`rustgis_geom::parse_mgrs`] and [`rustgis_geom::parse_utm`] accept; `None` for
/// anything else, an ambiguous UTM zone letter or a reference that names no place.
#[cfg(test)]
pub fn parse_grid_reference(text: &str) -> Option<Coord> {
    read_grid_reference(text).ok()
}

/// A place typed as an MGRS reference (the centre of the square it names) or a UTM position, in
/// the forms [`rustgis_geom::parse_mgrs`] and [`rustgis_geom::parse_utm`] accept, or why it was
/// refused: [`GridError::Syntax`] for text written as neither form, otherwise the reason of the
/// form it was written in. A 100 km square alone written with spaces (`5 Ave`, `4K TV`) is a
/// number and a word as often as a reference, so one that names no square is
/// [`GridError::Syntax`] too; written as one word (`38TMJ`), it says why. A polar reference has
/// no zone number, so text that starts with a letter is read as one only when written as
/// references are ([`polar_form`]); UPS positions (`north 2077146 1562481`) are
/// read as [`rustgis_geom::parse_utm`] reads them.
pub fn read_grid_reference(text: &str) -> Result<Coord, GridError> {
    let mgrs = if !letter_led(text) {
        rustgis_geom::parse_mgrs(text)
    } else {
        match polar_form(text) {
            // As the readout writes it: plainly meant as a reference, so it says why it names no
            // place.
            // The square alone (`Z AC`) is a letter and a word as often (`A TO`), as `5 Ave` is:
            // read if it names a square, text if not.
            Some(PolarForm::Readout) if !text.bytes().any(|b| b.is_ascii_digit()) => {
                rustgis_geom::parse_mgrs(text).map_err(|_| GridError::Syntax)
            }
            Some(PolarForm::Readout) => rustgis_geom::parse_mgrs(text),
            // Compact forms look like codes too (`BAG123456`): read if they name a place, text if not.
            Some(PolarForm::Compact) => rustgis_geom::parse_mgrs(text).map_err(|_| GridError::Syntax),
            None => Err(GridError::Syntax),
        }
    };
    match mgrs {
        Ok(m) => m.centre(),
        Err(mgrs) => match rustgis_geom::parse_utm(text) {
            Err(GridError::Syntax) if spaced_square(text) => Err(GridError::Syntax),
            Err(GridError::Syntax) => Err(mgrs),
            // A UPS position that names no place after GeographicLib's `n` or `s` may be a State
            // Plane pair (`N 1350000 1350000`): text. After `north`, `south` or a half's letter
            // (`Y 2392768 1607232`, two numbers in the lettered area) it says why.
            Err(_) if letter_led(text) && !led_by_zone_word(text) && !led_by_half_letter(text) => Err(GridError::Syntax),
            utm => utm,
        },
    }
}

/// Whether text starts with a letter, as a polar (UPS) MGRS reference or position does; no
/// other grid reference does.
fn letter_led(text: &str) -> bool {
    text.trim_start().starts_with(|c: char| c.is_ascii_alphabetic())
}

/// Whether polar text is plainly a place rather than a name or a code: any UPS position
/// [`rustgis_geom::parse_ups`] reads, led by the zone spelled out (`north 2077146 1562481`;
/// GeographicLib's `n …` may be text, as `N 1400000 2000000` is a State Plane pair) or the half's
/// letter (`Z 2077146 1562481`, `Y, 1735147, 2243078`), or polar MGRS written as the
/// readout writes it, spaced, in capitals, to the meter (`Z AC 77146 62481`).
fn plainly_polar_place(text: &str) -> bool {
    let text = text.trim();
    // UPS with the zone or the half's letter before two numbers in the lettered area
    // (`Y, 1735147, 2243078`) is plainly a position: no name or code is written that way.
    if led_by_zone_word(text) {
        return true;
    }
    if led_by_half_letter(text) && rustgis_geom::parse_ups(text).is_ok() {
        return true;
    }
    polar_form(text) == Some(PolarForm::Readout)
        && matches!(text.split_whitespace().collect::<Vec<_>>().as_slice(), [_, _, e, n] if e.len() == 5 && n.len() == 5)
}

/// The first word of text, in lowercase; it may be followed by a comma, as
/// [`rustgis_geom::parse_ups`] reads it (`north, 2077146, 1562481`).
fn first_word(text: &str) -> String {
    text.trim().split(|c: char| c.is_whitespace() || c == ',').next().unwrap_or("").to_ascii_lowercase()
}

/// Whether text starts with the UPS zone spelled out, `north` or `south`.
fn led_by_zone_word(text: &str) -> bool {
    matches!(first_word(text).as_str(), "north" | "south")
}

/// Whether text starts with a polar half's letter alone, `Y`, `Z`, `A` or `B`, as NGA writes a
/// UPS position (`Y, 1735147, 2243078`).
fn led_by_half_letter(text: &str) -> bool {
    matches!(first_word(text).as_str(), "y" | "z" | "a" | "b")
}

/// How letter-led text is written as a polar MGRS reference, if it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PolarForm {
    /// As the readout writes it: the half's letter, a space and the square's letters, in
    /// capitals, then no digits or two equal groups (`Z AH`, `Z AH 12 34`).
    Readout,
    /// As one word with at least six digits attached, 100 m or finer (`ZAC7714662481`, any
    /// case), or the three letters in capitals before two equal groups of at least three digits
    /// (`ZFD 927 072`).
    Compact,
}

/// How letter-led text is written as a polar MGRS reference ([`PolarForm`]), rather than
/// as a word or code that happens to read as one (`ATL`, `Bay 12`, the flight `BAW1234`,
/// `A St 12`, `Apt 123456`); `None` for those.
fn polar_form(text: &str) -> Option<PolarForm> {
    let mut chars = text.trim().chars();
    let half = chars.next()?;
    let rest = chars.as_str();
    let spaced = rest.starts_with(char::is_whitespace);
    let rest = rest.trim_start();
    let letters: Vec<char> = rest.chars().take(2).collect();
    if letters.len() != 2 || !letters.iter().all(char::is_ascii_alphabetic) {
        return None;
    }
    let capitals = half.is_ascii_uppercase() && letters.iter().all(char::is_ascii_uppercase);
    // The two letters are ASCII, so the digits start two bytes on.
    let after = rest.get(2..).unwrap_or("");
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    let groups: Vec<&str> = after.split_whitespace().collect();
    if spaced {
        // The readout writes no digits (100 km) or two equal groups; a single number after a
        // spaced, capitalized word is a house number (`A ST 12`, `Z ST 12`).
        let as_written = match groups.as_slice() {
            [] => true,
            [e, n] => digits(e) && digits(n) && e.len() == n.len(),
            _ => false,
        };
        return (capitals && as_written).then_some(PolarForm::Readout);
    }
    let attached = after.starts_with(|c: char| c.is_ascii_digit());
    let compact = match groups.as_slice() {
        [run] if attached => digits(run) && run.len() >= 6,
        [e, n] => capitals && digits(e) && digits(n) && e.len() == n.len() && e.len() >= 3,
        _ => false,
    };
    compact.then_some(PolarForm::Compact)
}

/// Whether `text` has spaces and no digits after its leading number: written so, an MGRS
/// reference is a 100 km square alone.
fn spaced_square(text: &str) -> bool {
    let text = text.trim();
    let after_zone = text.trim_start_matches(|c: char| c.is_ascii_digit());
    text.contains(char::is_whitespace) && !after_zone.contains(|c: char| c.is_ascii_digit())
}

/// `lat, lon` rounded to six decimals (about 0.1 m), without trailing zeros.
pub fn format_lat_lon(lat: f64, lon: f64) -> String {
    let r = |v: f64| {
        let t = format!("{v:.6}");
        let t = t.trim_end_matches('0').trim_end_matches('.');
        if t == "-0" { "0".to_string() } else { t.to_string() }
    };
    format!("{}, {}", r(lat), r(lon))
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Tok {
    Num(f64),
    /// A mark after a number: ° (true), or ' or " (false).
    Unit(bool),
    Hemi(char),
    Comma,
}

fn tokens(text: &str) -> Option<Vec<Tok>> {
    let mut out = Vec::new();
    let mut chars = text.chars().peekable();
    // A sign starts a number only after a space, a comma or a mark, not straight after a digit.
    let mut prev = ' ';
    while let Some(&c) = chars.peek() {
        if c.is_ascii_digit() || c == '.' || (matches!(c, '-' | '+' | '−') && !prev.is_ascii_digit() && prev != '.') {
            let mut s = String::new();
            if matches!(c, '-' | '−') {
                s.push('-');
                chars.next();
            } else if c == '+' {
                chars.next();
            }
            while let Some(&d) = chars.peek() {
                if d.is_ascii_digit() || d == '.' {
                    s.push(d);
                    chars.next();
                } else {
                    break;
                }
            }
            out.push(Tok::Num(s.parse::<f64>().ok().filter(|v| v.is_finite())?));
            prev = '0';
        } else if c.is_alphabetic() {
            let mut word = String::new();
            while let Some(&d) = chars.peek() {
                if d.is_alphabetic() {
                    word.push(d);
                    chars.next();
                } else {
                    break;
                }
            }
            let up = word.to_ascii_uppercase();
            match up.as_str() {
                "N" | "S" | "E" | "W" => out.push(Tok::Hemi(up.chars().next()?)),
                _ => return None,
            }
            prev = 'a';
        } else {
            chars.next();
            prev = c;
            match c {
                '°' | 'º' => out.push(Tok::Unit(true)),
                '\'' | '′' | '’' | '"' | '″' | '”' => out.push(Tok::Unit(false)),
                ',' | ';' => out.push(Tok::Comma),
                c if c.is_whitespace() => {}
                _ => return None,
            }
        }
        if out.len() > 32 {
            return None;
        }
    }
    Some(out)
}

/// One axis: degrees, and maybe minutes and seconds; `None` for anything else.
pub(crate) fn axis(nums: &[f64]) -> Option<f64> {
    let (d, rest) = nums.split_first()?;
    if rest.len() > 2 || rest.iter().any(|v| !(0.0..60.0).contains(v)) {
        return None;
    }
    // Minutes follow whole degrees and seconds whole minutes: `40.5°30′` says two things at once.
    if nums.iter().rev().skip(1).any(|v| v.fract() != 0.0) {
        return None;
    }
    let m = rest.first().copied().unwrap_or(0.0);
    let sec = rest.get(1).copied().unwrap_or(0.0);
    let v = d.abs() + m / 60.0 + sec / 3600.0;
    Some(if d.is_sign_negative() { -v } else { v })
}

/// A latitude and longitude typed in decimal degrees (`40.7, -74.0`), degrees and minutes or
/// degrees, minutes and seconds (`40°42'46"N 74°0'21"W`), with N/S/E/W before or after each
/// number. Latitude comes first unless the hemispheres say otherwise, or the first number can
/// only be a longitude.
pub fn parse_lat_lon(text: &str) -> Option<Coord> {
    let toks = tokens(text)?;
    let hemis: Vec<char> = toks.iter().filter_map(|t| if let Tok::Hemi(c) = t { Some(*c) } else { None }).collect();
    let mut groups: Vec<(Vec<f64>, Option<char>)> = Vec::new();
    if !hemis.is_empty() {
        if hemis.len() != 2 {
            return None;
        }
        // A letter before the first number marks each axis where it starts; otherwise where it ends.
        let prefix = matches!(toks.iter().find(|t| !matches!(t, Tok::Comma)), Some(Tok::Hemi(_)));
        let mut cur: (Vec<f64>, Option<char>) = (Vec::new(), None);
        for t in &toks {
            match *t {
                Tok::Num(v) => cur.0.push(v),
                Tok::Hemi(h) if prefix => {
                    if !cur.0.is_empty() {
                        groups.push(std::mem::take(&mut cur));
                    }
                    cur.1 = Some(h);
                }
                Tok::Hemi(h) => {
                    cur.1 = Some(h);
                    groups.push(std::mem::take(&mut cur));
                }
                Tok::Unit(_) | Tok::Comma => {}
            }
        }
        if !cur.0.is_empty() || cur.1.is_some() {
            groups.push(cur);
        }
    } else if toks.contains(&Tok::Comma) {
        let mut cur = Vec::new();
        for t in &toks {
            match *t {
                Tok::Num(v) => cur.push(v),
                Tok::Comma => groups.push((std::mem::take(&mut cur), None)),
                _ => {}
            }
        }
        groups.push((cur, None));
    } else if toks.contains(&Tok::Unit(true)) {
        // Degrees, minutes and seconds with their marks but no comma: an axis starts at each
        // number marked as degrees.
        let mut cur: Vec<f64> = Vec::new();
        for (i, t) in toks.iter().enumerate() {
            if let Tok::Num(v) = *t {
                if toks.get(i + 1) == Some(&Tok::Unit(true)) && !cur.is_empty() {
                    groups.push((std::mem::take(&mut cur), None));
                }
                cur.push(v);
            }
        }
        groups.push((cur, None));
    } else {
        let nums: Vec<f64> = toks.iter().filter_map(|t| if let Tok::Num(v) = t { Some(*v) } else { None }).collect();
        if nums.len() != 2 {
            return None;
        }
        groups = nums.into_iter().map(|v| (vec![v], None)).collect();
    }
    let [(a, ha), (b, hb)] = <[_; 2]>::try_from(groups).ok()?;
    // As in By Coordinates, a hemisphere supplies the sign; a minus sign is ambiguous.
    if (ha.is_some() && a.first().is_some_and(|v| v.is_sign_negative()))
        || (hb.is_some() && b.first().is_some_and(|v| v.is_sign_negative()))
    {
        return None;
    }
    let (mut a, mut b) = (axis(&a)?, axis(&b)?);
    let sign = |v: f64, h: char| if matches!(h, 'S' | 'W') { -v.abs() } else { v };
    let (lat, lon) = match (ha, hb) {
        (Some(x), Some(y)) => {
            a = sign(a, x);
            b = sign(b, y);
            match (matches!(x, 'N' | 'S'), matches!(y, 'N' | 'S')) {
                (true, false) => (a, b),
                (false, true) => (b, a),
                _ => return None,
            }
        }
        (None, None) => {
            if a.abs() > 90.0 && b.abs() <= 90.0 {
                (b, a)
            } else {
                (a, b)
            }
        }
        _ => return None,
    };
    if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        return None;
    }
    Some(Coord::new(lon, lat))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ll(t: &str) -> Option<(f64, f64)> {
        parse_lat_lon(t).map(|c| ((c.y * 1e4).round() / 1e4, (c.x * 1e4).round() / 1e4))
    }

    #[test]
    fn coordinates_parse() {
        assert_eq!(ll("40.7, -74.0"), Some((40.7, -74.0)));
        assert_eq!(ll("40.7 -74.0"), Some((40.7, -74.0)));
        assert_eq!(ll("-122.4, 37.8"), Some((37.8, -122.4)));
        assert_eq!(ll("40.7N 74.0W"), Some((40.7, -74.0)));
        assert_eq!(ll("74.0 W, 40.7 N"), Some((40.7, -74.0)));
        assert_eq!(ll("N 40.7 W 74"), Some((40.7, -74.0)));
        assert_eq!(ll("40°42'46\"N 74°0'21\"W"), Some((40.7128, -74.0058)));
        assert_eq!(ll("40°42.767' -74°0.35'"), Some((40.7128, -74.0058)));
        assert_eq!(ll("40 42 46 N, 74 0 21 W"), Some((40.7128, -74.0058)));
        assert_eq!(ll("51.5074,-0.1278"), Some((51.5074, -0.1278)));
    }

    #[test]
    fn grid_references_are_found() {
        let s = Session::new(crate::sample::world_project());
        let near = |r: &Results, lon: f64, lat: f64| matches!(r.hits.first(), Some(Hit::Coordinate { lon: x, lat: y }) if (x - lon).abs() < 1e-4 && (y - lat).abs() < 1e-4);
        // GeographicLib's GeoConvert example, 33.3° N 44.4° E: 38n 444140.54 3684706.36,
        // 38SMB4414084706.
        for q in [
            "38north 444141 3684706",
            "38NORTH 444141 3684706",
            "38S 444141 3684706",
            "38s 444140.54, 3684706.36",
            "38 north 444141 3684706",
            "38N 444141 3684706",
            "38SMB4414084706",
            "38S MB 44140 84706",
            "38smb 44140 84706",
        ] {
            let r = search(&s, q, 50);
            assert!(near(&r, 44.4, 33.3), "{q}: {r:?}");
        }
        // The UTM readout of a southern place, zone and hemisphere, is found where it was read.
        let ba = Coord::new(-58.4, -34.6);
        let text = rustgis_geom::format_utm(ba).unwrap();
        assert!(text.starts_with("21south "), "{text}");
        assert!(near(&search(&s, &text, 50), ba.x, ba.y), "{text}");
        // A 100 km square is found at its centre.
        let r = search(&s, "38SMB", 50);
        let u = rustgis_geom::to_utm(match r.hits.first() {
            Some(Hit::Coordinate { lon, lat }) => Coord::new(*lon, *lat),
            other => panic!("{other:?}"),
        })
        .unwrap();
        assert!((u.easting - 450_000.0).abs() < 1e-3 && (u.northing - 3_650_000.0).abs() < 1e-3, "{u:?}");
        // A table holding tile names is searched for an MGRS reference, not for a UTM position.
        let mut s = s;
        s.run(
            "layer.addDataText",
            &json!({"fileName": "tiles.csv", "text": "tile,lon,lat\n38SMB,44.5,33\n38S 444141 3684706,44.4,33.3\n"}),
        )
        .unwrap();
        let r = search(&s, "38SMB", 50);
        assert!(matches!(r.hits.first(), Some(Hit::Coordinate { .. })), "{r:?}");
        assert!(r.hits.iter().any(|h| matches!(h, Hit::Feature { value, .. } if value == "38SMB")), "{r:?}");
        let r = search(&s, "38S 444141 3684706", 50);
        assert!(!r.hits.iter().any(|h| matches!(h, Hit::Feature { .. })), "{r:?}");
        // Only the bare 100 km square names a tile: a reference with digits is plainly a place.
        s.run("layer.addDataText", &json!({"fileName": "refs.csv", "text": "ref,lon,lat\n38SMB4414084706,44.4,33.3\n"})).unwrap();
        let r = search(&s, "38SMB4414084706", 50);
        assert!(matches!(r.hits.first(), Some(Hit::Coordinate { .. })), "{r:?}");
        assert!(!r.hits.iter().any(|h| matches!(h, Hit::Feature { .. })), "{r:?}");
        // The command goes there.
        s.run("map.search", &json!({"query": "38SMB4414084706", "go": true})).unwrap();
        let centre = s.map().camera.center_lonlat();
        assert!((centre.x - 44.4).abs() < 1e-3 && (centre.y - 33.3).abs() < 1e-3, "{centre:?}");
    }

    #[test]
    fn bad_grid_references_find_no_place() {
        let s = Session::new(crate::sample::world_project());
        for q in [
            // Band S with a northing outside it may be the southern hemisphere.
            "33S 412345 5523456",
            // The northing isn't in band T; the square letters aren't zone 38's; odd digits.
            "33T 412345 5523456",
            "38SAB4414084706",
            "38SMB441408470",
            "38TMB4414084706",
            // A polar (UPS) letter after a zone number: UPS has no zone number.
            "38Z 444141 3684706",
            "38ZMB4414084706",
            "99X 1 2",
            "1C",
        ] {
            assert!(parse_grid_reference(q).is_none(), "{q}");
            assert!(!search(&s, q, 50).hits.iter().any(|h| matches!(h, Hit::Coordinate { .. })), "{q}");
        }
        // The reason a reference was refused comes with the results and the command's answer,
        // rather than reading as nothing found.
        for (q, why) in [
            ("33S 412345 5523456", GridError::Ambiguous),
            ("33T 412345 5523456", GridError::BandMismatch),
            ("38SAB4414084706", GridError::Square),
            ("38SMB441408470", GridError::Digits),
            ("38TMB4414084706", GridError::BandMismatch),
            ("38TMJ", GridError::BandMismatch),
            // A 100 km square written as one word, as a reference is, still says why.
            ("38SAB", GridError::Square),
            ("38zmb", GridError::Polar),
            ("38S AB 44140 84706", GridError::Square),
            ("38Z 444141 3684706", GridError::Polar),
            ("38ZMB4414084706", GridError::Polar),
            ("99X 1 2", GridError::Zone),
            // A bad zone is judged before a polar or unknown band.
            ("0AAA", GridError::Zone),
            ("61AVE", GridError::Zone),
            ("33U 1000000 5523456", GridError::OutsideZone),
        ] {
            assert_eq!(read_grid_reference(q), Err(why), "{q}");
            assert_eq!(search(&s, q, 50).grid_error, Some(why), "{q}");
        }
        // Text not written as a grid reference, and references that read, carry no reason.
        // A number and a three-letter word (a polar band, a square letter the zone doesn't use, I
        // or O, a zone past 60) is ordinary text, and so is a number past 60 before any words.
        for q in [
            "1C",
            "Paris",
            "Countries",
            "12 Main St",
            "2020",
            "40.7, -74.0",
            "38SMB",
            "38S 444141 3684706",
            "10 20",
            "5 Ave",
            "7 Bay",
            "3 Rds",
            "2 Oak",
            "99 Ave",
            "4K TV",
            "75 Main St",
            "99 Problems",
        ] {
            assert_eq!(search(&s, q, 50).grid_error, None, "{q}");
        }
        let mut s = s;
        let v = s.run("map.search", &json!({"query": "33S 412345 5523456"})).unwrap();
        assert!(v["gridError"].as_str().is_some_and(|e| e.contains("south")), "{v}");
        assert!(s.run("map.search", &json!({"query": "Paris"})).unwrap().get("gridError").is_none());
        let e = s.run("map.search", &json!({"query": "33S 412345 5523456", "go": true})).unwrap_err();
        assert!(e.contains("nothing matches") && e.contains("33 south"), "{e}");
        let e = s.run("map.search", &json!({"query": "Zzyzx Qq", "go": true})).unwrap_err();
        assert_eq!(e, "nothing matches 'Zzyzx Qq'");
        let e = s.run("map.search", &json!({"query": "5 Ave", "go": true})).unwrap_err();
        assert_eq!(e, "nothing matches '5 Ave'");
        // MGRS-looking garbage never panics.
        let mut r = 1u64;
        let alphabet: Vec<char> = "0123456789 ACHINOSUVXZacz.-,°\u{0}é٣".chars().collect();
        for _ in 0..5_000 {
            let mut q = String::new();
            for _ in 0..(r % 24) {
                r = r.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
                q.push(alphabet[(r >> 33) as usize % alphabet.len()]);
            }
            let _ = parse_grid_reference(&q);
            let _ = parse_lat_lon(&q);
        }
    }

    /// UTM and MGRS are the Earth's grids: on another body's map they find no place (and give
    /// no reason), while a latitude and longitude still does.
    #[test]
    fn grid_references_are_the_earths() {
        let mut s = Session::new(crate::sample::world_project());
        s.run("map.body", &json!({"name": "mars", "basemap": false})).unwrap();
        for q in ["38SMB4414084706", "38S 444141 3684706", "33S 412345 5523456"] {
            let r = search(&s, q, 50);
            assert!(!r.hits.iter().any(|h| matches!(h, Hit::Coordinate { .. })), "{q}: {r:?}");
            assert_eq!(r.grid_error, None, "{q}");
        }
        assert!(matches!(search(&s, "33.3, 44.4", 50).hits.first(), Some(Hit::Coordinate { .. })));
        s.run("map.body", &json!({"name": "earth", "basemap": false})).unwrap();
        assert!(matches!(search(&s, "38SMB4414084706", 50).hits.first(), Some(Hit::Coordinate { .. })));
    }

    /// In the polar areas the grid is UPS: its MGRS references (no zone number) and positions are
    /// found, while three letters alone (a 100 km square, or a word) aren't read as a reference.
    #[test]
    fn polar_grid_references_are_found() {
        let s = Session::new(crate::sample::world_project());
        for q in ["ZFD9276707232", "Z FD 92767 07232", "zfd9276707232", "north 2392768 1607232", "Z 2392768 1607232"] {
            match search(&s, q, 50).hits.first() {
                Some(Hit::Coordinate { lon, lat }) => {
                    assert!((lon - 45.0).abs() < 1e-3 && (lat - 85.0).abs() < 1e-3, "{q}: {lon} {lat}")
                }
                other => panic!("{q}: {other:?}"),
            }
        }
        match search(&s, "Y, 1735147, 2243078", 50).hits.first() {
            Some(Hit::Coordinate { lon, lat }) => assert!(*lon < 0.0 && *lat > 86.0, "{lon} {lat}"),
            other => panic!("{other:?}"),
        }
        // Words and street names, with or without numbers, are text: no coordinate, no grid error.
        for q in [
            "Bay 12",
            "Ban 12",
            "Bad 34",
            "Zag 56",
            "Ave 12",
            "Zoo 12",
            "Elm 123",
            "A 10 20",
            "A1 12",
            "B 12, 34",
            "zap",
            "ban",
            "Box",
            "Berlin",
            "Bay",
            "Zanzibar",
            "Y",
            "north 10 20",
            "BAW1234",
            "YUL1234",
            "BAN12",
            "Bay 12 34",
            "Apt 12 14",
            "Z Ah",
            "B Ag",
            "z ah",
            // Codes and acronyms in capitals: airports, not polar squares.
            "ATL",
            "AUS",
            "YUL",
            "BBC",
            "ABC",
            "BRU",
            "ZAH",
            "BAN",
            // A word and a long number, and phrases with digits.
            "Apt 123456",
            "Bay 123456",
            "Bay 123 456",
            "Box 123456",
            "A St 12",
            "a st 12",
            "B St 12",
            "ZAC 7714662481",
            // All-caps addresses: a house number after a spaced word, not the readout's two groups.
            "A ST 12",
            "Z ST 12",
            "B ST 5",
            "A ST 123",
        ] {
            let r = search(&s, q, 50);
            assert!(!r.hits.iter().any(|h| matches!(h, Hit::Coordinate { .. })), "{q}: {r:?}");
            assert_eq!(r.grid_error, None, "{q}");
        }
        // A 100 km polar square written as the readout writes it, spaced, reads back; like
        // `33UVP` it may also be a name, so the tables are still searched. So do the other
        // written forms of a reference.
        for q in ["Z AH", "B AN", "Z AH 12 34", "ZAH1234512345", "zac7714662481", "ZFD 927 072"] {
            let r = search(&s, q, 50);
            assert!(matches!(r.hits.first(), Some(Hit::Coordinate { .. })), "{q}: {r:?}");
        }
        // A reference written as one, but with fewer than six digits as one word, is text: the
        // flight BAW1234 looks the same as ZAH1234.
        assert!(!search(&s, "ZAH1234", 50).hits.iter().any(|h| matches!(h, Hit::Coordinate { .. })));
        // A polar reference written as the readout writes it that names no place says why; a
        // compact one may be a code (`ABC123456`), so it says nothing.
        assert_eq!(search(&s, "Z DA 12345 12345", 50).grid_error, Some(GridError::Square));
        assert_eq!(search(&s, "Y RA 12345 12345", 50).grid_error, Some(GridError::OutsideZone));
        for q in ["ZDA1234512345", "YRA1234512345", "ABC123456", "YAA123456"] {
            assert_eq!(search(&s, q, 50).grid_error, None, "{q}");
        }
        // The square alone is a letter and a word as often, as `5 Ave` is: one that names no
        // square (`A TO`, row O isn't used) is text and says nothing; one that names a square
        // (`A ST`) is found but may be text.
        for q in ["A TO", "Z DA", "Y RA"] {
            let r = search(&s, q, 50);
            assert!(!r.hits.iter().any(|h| matches!(h, Hit::Coordinate { .. })), "{q}: {r:?}");
            assert_eq!(r.grid_error, None, "{q}");
        }
        assert!(search(&s, "A ST", 50).coordinate_may_be_text);
    }

    /// A code that also reads as a polar reference (`BAG123456` is B AG 123 456, a place in
    /// Antarctica) is still looked for in the tables, and a feature named so comes first, so
    /// Enter or `go` goes to it rather than to the pole.
    #[test]
    fn features_named_like_polar_references_come_first() {
        let mut s = Session::new(crate::sample::world_project());
        s.run("layer.addDataText", &json!({"fileName": "parts.csv", "text": "part,lon,lat\nBAG123456,10.0,50.0\n"})).unwrap();
        for q in ["BAG123456", "bag123456"] {
            let r = search(&s, q, 50);
            assert!(matches!(r.hits.first(), Some(Hit::Feature { value, .. }) if value == "BAG123456"), "{q}: {r:?}");
            assert!(r.hits.iter().any(|h| matches!(h, Hit::Coordinate { .. })), "{q}: {r:?}");
            // With room for one hit, it is the feature, not the place.
            let one = search(&s, q, 1);
            assert!(matches!(one.hits.as_slice(), [Hit::Feature { .. }]), "{q}: {one:?}");
        }
        // Two features named so fill a limit of two: both are kept, ahead of any place.
        s.run("layer.addDataText", &json!({"fileName": "more.csv", "text": "part,lon,lat\nBAG123456,11.0,51.0\n"})).unwrap();
        let two = search(&s, "BAG123456", 2);
        assert!(matches!(two.hits.as_slice(), [Hit::Feature { .. }, Hit::Feature { .. }]), "{two:?}");
        // `go` goes to the feature, and the answer says the place may be text.
        let v = s.run("map.search", &json!({"query": "BAG123456", "limit": 1, "go": true})).unwrap();
        assert!(v["hits"][0]["kind"] == "feature", "{v}");
        let v = s.run("map.search", &json!({"query": "BAG123456"})).unwrap();
        assert_eq!(v["coordinateMayBeText"], json!(true), "{v}");
        // With no feature named so, the place is the first hit, and within the limit; it may still
        // be text, so the search box offers places too. A UTM reference is plainly a coordinate.
        let r = search(&s, "ZAC7714662481", 1);
        assert!(matches!(r.hits.as_slice(), [Hit::Coordinate { .. }]) && r.coordinate_may_be_text);
        assert!(!search(&s, "38SMB4414084706", 50).coordinate_may_be_text);
        // At limit 1 with a feature, the answer doesn't claim a place it left out.
        let v = s.run("map.search", &json!({"query": "BAG123456", "limit": 1})).unwrap();
        assert!(v.get("coordinateMayBeText").is_none(), "{v}");
        // Pasted from the readout, a polar place is plainly a coordinate: first, no place search,
        // and the tables aren't searched (a value written the same is not a hit).
        s.run("layer.addDataText", &json!({"fileName": "odd.csv", "text": "v,lon,lat\nZ AC 77146 62481,1.0,1.0\n"})).unwrap();
        for q in [
            "north 2077146 1562481",
            "South 2096454 1452981",
            "north, 2077146, 1562481",
            "Z AC 77146 62481",
            "Z 2077146 1562481",
            "Y, 1735147, 2243078",
        ] {
            let r = search(&s, q, 50);
            assert!(matches!(r.hits.as_slice(), [Hit::Coordinate { .. }]) && !r.coordinate_may_be_text, "{q}: {r:?}");
        }
        // Shorter than the readout writes it, or GeographicLib's `n …` (a State Plane pair looks the
        // same), it may still be text.
        for q in ["Z AC 7714 6248", "Z AC", "ZAC7714662481", "n 2077146 1562481", "N 2000000 1500000"] {
            assert!(search(&s, q, 50).coordinate_may_be_text, "{q}");
        }
        // One that names no UPS place after `n` (a State Plane pair near 81.8° N) says nothing;
        // after `north` or a half's letter (Y east of 2,000,000 m is Z's) it says why.
        assert_eq!(search(&s, "N 1350000 1350000", 50).grid_error, None);
        for q in ["north 1350000 1350000", "Y 2392768 1607232", "a 2100000 1500000"] {
            let r = search(&s, q, 50);
            assert_eq!(r.grid_error, Some(GridError::OutsideZone), "{q}");
            assert!(!r.hits.iter().any(|h| matches!(h, Hit::Coordinate { .. })), "{q}");
        }
    }

    #[test]
    fn non_coordinates_are_refused() {
        for t in [
            "Paris",
            "New York",
            "95, 200",
            "40.7",
            "40.7N 74W 3E",
            "1 2 3",
            "40N 50S",
            "",
            "12-5",
            "40° 61' N 74 W",
            "Seattle 47 -122",
            "-40 N, 74 W",
            "40 N, -74 E",
            "-0 N, 74 W",
            "-40 S, 74 W",
        ] {
            assert_eq!(parse_lat_lon(t), None, "{t}");
        }
    }

    #[test]
    fn formats_round() {
        assert_eq!(format_lat_lon(40.7, -74.00000001), "40.7, -74");
        assert_eq!(format_lat_lon(-0.0000001, 2.5), "0, 2.5");
    }

    #[test]
    fn finds_layers_and_values() {
        let s = Session::new(crate::sample::world_project());
        let r = search(&s, "cities", 50);
        assert!(r.hits.iter().any(|h| matches!(h, Hit::Layer { name, .. } if name == "Cities")), "{r:?}");
        let r = search(&s, "Tokyo", 50);
        assert!(r.hits.iter().any(|h| matches!(h, Hit::Feature { value, .. } if value == "Tokyo")), "{r:?}");
        // A city in Togo is found by its country, and named.
        let r = search(&s, "togo", 50);
        assert!(r.hits.iter().any(|h| matches!(h, Hit::Feature { field, name: Some(_), .. } if field != "name")), "{r:?}");
        let r = search(&s, "48.85, 2.35", 50);
        assert_eq!(r.hits, vec![Hit::Coordinate { lon: 2.35, lat: 48.85 }]);
        // Two whole numbers may be a coordinate or values: both are listed.
        let r = search(&s, "10 20", 50);
        assert_eq!(r.hits.first(), Some(&Hit::Coordinate { lon: 20.0, lat: 10.0 }));
        // Lowercasing İ makes it longer, so a match isn't refused by its length.
        assert_eq!(rank_text("İstanbul", "i̇stanbul"), Some(0));
        assert!(search(&s, "   ", 50).hits.is_empty());
    }

    #[test]
    fn finds_tile_layers_without_bounds_or_visibility() {
        let mut s = Session::new(crate::Project::default());
        s.run(
            "map.addTiles",
            &json!({
                "url": "https://example.invalid/wms?BBOX={bbox-epsg-3857}",
                "name": "OSM-WMS", "overlay": true
            }),
        )
        .unwrap();
        s.run(
            "map.addTiles",
            &json!({
                "url": "https://example.invalid/{z}/{x}/{y}.png",
                "name": "OSM streets"
            }),
        )
        .unwrap();
        s.run("map.setTiles", &json!({"name": "OSM streets", "visible": false})).unwrap();
        let r = s.run("map.search", &json!({"query": "  oSm  "})).unwrap();
        assert_eq!(
            r["hits"],
            json!([
                {"kind": "tile", "index": 0, "label": "OSM-WMS", "overlay": true},
                {"kind": "tile", "index": 1, "label": "OSM streets", "overlay": false}
            ])
        );
        let r = s.run("map.search", &json!({"query": "OSM-WMS", "limit": 1})).unwrap();
        assert_eq!(r["hits"][0]["index"], 0);
        let before = s.map().camera;
        let e = s.run("map.search", &json!({"query": "OSM-WMS", "go": true})).unwrap_err();
        assert!(e.contains("doesn't say what it covers"), "{e}");
        assert_eq!(s.map().camera, before);
    }

    #[test]
    fn going_to_tile_hits_uses_their_bounds() {
        let mut s = Session::new(crate::Project::default());
        for (name, bounds) in [("Coverage west", [-20.0, -5.0, -10.0, 5.0]), ("Coverage east", [10.0, -5.0, 20.0, 5.0])] {
            s.run(
                "map.addTiles",
                &json!({
                    "url": format!("https://example.invalid/{}/{{z}}/{{x}}/{{y}}.png", name.replace(' ', "-")),
                    "name": name, "bounds": bounds, "overlay": true
                }),
            )
            .unwrap();
        }
        for (go, lon) in [(json!(true), 15.0), (json!(1), -15.0)] {
            s.run("map.search", &json!({"query": "Coverage", "go": go})).unwrap();
            let c = rustgis_geom::merc_to_lonlat(s.map().camera.center);
            assert!((c.x - lon).abs() < 1e-6 && c.y.abs() < 1e-6, "{c:?}");
            assert!(s.map().camera.res < 10_000.0, "{:?}", s.map().camera);
        }
    }

    #[test]
    fn retained_tile_hits_follow_reordering_and_reject_removed_layers() {
        let mut s = Session::new(crate::Project::default());
        for (name, bounds) in [("Coverage west", [-20.0, -5.0, -10.0, 5.0]), ("Coverage east", [10.0, -5.0, 20.0, 5.0])] {
            s.run(
                "map.addTiles",
                &json!({
                    "url": format!("https://example.invalid/{}/{{z}}/{{x}}/{{y}}.png", name.replace(' ', "-")),
                    "name": name, "bounds": bounds, "overlay": true
                }),
            )
            .unwrap();
        }
        let hit = search(&s, "Coverage east", LIMIT).hits.remove(0);
        s.run("map.setTiles", &json!({"name": "Coverage east", "move": "bottom"})).unwrap();
        go_to(&mut s, &hit).unwrap();
        let c = rustgis_geom::merc_to_lonlat(s.map().camera.center);
        assert!((c.x - 15.0).abs() < 1e-6, "{c:?}");
        s.run("map.removeTiles", &json!({"name": "Coverage east"})).unwrap();
        let e = go_to(&mut s, &hit).unwrap_err();
        assert!(e.contains("has changed; search again"), "{e}");
    }

    #[test]
    fn retained_tile_hit_resolves_past_the_limited_search_results() {
        let mut s = Session::new(crate::Project::default());
        for i in 0..rustgis_map::tiles::MAX_TILE_LAYERS - 1 {
            s.run(
                "map.addTiles",
                &json!({
                    "url": format!("https://example.invalid/filler-{i}/{{z}}/{{x}}/{{y}}.png"),
                    "name": format!("Coverage filler {i}"), "overlay": true,
                    "bounds": [-5.0, -5.0, 5.0, 5.0]
                }),
            )
            .unwrap();
        }
        s.run(
            "map.addTiles",
            &json!({
                "url": "https://example.invalid/target/{z}/{x}/{y}.png",
                "name": "Coverage target", "overlay": true,
                "bounds": [10.0, -5.0, 20.0, 5.0]
            }),
        )
        .unwrap();
        let hit = search(&s, "Coverage", LIMIT).hits.remove(0);
        s.run("map.setTiles", &json!({"name": "Coverage target", "move": "bottom"})).unwrap();
        let Hit::Tile { index, identity, .. } = &hit else {
            panic!("expected tile hit");
        };
        assert_eq!(super::super::tiles::index_of_identity(&s, identity, *index), Some(rustgis_map::tiles::MAX_TILE_LAYERS - 1));
        assert!(!search(&s, "Coverage", LIMIT).hits.iter().any(|h| matches!(h, Hit::Tile { name, .. } if name == "Coverage target")));
        go_to(&mut s, &hit).unwrap();
        let c = rustgis_geom::merc_to_lonlat(s.map().camera.center);
        assert!((c.x - 15.0).abs() < 1e-6, "{c:?}");
    }

    #[test]
    fn retained_dated_tile_hits_survive_time_url_changes() {
        let mut s = Session::new(crate::Project::default());
        s.run(
            "map.addTiles",
            &json!({
                "url": "https://example.invalid/template/{z}/{x}/{y}.png",
                "name": "Dated template", "bounds": [10.0, -5.0, 20.0, 5.0]
            }),
        )
        .unwrap();
        s.map_mut().tiles[0].time_url = Some("https://example.invalid/{date:YYYY}/{z}/{x}/{y}.png".into());
        s.map_mut().tiles[0].url = "https://example.invalid/2024/{z}/{x}/{y}.png".into();
        let template_hit = search(&s, "Dated template", LIMIT).hits.remove(0);
        s.map_mut().tiles[0].url = "https://example.invalid/2025/{z}/{x}/{y}.png".into();
        go_to(&mut s, &template_hit).unwrap();

        s.run(
            "map.addTiles",
            &json!({
                "url": "https://example.invalid/cube/2024/{z}/{x}/{y}.png",
                "name": "Dated cube", "bounds": [10.0, -5.0, 20.0, 5.0]
            }),
        )
        .unwrap();
        let cube = s.map_mut().tiles.get_mut(0).unwrap();
        cube.time_urls = vec![
            (2024.0, "https://example.invalid/cube/2024/{z}/{x}/{y}.png".into()),
            (2025.0, "https://example.invalid/cube/2025/{z}/{x}/{y}.png".into()),
        ];
        let cube_hit = search(&s, "Dated cube", LIMIT).hits.remove(0);
        s.map_mut().tiles[0].url = "https://example.invalid/cube/2025/{z}/{x}/{y}.png".into();
        go_to(&mut s, &cube_hit).unwrap();
    }

    #[test]
    fn alike_tile_hits_still_resolve() {
        let mut s = Session::new(crate::Project::default());
        s.run(
            "map.addTiles",
            &json!({
                "url": "https://example.invalid/twin/{z}/{x}/{y}.png",
                "name": "Twin", "bounds": [10.0, -5.0, 20.0, 5.0]
            }),
        )
        .unwrap();
        // The same layer twice: `map.addTiles` replaces it, but a project load only repairs each
        // layer and truncates the stack, duplicates and all, so two alike layers do occur.
        let twin = s.map().tiles[0].clone();
        s.map_mut().tiles.insert(0, twin);
        let hits = search(&s, "Twin", LIMIT).hits;
        assert_eq!(hits.len(), 2, "{hits:?}");
        for hit in &hits {
            let Hit::Tile { index, identity, .. } = hit else {
                panic!("expected a tile hit, got {hit:?}");
            };
            // Alike layers are told apart by where the row was listed, not left to go stale.
            assert_eq!(super::super::tiles::index_of_identity(&s, identity, *index), Some(*index));
            go_to(&mut s, hit).unwrap();
        }
        let c = rustgis_geom::merc_to_lonlat(s.map().camera.center);
        assert!((c.x - 15.0).abs() < 1e-6, "{c:?}");
    }

    #[test]
    fn tile_hits_tell_dated_sources_apart() {
        let mut s = Session::new(crate::Project::default());
        for i in 0..2 {
            s.run(
                "map.addTiles",
                &json!({
                    "url": format!("https://example.invalid/cube-{i}/2024/{{z}}/{{x}}/{{y}}.png"),
                    "name": "Coverage", "bounds": [10.0, -5.0, 20.0, 5.0]
                }),
            )
            .unwrap();
            // A dated cube: the current address is the slider's, the list is the source.
            let t = s.map_mut().tiles.get_mut(0).unwrap();
            t.time_urls = vec![(2024.0, format!("https://example.invalid/cube-{i}/{{z}}/{{x}}/{{y}}.png"))];
        }
        let hits = search(&s, "Coverage", LIMIT).hits;
        assert_eq!(hits.len(), 2, "{hits:?}");
        // Each identity names its own layer, even asked for from the other's place in the stack.
        for hit in &hits {
            let Hit::Tile { index, identity, .. } = hit else {
                panic!("expected a tile hit, got {hit:?}");
            };
            assert_eq!(super::super::tiles::index_of_identity(&s, identity, 1 - *index), Some(*index), "{hit:?}");
        }
    }

    #[test]
    fn going_to_a_feature_selects_it() {
        let mut s = Session::new(crate::sample::world_project());
        let v = search_cmd(&mut s, &json!({"query": "Tokyo", "go": true})).unwrap_or_default();
        assert!(v["hits"].as_array().is_some_and(|h| !h.is_empty()));
        assert!(s.map().layers.iter().any(|l| !l.selection.is_empty()));
        assert!(search_cmd(&mut s, &json!({"query": "zzqqxx-none", "go": true})).is_err());
        assert!(search_cmd(&mut s, &json!({"query": "Tokyo", "go": 999})).is_err());
        assert!(search_cmd(&mut s, &json!({"query": "Tokyo", "go": 0.0})).is_ok());
        let e = search_cmd(&mut s, &json!({"query": "Tokyo", "go": -1.5})).err().unwrap_or_default();
        assert!(e.starts_with("go is"), "{e}");
    }

    /// A lone point goes to the Point Scale setting, not to a neighbourhood (#2894); with none set,
    /// as before.
    #[test]
    fn going_to_a_lone_point_takes_the_point_scale() {
        let run = |scale: Option<f64>| {
            let mut s = Session::new(crate::sample::world_project());
            s.view_size = (1000.0, 700.0);
            s.set_point_scale(scale).unwrap();
            search_cmd(&mut s, &json!({"query": "Tokyo", "go": true})).unwrap();
            let at = s.map().layers.iter().find(|l| !l.selection.is_empty()).map(|l| l.rows_extent(l.selection.iter().copied()).center());
            (s, at.unwrap())
        };
        let (automatic, tokyo) = run(None);
        assert!(automatic.map().scale() > 10_000.0, "a neighbourhood: {}", automatic.map().scale());
        let (s, _) = run(Some(1000.0));
        let want = s.map().to_map(tokyo).unwrap();
        let center = s.map().camera.center;
        assert!((s.map().scale() - 1000.0).abs() < 0.5, "1:{}", s.map().scale());
        assert!((center.x - want.x).abs() < 1e-6 && (center.y - want.y).abs() < 1e-6, "{center:?} {want:?}");
    }

    /// One point layer, one feature, at lon/lat.
    fn one_point(s: &mut Session, lon: f64, lat: f64) -> u32 {
        let mut ds = rustgis_data::Dataset::new("Lone", rustgis_data::GeometryType::Point, Vec::new());
        ds.push(Some(rustgis_data::Geometry::Point(Coord::new(lon, lat))), Vec::new());
        crate::cmd::layer::add_dataset(s, ds)
    }

    #[test]
    fn zoom_to_selection_and_layer_take_a_lone_point_to_the_point_scale() {
        let mut s = Session::new(crate::sample::world_project());
        s.view_size = (1000.0, 700.0);
        s.set_point_scale(Some(2500.0)).unwrap();
        let id = one_point(&mut s, 10.0, 20.0);
        s.run("layer.zoomTo", &json!({"layer": id})).unwrap();
        assert!((s.map().scale() - 2500.0).abs() < 0.5, "layer: 1:{}", s.map().scale());
        s.run("map.zoomFull", &json!({})).unwrap();
        s.run("select.all", &json!({"layer": id})).unwrap();
        s.run("select.zoomTo", &json!({})).unwrap();
        assert!((s.map().scale() - 2500.0).abs() < 0.5, "selection: 1:{}", s.map().scale());
        // More than one place is fitted, not taken to the setting.
        s.run("map.zoomFull", &json!({})).unwrap();
        s.run("layer.zoomTo", &json!({"layer": ["Cities", "Lone"]})).unwrap();
        assert!(s.map().scale() > 100_000.0, "1:{}", s.map().scale());
    }

    #[test]
    fn the_point_scale_refuses_what_is_not_a_scale() {
        let mut s = Session::new(crate::sample::world_project());
        s.set_point_scale(Some(1000.0)).unwrap();
        for bad in [0.0, -5.0, 0.5, f64::NAN, f64::INFINITY, f64::NEG_INFINITY, f64::MAX, 2e9] {
            assert!(s.set_point_scale(Some(bad)).is_err(), "{bad}");
            assert_eq!(s.point_scale(), Some(1000.0), "{bad}");
        }
        s.set_point_scale(Some(1.0)).unwrap();
        s.set_point_scale(Some(1e9)).unwrap();
        s.set_point_scale(None).unwrap();
        assert_eq!(s.point_scale(), None);
    }

    #[test]
    fn a_point_the_map_cannot_show_leaves_the_view_and_says_so() {
        let mut s = Session::new(crate::sample::world_project());
        s.view_size = (1000.0, 700.0);
        s.set_point_scale(Some(1000.0)).unwrap();
        let before = s.map().camera;
        s.zoom_to_point(Coord::new(10.0, 89.0), &Extent::new(9.99, 88.99, 10.01, 89.01));
        assert_eq!(s.map().camera, before);
        assert!(s.notices.iter().any(|n| n.text.contains("beyond what the map's projection shows")), "{:?}", s.notices);
    }

    #[test]
    fn a_globe_keeps_the_neighbourhood() {
        let mut s = Session::new(crate::sample::world_project());
        s.view_size = (1000.0, 700.0);
        s.run("map.projection", &json!({"type": "globe"})).unwrap();
        s.set_point_scale(Some(1000.0)).unwrap();
        assert!(s.zoom_to_point(Coord::new(10.0, 20.0), &Extent::new(9.9, 19.9, 10.1, 20.1)));
        let mut automatic = Session::new(crate::sample::world_project());
        automatic.view_size = (1000.0, 700.0);
        automatic.run("map.projection", &json!({"type": "globe"})).unwrap();
        automatic.zoom_to(&Extent::new(9.9, 19.9, 10.1, 20.1));
        assert_eq!(s.map().camera, automatic.map().camera);
    }

    #[test]
    fn a_scale_the_camera_cannot_reach_is_said() {
        let mut s = Session::new(crate::sample::world_project());
        s.view_size = (1000.0, 700.0);
        s.set_point_scale(Some(1000.0)).unwrap();
        s.zoom_to_point(Coord::new(10.0, 20.0), &Extent::new(9.9, 19.9, 10.1, 20.1));
        assert!(!s.notices.iter().any(|n| n.text.contains("can't zoom")), "{:?}", s.notices);
        s.set_point_scale(Some(1e9)).unwrap();
        s.zoom_to_point(Coord::new(10.0, 20.0), &Extent::new(9.9, 19.9, 10.1, 20.1));
        assert!(s.notices.iter().any(|n| n.text.starts_with("The map can't zoom to 1:1000000000; it zoomed to 1:")), "{:?}", s.notices);
    }

    #[test]
    fn a_place_without_an_extent_goes_to_the_point_scale() {
        use crate::render::rustgis_tiles::geocode::Place;
        let place = |bbox| Place { name: "Here".into(), lon: 10.0, lat: 20.0, bbox };
        let mut s = Session::new(crate::sample::world_project());
        s.view_size = (1000.0, 700.0);
        s.set_point_scale(Some(1000.0)).unwrap();
        crate::cmd::geocode::go_to_place(&mut s, &place(None));
        assert!((s.map().scale() - 1000.0).abs() < 0.5, "1:{}", s.map().scale());
        crate::cmd::geocode::go_to_place(&mut s, &place(Some([9.0, 19.0, 11.0, 21.0])));
        assert!(s.map().scale() > 10_000.0, "1:{}", s.map().scale());
        // An extent too wide to fit is not a point: around it, as with Automatic.
        let wide = place(Some([-125.0, 25.0, -65.0, 50.0]));
        crate::cmd::geocode::go_to_place(&mut s, &wide);
        let mut automatic = Session::new(crate::sample::world_project());
        automatic.view_size = (1000.0, 700.0);
        crate::cmd::geocode::go_to_place(&mut automatic, &wide);
        assert_eq!(s.map().camera, automatic.map().camera);
    }

    /// Only Zoom To Selection, Zoom To Layer and a search take one point to the setting: Full
    /// Extent and the framing of a layer just added keep the neighbourhood, as before.
    #[test]
    fn full_extent_and_adding_a_layer_keep_the_neighbourhood_of_a_lone_point() {
        let frame = |scale: Option<f64>| {
            let mut s = Session::new(crate::Project::default());
            s.view_size = (1000.0, 700.0);
            s.set_point_scale(scale).unwrap();
            let id = one_point(&mut s, 10.0, 20.0);
            let added = s.map().camera;
            s.run("map.zoomFull", &json!({})).unwrap();
            let full = s.map().camera;
            (id, added, full)
        };
        let (_, added, full) = frame(None);
        let (_, set_added, set_full) = frame(Some(1000.0));
        assert_eq!(added, set_added, "adding the layer");
        assert_eq!(full, set_full, "Full Extent");
    }

    #[test]
    fn a_search_hit_that_is_a_one_point_layer_takes_the_point_scale() {
        let mut s = Session::new(crate::sample::world_project());
        s.view_size = (1000.0, 700.0);
        s.set_point_scale(Some(1000.0)).unwrap();
        one_point(&mut s, 10.0, 20.0);
        s.run("map.zoomFull", &json!({})).unwrap();
        let v = search_cmd(&mut s, &json!({"query": "Lone", "go": 0})).unwrap();
        assert_eq!(v["hits"][0]["kind"], "layer", "{v}");
        assert!((s.map().scale() - 1000.0).abs() < 0.5, "1:{}", s.map().scale());
    }

    #[test]
    fn a_projected_map_goes_to_the_point_scale_too() {
        for system in ["EPSG:2056", "EPSG:3857"] {
            let mut s = Session::new(crate::sample::world_project());
            s.view_size = (1000.0, 700.0);
            s.run("map.projection", &json!({"type": system})).unwrap();
            s.set_point_scale(Some(2000.0)).unwrap();
            let id = one_point(&mut s, 8.0, 47.0);
            s.run("map.zoomFull", &json!({})).unwrap();
            s.run("layer.zoomTo", &json!({"layer": id})).unwrap();
            assert!((s.map().scale() - 2000.0).abs() < 1.0, "{system}: 1:{}", s.map().scale());
        }
    }

    #[test]
    fn a_view_without_size_is_not_moved() {
        let mut s = Session::new(crate::sample::world_project());
        s.view_size = (0.0, 0.0);
        s.set_point_scale(Some(1000.0)).unwrap();
        let before = s.map().camera;
        assert!(!s.zoom_to_point(Coord::new(10.0, 20.0), &Extent::new(9.9, 19.9, 10.1, 20.1)));
        assert_eq!(s.map().camera, before);
    }
}
