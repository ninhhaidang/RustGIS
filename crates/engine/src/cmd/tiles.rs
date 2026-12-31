//! Home › Add › Basemap: web tile layers (XYZ/TMS/WMS raster tiles, vector tiles and
//! MapLibre styles) over the basemap.

use rustgis_map::effects::Blend;
use rustgis_map::planets;
use rustgis_map::tiles::{MAX_TILE_LAYERS, MAX_ZOOM, TileKind, TileLayer};
use rustgis_render::rustgis_tiles::cog::{self, Look};
use serde_json::{Value, json};

use super::{b, f, ps};
use crate::{CmdResult, CommandSpec as C, Session};

/// Durable-output parameter roles for tile commands: `legend` holds structured URL configuration.
const TILE_ROLES: &[crate::ParamRole] = &[crate::ParamRole { key: "legend", role: crate::Role::Configuration }];

/// Registers commands for tile-layer sources, drawing properties, coverage and celestial bodies.
pub fn commands() -> Vec<C> {
    vec![
        C::new("map.addTiles", "Add Tile Layer", "Home › Add", add).inputs(add_inputs).roles(TILE_ROLES).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Network)).param_effects(add_reach).params(
            r#"{"url": "https://…/{z}/{x}/{y}.png" | vector tiles ".pbf" | a TileJSON address (raster or vector: its tiles, zoom range and credit; Zoom To Layer goes to a raster one's bounds when the layer has none of its own) | MapLibre style.json (web address or .json file path) | a PMTiles archive (web address or file path) | an MBTiles file path, "kind"?: "raster"|"vector"|"style"|"pmtiles"|"mbtiles" (guessed from the url), "name"?: text, "bounds"?: [west, south, east, north] (longitude/latitude coverage, when known; it takes precedence over a raster TileJSON's own), "attribution"?: text, "minZoom"?: number, "maxZoom"?: number (tile addresses' zoom range: whole levels from 0 to 24, a value past them or between two taken as the nearest below with a notice, minZoom at most maxZoom; a TileJSON, style, archive or GeoTIFF gives its own, and they are ignored with a notice), "tileSize"?: 256|512 (1024 too for a WMS or map service asked for in Web Mercator by its tiles' box: their pictures are asked for that size), "singleImage"?: bool (a WMS or map service: one picture of the view instead of tiles, so symbols and labels aren't cut at tile edges; tiles on the globe, a tilted map or a projection the service doesn't offer; by default on for one, unless tileSize is given), "tms"?: bool (count rows from the south for a direct template; true is ignored with a notice for a TileJSON, style, archive or GeoTIFF. The default TileJSON and style scheme is XYZ), "subdomains"?: [text], "layers"?: [vector tile layer names, drawn in colours of their own: at most 64, each non-blank, of at most 200 bytes, without control characters], "styleLayers"?: [MapLibre style layers drawing vector tiles instead (their source is the tiles')], "flavour"?: "light"|"dark"|"white"|"grayscale"|"black" (a Protomaps vector PMTiles basemap from an address or desktop file; instead of layers or styleLayers, not with overlay or top), "opacity"?: 0–1, "blend"?: "normal"|"multiply"|"screen"|"add"|"overlay"|"softLight"|"hardLight"|"color"|"luminosity"|"darken"|"lighten"|"difference" (how it combines with what is beneath), "resampling"?: "nearest"|"bilinear" (picture tiles drawn at a size other than their own: each pixel a block, or blended, the default; a PMTiles or MBTiles archive whose header isn't read yet, as a web one's usually isn't, is refused it here: add it without resampling and set it through map.setTiles once it shows), "overlay"?: bool (on top of the map's layers, as every new layer goes; without it a basemap, under them; one with the same address and role is replaced when it has the same name or the same look), "top"?: bool (on top of the map's layers, as a layer added as data goes; by default an overlay's place), "replace"?: bool (removes the other tile basemaps, not overlays), "id"?: catalog id, "view"?: bool (a MapLibre style: go to the place, zoom, bearing and pitch its root properties give, once it loads), "zoom"?: false (a PMTiles or MBTiles archive: keep the view, not framed on its bounds), "start"?, "end"?: dates a url with date placeholders ({date:YYYY-MM-DD}, {YYYY}) spans, turning the time slider on (or, when it is on, setting its span), "unit"?, "interval"?, "dates"?: its steps (as in time.set), "legend"?: "the web address of its legend picture (PNG or JPEG)" | [address | {"url": address, "minScale"?: scale denominator, "maxScale"?: one (the scales it is for, from minScale up to below maxScale)}] (at most 16; the Layers pane shows the one for the map's scale under the layer; service.add gives a WMS or WMTS layer its service's), "connection"?: "the id of the saved web-service connection it comes from (as service.add): the tile layer records it, and its tiles are read with its login", "anonymous"?: bool (read without any saved login, S3 connection or implicit credentials: the tile layer is marked so and never takes a login), "mask"?: polygon layer|null (added already masked, as map.setTiles's mask; null or "" for none)}"#,
        ),
        C::new("map.removeTiles", "Remove Tile Layer", "Home › Add", remove).roles(&[]).effects(crate::policy::Effects::NONE)
            .params(r#"{"name"?: text, "index"?: number, "id"?: catalog id} (removes every tile layer when none is given)"#),
        C::new("map.setTiles", "Tile Layer Properties", "Home › Add", set).inputs(set_inputs).roles(TILE_ROLES).effects(crate::policy::Effects::NONE).param_effects(|p| {
            if sets_legend(p) { crate::policy::Effects::NONE.with(crate::policy::Effect::Network) } else { crate::policy::Effects::NONE }
        }).params(
            r#"{"name"?: text | "index"?: number (0 = top) | "id"?: catalog id, "visible"?: bool, "opacity"?: 0–1, "blend"?: "normal"|"multiply"|"screen"|"add"|"overlay"|"softLight"|"hardLight"|"color"|"luminosity"|"darken"|"lighten"|"difference", "resampling"?: "nearest"|"bilinear" (how picture tiles are drawn at a size other than their own: each pixel a block, or blended, the default), "move"?: "up"|"down"|"top"|"bottom" (past the next layer in the drawing order of all the map's layers, a feature or raster layer too), "to"?: number (its place in that order among the other layers, 0 = top; the Layers pane lists it), "rename"?: text, "bands"?: [red, green, blue] | [band] (a cloud-optimised GeoTIFF's bands shown, from 1; [] for its own), "range"?: [low, high] (the values shown from black to full colour; null: each band's 2nd–98th percentile), "dequantize"?: "aef" (AlphaEarth's quantised embeddings) | "none", "scaled"?: bool (a dated series' or data cube's values drawn in physical units, each band's scale and offset applied, or as stored; a fixed range is put in the new units, or refused when its bands' scales differ, its scale is negative, its dates are files of their own or its header isn't read yet; a range given with it is taken as is; not embeddings), "legend"?: as map.addTiles's, or null for none, "hiddenLayers"?: [source layer name] (vector tiles' source layers not drawn or identified, as map.tiles's sourceLayers names them; replaces the list, [] or null for none), "layers"?: [source layer name]|null (up to 64 names to draw in separate colours on a vector archive or template; null resets), "styleLayers"?: [MapLibre style layer]|null (vector tiles: replaces the style, overriding layers until reset with null; each layer draws from these tiles; omit either setting to keep it), "singleImage"?: bool (as map.addTiles's), "tileSize"?: 256|512|1024 (a WMS or map service asked for in Web Mercator: its tiles' size), "minZoom"?: 0–24 (not drawn zoomed out past it), "maxZoom"?: 0–24 (its finest tiles, drawn larger past it) (whole numbers, minZoom at most maxZoom; one given keeps the other; for tile addresses; a TileJSON, style, archive or GeoTIFF gives its own), "mask"?: polygon layer|null (drawn only inside its polygons, as layer.mask masks a feature or raster layer; null or "" for none)}"#,
        ),
        C::new("map.tiles", "Tile Layers", "Home › Add", |s, _| Ok(list(s, !s.policy_user()))).inputs(listing_inputs).roles(&[]).effects(crate::policy::Effects::NONE).view(),
        // As `layer.expand` for a layer's classes: what the pane shows, not an edit to undo.
        C::new("map.expandTiles", "Expand Tile Legend", "Layers", |s, p| {
            let i = find(s, p)?.ok_or("name or index is required")?;
            let on = b(p, "on");
            let t = s.map_mut().tiles.get_mut(i).ok_or("no tile layer at that index")?;
            t.expanded = on.unwrap_or(!t.expanded);
            Ok(json!({"index": i, "expanded": t.expanded}))
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .params(r#"{"name"?: text | "index"?: number (0 = top) | "id"?: catalog id, "on"?: bool (toggles when omitted)} — shows or hides a tile layer's legend and source layers under it in the Layers pane"#)
        .view(),
        // As `layer.select` for a map layer: what the pane shows, not an edit to undo.
        C::new("map.selectTiles", "Select Tile Layer", "Layers", select_tiles).roles(&[]).effects(crate::policy::Effects::NONE)
            .params(r#"{"name"?: text | "index"?: number (0 = top) | "id"?: catalog id} — picks a tile layer in the Layers pane, leaving no map layer active (picking one ends it): the Selected in Layers pop-up mode identifies it"#)
            .view(),
        C::new("map.extractTiles", "Extract PMTiles", "Layers", super::gp::extract::run)
            .roles(&[]).inputs(zoom_inputs)
            .effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Network).with(crate::policy::Effect::Files))
            .export("Extract PMTiles", super::gp::extract::work)
            .view()
            .params(r#"{"index"?: number (0 = top) | "name"?: text | "id"?: catalog id, "bounds": [west, south, east, north] in degrees, "minZoom": number, "maxZoom": number (whole levels 0–24 inclusive), "path": absolute .pmtiles destination (replaced if present) or a download file name in the browser} — Extract whole tiles touching the area from a remote PMTiles layer by byte ranges (at most 4096 addresses). Open the result with map.addTiles on desktop; the browser queues a download and opens PMTiles by URL only."#),
        C::new("map.zoomToTiles", "Zoom To Tile Layer", "Home › Add", zoom_to).roles(&[]).effects(crate::policy::Effects::NONE).inputs(zoom_inputs)
            .params(r#"{"name"?: text | "index"?: number (0 = top) | "id"?: catalog id} (advertised service bounds, or the bounds in a PMTiles archive or cloud-optimised GeoTIFF header)"#)
            .view(),
        C::new("map.body", "Celestial Body", "Home › Add", body).roles(&[]).effects(crate::policy::Effects::NONE).param_effects(|p| {
            if p.get("basemap").and_then(Value::as_bool) != Some(false) {
                crate::policy::Effects::NONE.with(crate::policy::Effect::Network)
            } else {
                crate::policy::Effects::NONE
            }
        }).params(
            r#"{"name"?: "earth"|"moon"|"mars"|"mercury"|"venus"|"io"|"europa"|"ganymede"|"callisto"|"titan"|"pluto"|"charon" (map.bodies lists them; default: the basemap's body), "basemap"?: a planetary basemap's id (default: the body's first; USGS Imagery on the Earth) | false (adds none, keeping the web basemaps but other bodies')}"#,
        ),
        C::new("map.bodies", "Celestial Bodies", "Home › Add", |s, _| Ok(bodies(s))).roles(&[]).effects(crate::policy::Effects::NONE).view(),
    ]
}

/// The bodies a map can be on, with their sizes and basemaps, and the one it is on.
fn bodies(s: &Session) -> Value {
    let list: Vec<Value> = rustgis_geom::BODIES
        .iter()
        .map(|b| {
            let maps: Vec<Value> = planets::basemaps_of(b.id).map(|m| json!({"id": m.id, "name": m.name})).collect();
            json!({"id": b.id, "name": b.name, "equatorialRadius": b.a, "meanRadius": b.mean_radius_m(), "basemaps": maps})
        })
        .collect();
    json!({"body": s.map().body().id, "bodies": list})
}

/// Moves the map to a celestial body: its size sets the map's distances, areas and scale, and
/// (unless `basemap` is false) one of its basemaps replaces the web basemaps.
fn body(s: &mut Session, p: &Value) -> CmdResult {
    // A local engineering drawing's map is in its own metres, on no body (#1971).
    if s.map().projection == rustgis_map::Projection::Engineering {
        return Err("a local engineering drawing's map is in its own metres, on no celestial body".into());
    }
    let keep = p.get("basemap").and_then(Value::as_bool) == Some(false);
    let basemap = match ps(p, "basemap") {
        Some(id) => Some(planets::basemap(id).ok_or_else(|| format!("no planetary basemap '{id}' (map.bodies lists them)"))?),
        None => None,
    };
    let body = match ps(p, "name") {
        Some(n) => rustgis_geom::Body::find(n).ok_or_else(|| {
            let ids: Vec<&str> = rustgis_geom::BODIES.iter().map(|b| b.id).collect();
            format!("unknown body '{n}' ({})", ids.join(", "))
        })?,
        None => rustgis_geom::Body::get(basemap.ok_or("name or basemap is required")?.body),
    };
    if let Some(m) = basemap.filter(|m| m.body != body.id) {
        return Err(format!("'{}' is a basemap of {}, not {}", m.id, rustgis_geom::Body::get(m.body).name, body.name));
    }
    let basemap = if keep {
        None
    } else {
        basemap.or_else(|| if body.is_earth() { Some(&planets::EARTH_BASEMAP) } else { planets::basemaps_of(body.id).next() })
    };
    let before = names(s);
    let m = s.map_mut();
    m.body = body.id.to_string();
    // Other bodies' basemaps always go (with `keep`, this body's and the Earth's web basemaps
    // stay). The default basemap below replaces the remaining web basemaps, keeping overlays.
    m.tiles.retain(|t| t.overlay || planets::basemap(&t.id).is_none_or(|b| keep && b.body == body.id));
    if let Some(b) = basemap {
        let tile = json!({"url": b.url, "kind": "raster", "name": format!("{} · {}", body.name, b.name), "attribution": b.attribution,
            "maxZoom": b.max_zoom, "tms": b.tms, "id": b.id, "replace": true});
        add(s, &tile)?;
    }
    legends_drop_gone(s, &before);
    Ok(json!({"body": body.id, "name": body.name, "meanRadius": body.mean_radius_m(), "basemap": basemap.map(|b| b.id)}))
}

/// The map's tile layers (index 0 on top), as `map.tiles` and `info.project` list them; `redact`
/// drops the credentials from their addresses.
pub(crate) fn list(s: &Session, redact: bool) -> Value {
    list_inner(s, redact, true)
}

/// The tile-layer inventory already held by the project, without opening an archive to discover
/// its internal source-layer names, together with how many archive layers were listed without
/// reading their metadata. Standalone agents use this when a listing would otherwise need
/// interactive approval that their transport cannot ask for.
pub(crate) fn list_without_archive_metadata(s: &Session, redact: bool) -> (Value, usize) {
    let skipped = listing_indices(s.map()).count();
    (list_inner(s, redact, false), skipped)
}

/// Fetch status wraps the reason in tile counts. Return only fixed recovery text,
/// never the surrounding diagnostic, which can contain private image details.
fn scoped_ee_error(message: &str) -> &'static str {
    use rustgis_render::rustgis_tiles::ee_maps::{EXPIRED, MAP_GONE, NOT_SIGNED_IN, REFUSED, SIGN_IN_CHANGED, TILE_REFUSED};
    [TILE_REFUSED, MAP_GONE, EXPIRED, NOT_SIGNED_IN, REFUSED, SIGN_IN_CHANGED]
        .into_iter()
        .find(|advice| message.contains(advice))
        .unwrap_or("Earth Engine tile request failed")
}

fn list_inner(s: &Session, redact: bool, archive_metadata: bool) -> Value {
    let picked = s.selected_tile();
    let shown = |address: &str| {
        if redact { crate::sources::redact_output(address) } else { crate::sources::strip_capabilities(address) }
    };
    Value::Array(
        s.map()
            .tiles
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let url = shown(&t.url);
                let mut o = json!({"index": i, "name": t.name, "id": t.id, "kind": t.kind.code(), "url": url, "visible": t.visible, "error": t.error,
                    "opacity": t.opacity, "blend": t.blend.code(), "resampling": sampling_code(t.resampling), "overlay": t.overlay, "attribution": t.attribution, "minZoom": t.min_zoom, "maxZoom": t.max_zoom});
                if t.error.is_none()
                    && let Some(error) = rustgis_render::rustgis_tiles::source::cached_zoom_error(&rustgis_render::tile_spec(t))
                {
                    o["error"] = json!(Session::redacted(&error).as_str());
                }
                // Non-blocking fetch failure when every recent visible tile failed (#4086), always
                // redacted so error text never leaks query keys or tokens. Only for a layer that
                // draws now: a hidden one fetches nothing, so its last failure would stay stale.
                if t.draws()
                    && let Some(fe) = rustgis_render::tile_fetch_error(t)
                {
                    o["fetchError"] = json!(Session::redacted(&fe).as_str());
                }
                // Its place in the drawing order: over this map layer, or (none) under them all.
                o["over"] = json!(s.map().tile_slot(t).and_then(|id| s.map().layer(id)).map(|l| l.name.clone()));
                // A layer its service draws on request: one picture of the view, or tiles of a
                // size (#1162).
                if t.on_request() {
                    o["singleImage"] = json!(t.single_image);
                    if t.sized_tiles() {
                        o["tileSize"] = json!(t.tile_size);
                    }
                }
                // Its legends, for a layer that has them, and whether they show in the Layers pane.
                if !t.legends.is_empty() {
                    let legends: Vec<_> = t
                        .legends
                        .iter()
                        .map(|l| rustgis_data::ogc::Legend { url: shown(&l.url), ..l.clone() })
                        .collect();
                    o["legends"] = json!(legends);
                    o["expanded"] = json!(t.expanded);
                }
                // A vector archive's source layers (once its header is in), and those switched off.
                if archive_metadata
                    && let Some(names) = rustgis_render::tile_source_layers(t)
                {
                    o["sourceLayers"] = json!(names);
                    o["expanded"] = json!(t.expanded);
                }
                if !t.hidden_layers.is_empty() {
                    o["hiddenLayers"] = json!(t.hidden_layers);
                }
                // What it shows of Earth Engine, which `ee.renew` asks for again (#5550).
                if let Some(source) = &t.earth_engine {
                    let whole = !redact && s.policy_user();
                    o["earthEngine"] = super::ee::listed(source, whole);
                    // Provider diagnostics can repeat asset IDs or coordinates from the recipe.
                    if !whole {
                        for key in ["error", "fetchError"] {
                            if let Some(message) = o.get(key).and_then(Value::as_str) {
                                o[key] = json!(scoped_ee_error(message));
                            }
                        }
                    }
                }
                // The polygon layer it shows only inside of (#2530).
                if let Some(mask) = &t.mask {
                    o["mask"] = json!(mask);
                }
                // Its colours changed (`layer.tone`, #5200).
                if let Some(tone) = &t.tone {
                    o["tone"] = super::effects::tone_json(tone);
                }
                // Picked in the Layers pane (`map.selectTiles`).
                if picked == Some(i) {
                    o["selected"] = json!(true);
                }
                o
            })
            .collect(),
    )
}

/// Refusing one picture of the view for a layer whose service doesn't draw on request.
const NOT_ON_REQUEST: &str = "singleImage is for a layer its service draws on request (a WMS, an ArcGIS map or image service)";

/// Adds a tile layer, allowing at most one second for archive metadata on the command thread.
pub(crate) fn add(s: &mut Session, p: &Value) -> CmdResult {
    add_with_metadata_wait(s, p, web_time::Duration::from_secs(1))
}

/// A new tile layer's `mask` (#2530), checked as map.setTiles checks it, before anything is added:
/// the polygon layer's own name, or `None` for none. Web tiles never join a local engineering
/// drawing's map (#1971), so the map they go to holds none of its polygon layers.
pub(crate) fn added_mask(s: &Session, p: &Value) -> Result<Option<String>, String> {
    let mask = super::effects::tile_mask(s.map(), p)?.flatten();
    if let Some(name) = &mask
        && s.map().projection == rustgis_map::Projection::Engineering
    {
        return Err(format!(
            "no polygon layer '{name}' on the map the tile layer goes to: web tiles don't share a map with a local engineering drawing"
        ));
    }
    Ok(mask)
}

/// Whether an Add Tile Layer or Add Service Layer call gives no mask (#2530), so its inputs name no
/// layer: they are the active and selected layers, as the call's were before it took one. An
/// Identify WMS Layer call names one only when it reads its tile layer's mask, on `map`.
pub(crate) fn binds_no_name(map: &rustgis_map::Map, id: &str, p: &Value) -> bool {
    match id {
        "map.addTiles" | "service.add" => match p.get("mask") {
            None | Some(Value::Null) => true,
            Some(Value::String(m)) => m.trim().is_empty(),
            Some(_) => false,
        },
        "identify.featureInfo" => !super::select::feature_info_reads_mask(map, p),
        _ => false,
    }
}

/// Binds the polygon layer a new tile layer's `mask` names (#2530), as map.setTiles binds it,
/// besides the active and selected layers an Add Tile Layer call is bound to without one.
pub(crate) fn add_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let mut inputs = super::Inputs::layers(std::iter::empty());
    inputs.uses_default = true;
    super::effects::tile_mask_inputs(input.map(), p, &mut inputs)?;
    Ok(inputs)
}

/// The executor and its source-reach selector accept the same explicit or guessed kind.
pub(crate) fn add_kind(p: &Value, url: &str) -> Result<TileKind, String> {
    match ps(p, "kind") {
        Some(k) => TileKind::from_code(k).ok_or_else(|| format!("unknown kind '{k}' (raster, vector, style, pmtiles or mbtiles)")),
        None => Ok(TileKind::guess(url)),
    }
}

/// Local archive additions read files even though the command also declares network reach.
pub(crate) fn add_reach(p: &Value) -> crate::policy::Effects {
    let Some(url) = ps(p, "url").map(str::trim) else { return crate::policy::Effects::NONE };
    match add_kind(p, url) {
        Ok(kind @ (TileKind::PmTiles | TileKind::MbTiles)) => tile_source_reach(&TileLayer::new("", kind, url)),
        Ok(TileKind::Style) if rustgis_map::tiles::is_local_style(url) => crate::policy::Effects::NONE.with(crate::policy::Effect::Files),
        _ => crate::policy::Effects::NONE,
    }
}

/// The file on this computer an Add Tile Layer call names, an archive or a style, which its
/// admission binds (#4005), as Add Data's binds its file: `None` for a web address or an upload.
/// It is spelled as its reader opens it: an archive's `file://` address as written, a style's
/// percent-decoded.
pub(crate) fn added_file(p: &Value) -> Option<std::path::PathBuf> {
    let url = ps(p, "url")?.trim();
    if url.is_empty() || !add_reach(p).contains(crate::policy::Effect::Files) {
        return None;
    }
    match add_kind(p, url) {
        Ok(TileKind::Style) => rustgis_data::address::local_file_path(url).ok().map(Into::into),
        _ => Some(url.strip_prefix("file://").unwrap_or(url).into()),
    }
}

/// Adds after a caller's header check; a zero wait avoids spending that caller's budget twice.
pub(crate) fn add_with_metadata_wait(s: &mut Session, p: &Value, metadata_wait: web_time::Duration) -> CmdResult {
    // Checked first: a refused mask adds nothing and activates no login.
    let mask = added_mask(s, p)?;
    let bound = crate::service_logins::request_params(s, p)?;
    let p = bound.as_ref();
    let raw_url = ps(p, "url").map(str::trim).filter(|u| !u.is_empty()).ok_or("url is required")?;
    let explicit_kind = match ps(p, "kind") {
        Some(k) => Some(TileKind::from_code(k).ok_or_else(|| format!("unknown kind '{k}' (raster, vector, style, pmtiles or mbtiles)"))?),
        None => None,
    };
    let mut decoded_template = None;
    let decoded_url =
        if rustgis_map::tiles::is_web(raw_url) && explicit_kind.is_none_or(|k| matches!(k, TileKind::Raster | TileKind::Vector)) {
            let inner = rustgis_data::login_address::inner(raw_url);
            let prefix = raw_url.get(..raw_url.len().saturating_sub(inner.len())).unwrap_or_default();
            rustgis_render::rustgis_tiles::template::decode_placeholders(inner).and_then(|decoded| {
                let candidate = format!("{prefix}{}", decoded.url);
                let kind = explicit_kind.unwrap_or_else(|| TileKind::guess(&candidate));
                matches!(kind, TileKind::Raster | TileKind::Vector).then(|| {
                    decoded_template = Some(decoded);
                    candidate
                })
            })
        } else {
            None
        };
    let url = decoded_url.as_deref().unwrap_or(raw_url);
    let kind = explicit_kind.unwrap_or_else(|| TileKind::guess(url));
    // A dated address (`{date:YYYY-MM-DD}`) follows the time slider, which the layer's span
    // (`start`, `end`) turns on when it is off.
    let dated = rustgis_data::time::is_template(url);
    if dated && !matches!(kind, TileKind::Raster | TileKind::Vector | TileKind::Cog) {
        return Err(crate::sources::message_with_address(
            url,
            &format!("dated addresses work for raster, vector and GeoTIFF tile layers, not {}", kind.code()),
        ));
    }
    let at = if dated { dated_start(s, p)? } else { 0.0 };
    let mut t = TileLayer::new(
        ps(p, "name").unwrap_or_default(),
        kind,
        if dated { rustgis_data::time::fill_template(url, at) } else { url.to_string() },
    );
    if let Some(bounds) = p.get("bounds").filter(|v| !v.is_null()) {
        let bounds = serde::Deserialize::deserialize(bounds).map_err(|_| "bounds must be [west, south, east, north]")?;
        if !rustgis_map::tiles::valid_bounds(&bounds) {
            return Err("bounds must be a finite, ordered geographic rectangle".into());
        }
        t.bounds = Some(bounds);
    }
    if dated {
        t.time_url = Some(url.to_string());
        t.time_at = at;
    }
    if let Some(a) = ps(p, "attribution") {
        t.attribution = a.to_string();
    }
    if kind != TileKind::Raster {
        t.max_zoom = 14;
    }
    // A zoom range: kept where the layer uses it, fitted to whole levels from 0 to MAX_ZOOM as a
    // loss (a QGIS project's or a service's range comes here too, so it isn't refused); said to be
    // ignored where the layer reads its own (#4088).
    let given = [("minZoom", f(p, "minZoom")), ("maxZoom", f(p, "maxZoom"))];
    let (mut zoom_fitted, mut zoom_ignored) = (None, None);
    let uses_template = takes_zoom_range(&t);
    if uses_template {
        let mut fitted = Vec::new();
        for (key, z) in given {
            let Some(z) = z else { continue };
            let level = z.clamp(0.0, f64::from(MAX_ZOOM)).trunc();
            if level != z {
                fitted.push(format!("{key} {z} as {level}"));
            }
            if key == "minZoom" {
                t.min_zoom = level as u8;
            } else {
                t.max_zoom = level as u8;
            }
        }
        // A layer that would never be drawn: refused, as map.setTiles refuses it.
        if t.min_zoom > t.max_zoom {
            let from = |(_, z): &(&str, Option<f64>)| if z.is_some() { "" } else { ", the default" };
            return Err(above_max((t.min_zoom, from(&given[0])), (t.max_zoom, from(&given[1]))));
        }
        if !fitted.is_empty() {
            zoom_fitted = Some(fitted.join(" and "));
        }
    } else {
        let ignored: Vec<&str> = given.iter().filter(|(_, z)| z.is_some()).map(|(key, _)| *key).collect();
        if !ignored.is_empty() {
            zoom_ignored = Some(format!("ignored {}: {ZOOM_OF_ITS_OWN}", ignored.join(" and ")));
        }
    }
    if let Some(n) = f(p, "tileSize") {
        t.tile_size = n.clamp(0.0, 4096.0) as u32;
    }
    t.tms = b(p, "tms").unwrap_or(false);
    t.overlay = b(p, "overlay").unwrap_or(false);
    if let Some(o) = f(p, "opacity") {
        t.opacity = o as f32;
    }
    if let Some(m) = blend(p)? {
        t.blend = m;
    }
    if let Some(r) = resampling(p)? {
        // A local archive is read first (as it is below anyway), so a picture one takes it at once.
        read_local_header(&t, metadata_wait);
        takes_resampling(&t)?;
        t.resampling = r;
    }
    // Vector tiles' layer names (an OGC API collection's), each drawn in a colour of its own.
    if let Some(names) = p.get("layers") {
        t.layers = named_layers(names)?;
    }
    // The tiles' own look: MapLibre style layers, as a JSON array or its text.
    let flavour = p.get("flavour").filter(|v| !v.is_null());
    if let Some(value) = flavour {
        if kind != TileKind::PmTiles || t.overlay || b(p, "top") == Some(true) {
            return Err("flavour needs a Protomaps PMTiles basemap, not an overlay or top layer".into());
        }
        if ["layers", "styleLayers"].iter().any(|key| p.get(key).is_some_and(|v| !v.is_null())) {
            return Err("choose flavour or supply layers or styleLayers, not both".into());
        }
        let name = value.as_str().ok_or("flavour must be a name")?;
        t.style_layers = rustgis_render::rustgis_tiles::protomaps::layers(name)?.to_string();
    } else if let Some(value) = p.get("styleLayers") {
        t.style_layers = style_layers(value)?;
    }
    if let Some(subs) = p.get("subdomains") {
        t.subdomains = match subs {
            Value::Array(a) => a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect(),
            Value::String(s) => s.chars().map(String::from).collect(),
            _ => Vec::new(),
        };
    }
    if let Some(id) = ps(p, "id") {
        t.id = id.to_string();
    }
    if let Some(v) = p.get("legend").filter(|v| !v.is_null()) {
        t.legends = legends(s, ps(p, "connection"), v)?;
    }
    t.mask = mask;
    let repairs = t.repair_counted()?;
    // A layer its service draws on request: one picture of the view, or tiles of the size given
    // (#1162). Added by its address as from its service: one picture unless tiles are asked for
    // (`singleImage: false`, or a tile size).
    match b(p, "singleImage") {
        Some(true) if !t.on_request() => return Err(NOT_ON_REQUEST.into()),
        Some(single) => t.single_image = single,
        None => t.single_image = t.on_request() && p.get("tileSize").is_none_or(Value::is_null),
    }
    if f(p, "tileSize").is_some() && t.sized_tiles() {
        t.size_tiles();
    }
    let replace = b(p, "replace").unwrap_or(false);
    let view = b(p, "view").unwrap_or(false);
    if view && t.kind != TileKind::Style {
        return Err("view is read from a MapLibre style's root properties; this is no style".into());
    }
    let url = t.url.clone();
    if flavour.is_some() {
        use rustgis_render::rustgis_tiles::{pmtiles, protomaps};
        // Use Add's single bounded header wait for local files. Never start a
        // network read here; the resolver checks late headers as they arrive.
        let header = || {
            #[cfg(not(target_arch = "wasm32"))]
            if pmtiles::is_local(&url) {
                return pmtiles::info_blocking(&url, metadata_wait).map(Some);
            }
            let anonymous = s.web_logins.is_anonymous() || crate::cmd::asks_anonymous(p);
            pmtiles::loaded_info(&crate::service_logins::fetch_url(anonymous, &url))
        };
        match t.open_guard.with(header) {
            Ok(Some(info)) => protomaps::check(&info)?,
            Ok(None) if replace && s.map().tiles.iter().any(|t| !t.overlay) => {
                return Err("add the Protomaps archive without replace first; its header has not been read yet".into());
            }
            Ok(None) => {}
            Err(e) => return Err(crate::sources::message_with_address(&url, &e)),
        }
    }
    // Web tiles are places on the globe, which a local engineering drawing's map has none of
    // (#1971): they go to a map of their own, said.
    let name = t.name.clone();
    super::navigate::map_for_system(s, rustgis_data::raster::Crs::LonLat, &name);
    let before = names(s);
    // The same address and role again replaces the old one; overlays survive basemap changes.
    // Two looks of one archive (Fields of the World's fields and density) are told apart by
    // their names: the same look, or the same name, replaces.
    let replaced = |o: &TileLayer| {
        o.url == t.url && o.kind == t.kind && o.overlay == t.overlay && (o.style_layers == t.style_layers || o.name == t.name)
    };
    let replaces_awaited = s.style_view.as_ref().is_some_and(|(o, _, on)| *on == s.map().instance_id() && replaced(o));
    let m = s.map_mut();
    if replace {
        m.tiles.retain(|o| o.overlay);
    }
    m.tiles.retain(|o| !replaced(o));
    if m.tiles.len() >= MAX_TILE_LAYERS {
        return Err(format!("a map holds at most {MAX_TILE_LAYERS} tile layers"));
    }
    // Overlays and data (an archive or GeoTIFF added as data) go on top of everything, the map's
    // layers too, as every new layer does (#808); basemaps go on top of the other basemaps,
    // under the map's layers and the overlays.
    let top = b(p, "top").unwrap_or(t.overlay);
    t.over = if top { m.layers.first().map(|l| l.id) } else { None };
    let at = if top { 0 } else { m.tiles.iter().position(|o| !o.overlay && o.over.is_none()).unwrap_or(m.tiles.len()) };
    let mut out = json!({"name": t.name, "kind": t.kind.code(), "index": at});
    if t.time_url.is_some() {
        out["url"] = json!(crate::sources::redact_output(&t.url));
        out["dated"] = json!(true);
    }
    // A file added as data (a catalog's archive, kept where the user put it, excepted) frames the
    // map on its bounds, PMTiles and MBTiles alike, whether it draws as a basemap or as data,
    // unless asked to leave the view ("zoom": false).
    let pmtiles = t.kind == TileKind::PmTiles && t.id.is_empty();
    let archive = pmtiles || (t.kind == TileKind::MbTiles && t.id.is_empty());
    let frame_tile = (view || (archive && b(p, "zoom") != Some(false))).then(|| t.clone());
    let repaired_name = t.name.clone();
    let tms_notice = ignored_tms(&t);
    m.tiles.insert(at, t);
    legends_drop_gone(s, &before);
    // A file's header is read now (natively), so a script's next command sees the map moved; a
    // file slower than a second to answer (a network mount) is framed when it does, as a web
    // address is, and one that can't be read says so when the layer draws.
    #[cfg(not(target_arch = "wasm32"))]
    if pmtiles && flavour.is_none() && rustgis_render::rustgis_tiles::pmtiles::is_local(&url) {
        // Its error, if any, is the layer's to report when it draws.
        let _ = rustgis_render::rustgis_tiles::pmtiles::info_blocking(&url, metadata_wait);
    }
    if archive && !pmtiles {
        let _ = rustgis_render::rustgis_tiles::mbtiles::info_ready(&url, metadata_wait);
    }
    // A style goes to the view it gives, an archive to its bounds, once read (see
    // follow_style_view); a catalog's archive leaves the map where it is. The latest requested
    // view supersedes an older pending one, so a slow earlier add cannot override it.
    if let Some(tile) = frame_tile {
        s.style_view = Some((tile, s.map().camera, s.map().instance_id()));
        let zoomed = follow_style_view(s, web_time::Duration::ZERO);
        if archive {
            out["zoomed"] = json!(zoomed);
        }
    } else if archive {
        // Nor on this archive's bounds once its header comes, asked for by the add it replaces.
        if replaces_awaited {
            s.style_view = None;
        }
        out["zoomed"] = json!(false);
    }
    if let Some(decoded) = decoded_template {
        s.notify(decoded.notice(&repaired_name), false);
    }
    // A value changed to the nearest level is a loss, so --strict sees it; a range ignored is not.
    if let Some(fitted) = zoom_fitted {
        s.notify_loss(
            rustgis_data::loss::LossCode::ChangedRepaired,
            crate::notice_text::NoticeText::format(
                "'{layer}': took {fitted} (zoom levels are whole numbers from 0 to {max})",
                [("layer", repaired_name.clone().into()), ("fitted", fitted.into()), ("max", MAX_ZOOM.to_string().into())],
            ),
        );
    }
    if let Some(notice) = zoom_ignored {
        s.notify(format!("'{repaired_name}': {notice}"), false);
    }
    if let Some(notice) = tms_notice {
        s.notify(notice, false);
    }
    for notice in crate::project::tile_notices(repairs, &repaired_name) {
        s.say_read(notice);
    }
    Ok(out)
}

/// Whether a tile layer's own zoom range decides the tiles it asks for and the zooms it is drawn
/// at (#4088): a layer of tile addresses. A TileJSON, a style, an archive and a GeoTIFF take
/// theirs from what they read: a vector TileJSON's source is made from its address alone, and a
/// raster one's range replaces the layer's when it is read.
pub fn takes_zoom_range(t: &TileLayer) -> bool {
    match t.kind {
        TileKind::Raster => !rustgis_render::rustgis_tiles::template::is_tilejson(&t.url),
        TileKind::Vector => t.url.contains("{z}"),
        TileKind::Style | TileKind::PmTiles | TileKind::MbTiles | TileKind::Cog => false,
    }
}

/// The layer's TMS option only applies to direct templates, including after a project is reopened.
pub(crate) fn ignored_tms(t: &TileLayer) -> Option<String> {
    if !t.tms || takes_zoom_range(t) {
        return None;
    }
    let why = match t.kind {
        TileKind::Raster | TileKind::Vector | TileKind::Style => "for a TileJSON or style. The default scheme is XYZ.",
        _ => "because this layer does not use a tile address template.",
    };
    Some(format!("'{}': ignored tms {why}", t.name))
}

/// Why a layer has no zoom range of its own to set.
const ZOOM_OF_ITS_OWN: &str = "a TileJSON, a style, a PMTiles or MBTiles archive and a GeoTIFF give their own zoom range";

const NO_ZOOM_RANGE: &str = "minZoom and maxZoom are for a layer of tile addresses: a TileJSON, a style, a PMTiles or MBTiles archive and a GeoTIFF give their own zoom range";

/// The refusal of a zoom range that would draw nothing.
/// Each end with where it came from when it wasn't given (", the default", ", the layer's").
fn above_max((min, min_from): (u8, &str), (max, max_from): (u8, &str)) -> String {
    format!("minZoom ({min}{min_from}) is above maxZoom ({max}{max_from}): the layer would never be drawn")
}

/// A zoom level for setting or extracting tiles: a whole number from 0 to [`MAX_ZOOM`], or refused.
pub(super) fn zoom_level(p: &Value, key: &str) -> Result<Option<u8>, String> {
    match p.get(key).filter(|v| !v.is_null()) {
        None => Ok(None),
        Some(v) => v
            .as_f64()
            .filter(|z| z.fract() == 0.0 && (0.0..=f64::from(MAX_ZOOM)).contains(z))
            .map(|z| Some(z as u8))
            .ok_or_else(|| format!("{key} is a whole number from 0 to {MAX_ZOOM}")),
    }
}

/// Whether a raster layer's coverage is the `bounds` of the TileJSON document its address names
/// (#3760). The one test `extent_of`, `coverage_reach` and the layer menu's Zoom To Layer share.
pub fn coverage_in_tilejson(t: &TileLayer) -> bool {
    t.kind == TileKind::Raster && rustgis_render::rustgis_tiles::template::is_tilejson(&t.url)
}

/// What a tile layer covers, from service metadata or an archive/GeoTIFF header.
/// `None` while a header is still being read.
fn extent_of(t: &TileLayer) -> Result<Option<rustgis_geom::Extent>, String> {
    use rustgis_render::rustgis_tiles::{mbtiles, pmtiles};
    let _guard = t.open_guard.enter();
    let bounds = match (t.bounds, t.kind) {
        (Some(bounds), _) => Some(bounds),
        (None, TileKind::PmTiles) => {
            pmtiles::info(&crate::service_logins::fetch_url(t.reads_anonymously(&t.url), &t.url))?.map(|i| i.bounds)
        }
        (None, TileKind::MbTiles) => mbtiles::info_ready(&t.url, web_time::Duration::ZERO)?.map(|i| i.bounds),
        (None, TileKind::Cog) => cog::info(&crate::service_logins::fetch_url(t.reads_anonymously(&t.url), &t.url))?.map(|i| i.bounds),
        // A raster TileJSON address (#3760): its document's `bounds`.
        (None, TileKind::Raster) if coverage_in_tilejson(t) => {
            // Read as the layer's own addresses are: an anonymous layer's document is an anonymous
            // read, which no saved S3 connection or login can sign.
            rustgis_render::rustgis_tiles::source::tilejson_bounds(&crate::service_logins::fetch_url(t.reads_anonymously(&t.url), &t.url))
                .map_err(|e| format!("{}: {e}", t.name))?
        }
        _ => return Err(format!("{}: a {} doesn't say what it covers", t.name, t.kind.label().to_lowercase())),
    };
    let Some([w, so, e, n]) = bounds else { return Ok(None) };
    let ok = [w, so, e, n].iter().all(|v| v.is_finite()) && w < e && so < n;
    let e = rustgis_geom::Extent::new(w.max(-180.0), so.max(-85.06), e.min(180.0), n.min(85.06));
    if !ok || e.is_empty() {
        return Err(format!("{}: no usable geographic bounds are known", t.name));
    }
    Ok(Some(e))
}

/// Whether an extent is (nearly) the whole world: a world archive added leaves the map where it is.
fn whole_world(e: &rustgis_geom::Extent) -> bool {
    e.width() >= 350.0 && e.height() >= 160.0
}

fn zoom_to(s: &mut Session, p: &Value) -> CmdResult {
    let i = find(s, p)?.ok_or("give the tile layer's name or index")?;
    let e = zoom_to_index(s, i)?;
    Ok(json!({"bounds": [e.min_x, e.min_y, e.max_x, e.max_y]}))
}

/// Zooms to the same bounds from the Layers pane or a search hit.
pub(super) fn zoom_to_index(s: &mut Session, i: usize) -> Result<rustgis_geom::Extent, String> {
    let t = s.map().tiles.get(i).ok_or("no tile layer at that index")?;
    let e = extent_of(t)?.ok_or_else(|| format!("{}: still being read; try again in a moment", t.name))?;
    s.zoom_to(&e);
    Ok(e)
}

/// The tile layer a retained search hit names: the match nearest the stack position the hit was
/// listed at, so layers that are wholly alike (the same one added twice) still resolve. Zero
/// matches mean the layer has gone.
pub fn index_of_identity(s: &Session, identity: &super::search::TileIdentity, near: usize) -> Option<usize> {
    s.map().tiles.iter().enumerate().filter(|(_, tile)| identity.matches(tile)).map(|(i, _)| i).min_by_key(|i| i.abs_diff(near))
}

/// The date a dated tile layer starts at: the time slider's step. Its `start` (and `end`,
/// `unit`, `interval` or `dates`) set the slider up, turning it on when it is off. Should a later
/// check of the layer fail, the session restores the project, the slider with it (tested).
fn dated_start(s: &mut Session, p: &Value) -> Result<f64, String> {
    let keys = ["start", "end", "unit", "interval", "dates"];
    let mut given: serde_json::Map<String, Value> = keys.iter().filter_map(|k| p.get(*k).map(|v| (k.to_string(), v.clone()))).collect();
    if given.is_empty() {
        return s
            .map()
            .time
            .as_ref()
            .map(|t| t.current)
            .ok_or_else(|| "this address has dates: give its start (and end), or turn the time slider on first".to_string());
    }
    // Steps by what the address changes by: a day for `{date:YYYY-MM-DD}`, a year for `{YYYY}`.
    if !given.contains_key("unit")
        && let Some(u) = ps(p, "url").and_then(rustgis_data::time::template_unit)
    {
        given.insert("unit".into(), json!(u.code()));
    }
    super::time::set(s, &Value::Object(given))?;
    Ok(s.map().time.as_ref().map_or(0.0, |t| t.current))
}

/// The most passes made waiting for a style to load (each waits for the fetches under way).
const STYLE_WAITS: usize = 8;

/// The tile layer whose own view the map waits to move to ([`follow_style_view`]), when it still
/// does: the map hasn't moved, and the layer is still there.
///
/// Framing depends on the source and advertised bounds, not its display settings or name.
/// Same-URL layers with the same bounds have the same framing; a distinct overlay cannot
/// replace the requested bounds, and opacity/visibility/order edits do not lose the request.
pub(super) fn awaited_view(input: &impl super::InputSource) -> Option<&TileLayer> {
    let context = input.input_context();
    let (pending, camera, on) = context.session.style_view.as_ref()?;
    let map = context.map();
    if map.instance_id() != *on || map.camera != *camera {
        return None;
    }
    map.tiles.iter().find(|t| t.kind == pending.kind && t.url == pending.url && t.bounds == pending.bounds && t.id == pending.id)
}

/// Moves the map to the view in the root properties of the style added with `"view": true`
/// once it has loaded, and frames an archive on its bounds, unless the map has moved since,
/// waiting up to `wait` for it (natively; the browser loads between frames). True when the map
/// moved.
pub(crate) fn follow_style_view(s: &mut Session, wait: web_time::Duration) -> bool {
    // Moved (panned, a bookmark) while the style loaded, the map stays where it was put.
    let Some(t) = awaited_view(s).cloned() else {
        s.style_view = None;
        return false;
    };
    let url = t.url.clone();
    let wait = if cfg!(target_arch = "wasm32") { web_time::Duration::ZERO } else { wait };
    if matches!(t.kind, TileKind::PmTiles | TileKind::MbTiles) {
        return follow_archive(s, &t, wait);
    }
    let start = web_time::Instant::now();
    let mut passes = 0;
    let view = loop {
        match rustgis_render::style_view(&t) {
            Ok(Some(v)) => break v,
            Ok(None) if passes < STYLE_WAITS && start.elapsed() < wait => {
                rustgis_render::rustgis_tiles::cache::wait(wait.saturating_sub(start.elapsed()));
                passes += 1;
            }
            Ok(None) => return false,
            Err(e) => {
                s.style_view = None;
                s.notify(crate::sources::message_with_address(&url, &e), true);
                return false;
            }
        }
    };
    s.style_view = None;
    if view.is_empty() {
        return false;
    }
    let center = view.center.map(|[lon, lat]| rustgis_geom::Coord::new(lon, lat));
    match super::navigate::go_to_view(s, center, view.zoom, view.bearing, view.pitch) {
        Ok(()) => true,
        Err(e) => {
            s.notify(crate::sources::message_with_address(&url, &e), true);
            false
        }
    }
}

/// Frames the map on an archive (a PMTiles or MBTiles file) added (see [`follow_style_view`]) once
/// its header is read, unless it covers the whole world. Unreadable, it stays where it is: the
/// layer says why when it draws.
fn follow_archive(s: &mut Session, t: &TileLayer, wait: web_time::Duration) -> bool {
    let start = web_time::Instant::now();
    let mut passes = 0;
    let e = loop {
        match extent_of(t) {
            Ok(Some(e)) => break e,
            Ok(None) if passes < STYLE_WAITS && start.elapsed() < wait => {
                rustgis_render::rustgis_tiles::cache::wait(wait.saturating_sub(start.elapsed()));
                passes += 1;
            }
            Ok(None) => return false,
            Err(_) => {
                s.style_view = None;
                return false;
            }
        }
    };
    s.style_view = None;
    if whole_world(&e) {
        return false;
    }
    s.zoom_to(&e)
}

/// The tile layer a command names by `index`, `name` or `id`.
pub(crate) fn find(input: &impl super::InputSource, p: &Value) -> Result<Option<usize>, String> {
    let context = input.input_context();
    let tiles = &context.map().tiles;
    if let Some(i) = f(p, "index") {
        let i = (i >= 0.0 && i.fract() == 0.0).then_some(i as usize).filter(|i| *i < tiles.len());
        return i.map(Some).ok_or_else(|| "no tile layer at that index".to_string());
    }
    if let Some(n) = ps(p, "name") {
        return tiles.iter().position(|t| t.name.eq_ignore_ascii_case(n.trim())).map(Some).ok_or_else(|| format!("no tile layer '{n}'"));
    }
    if let Some(id) = ps(p, "id") {
        return tiles.iter().position(|t| t.id == id).map(Some).ok_or_else(|| format!("no tile layer '{id}'"));
    }
    Ok(None)
}

/// Exact source and routing state, kept private and charged to the planner's existing size limit.
/// Inline style layers change drawing, not the tile source, and are deliberately not copied here.
fn tile_source_state(t: &TileLayer) -> Value {
    json!({
        "name":t.name,"id":t.id,"kind":t.kind.code(),"url":t.url,"bounds":t.bounds,
        "connection":t.connection,"anonymous":t.anonymous,"subdomains":t.subdomains,
        "minZoom":t.min_zoom,"maxZoom":t.max_zoom,"tileSize":t.tile_size,"tms":t.tms,
        "singleImage":t.single_image,"layers":t.layers,"hiddenLayers":t.hidden_layers,
        "timeUrl":t.time_url,"timeUrls":t.time_urls,"timePublic":t.time_public,"timeAt":t.time_at,"timeHidden":t.time_hidden,
        "legends":t.legends,"visible":t.visible,"opacity":t.opacity,"error":t.error.is_some(),
        "overlay":t.overlay,"over":t.over
    })
}

/// Binds the executor's chosen tile before its coverage header can be read.
fn zoom_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let i = find(input, p)?.ok_or("give the tile layer's name or index")?;
    Ok(tile_inputs(input.map(), [i]))
}

/// Freezes only the selected tile routes, with their stack positions and owning map.
pub(crate) fn tile_inputs(map: &rustgis_map::Map, indices: impl IntoIterator<Item = usize>) -> super::Inputs {
    let mut inputs = super::Inputs::layers(std::iter::empty());
    inputs.maps.push(map.instance_id());
    let tiles: Vec<_> = indices
        .into_iter()
        .filter_map(|i| {
            map.tiles.get(i).map(|tile| {
                inputs.review_places.push(crate::sources::redact(&tile.url));
                json!({"index":i,"tile":tile_source_state(tile)})
            })
        })
        .collect();
    inputs.state = json!({"map":map.instance_id(),"tiles":tiles});
    inputs
}

/// Archive names in the returned list need metadata even when their bounds are already known.
fn listing_indices(map: &rustgis_map::Map) -> impl Iterator<Item = usize> + '_ {
    map.tiles.iter().enumerate().filter(|(_, t)| matches!(t.kind, TileKind::PmTiles | TileKind::MbTiles)).map(|(i, _)| i)
}

/// Listing source-layer names asks archive metadata for every archive, even with known bounds.
pub(crate) fn listing_inputs(input: &super::InputContext<'_>, _: &Value) -> Result<super::Inputs, String> {
    Ok(tile_inputs(input.map(), listing_indices(input.map())))
}

/// Binds the property target and archive routes read for the returned listing.
fn set_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let i = find(input, p)?.ok_or("name or index is required")?;
    let mut indices: Vec<_> = listing_indices(input.map()).collect();
    if !indices.contains(&i) {
        indices.push(i);
    }
    let mut inputs = tile_inputs(input.map(), indices);
    super::effects::tile_mask_inputs(input.map(), p, &mut inputs)?;
    Ok(inputs)
}

/// An uploaded MBTiles archive is already in memory; only unwrapped local archives read files.
/// Anonymous S3 and saved-login wrappers retain network reach even if their payload is malformed.
pub(crate) fn tile_source_reach(t: &TileLayer) -> crate::policy::Effects {
    use crate::policy::{Effect, Effects};
    use rustgis_render::rustgis_tiles::{mbtiles, s3};
    if t.kind == TileKind::MbTiles && mbtiles::is_upload(&t.url) {
        Effects::NONE
    } else if t.kind == TileKind::Style && rustgis_map::tiles::is_local_style(&t.url) {
        // A style file on this computer (#2388) is read, and the tiles it names fetched.
        Effects::NONE.with(Effect::Files).with(Effect::Network)
    } else if matches!(t.kind, TileKind::PmTiles | TileKind::MbTiles)
        && !s3::split_anonymous(&t.url).1
        && rustgis_map::tiles::is_local_archive(&t.url)
    {
        Effects::NONE.with(Effect::Files)
    } else {
        Effects::NONE.with(Effect::Network)
    }
}

/// Mirrors `extent_of`: advertised bounds and kinds without a coverage reader do no I/O.
pub(crate) fn metadata_reach(input: &impl super::InputSource, p: &Value) -> crate::policy::Effects {
    let context = input.input_context();
    let tile = find(&context, p).ok().flatten().and_then(|i| context.map().tiles.get(i));
    tile.map_or(crate::policy::Effects::NONE, coverage_reach)
}

/// Coverage is read only when it was not supplied by the service or project.
pub(crate) fn coverage_reach(t: &TileLayer) -> crate::policy::Effects {
    if t.bounds.is_none() && (coverage_in_tilejson(t) || matches!(t.kind, TileKind::PmTiles | TileKind::MbTiles | TileKind::Cog)) {
        tile_source_reach(t)
    } else {
        crate::policy::Effects::NONE
    }
}

/// Archive source-layer names come from metadata rather than the stored geographic bounds.
pub(crate) fn listing_reach(map: &rustgis_map::Map) -> crate::policy::Effects {
    listing_indices(map)
        .filter_map(|i| map.tiles.get(i))
        .fold(crate::policy::Effects::NONE, |reach, tile| reach.union(tile_source_reach(tile)))
}

/// Whether `map.setTiles` attaches or replaces legend URLs (as opposed to leaving them alone or
/// clearing them with `null`, `""` or `[]`).
pub(crate) fn sets_legend(p: &Value) -> bool {
    match p.get("legend") {
        None | Some(Value::Null) => false,
        Some(Value::String(s)) => !s.trim().is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(_) => true,
    }
}

/// Setting a COG look checks its header, setting a legend adds network URLs, and the command's
/// returned list also reads archive names.
pub(crate) fn set_reach(input: &super::InputContext<'_>, p: &Value) -> crate::policy::Effects {
    let mut reach = listing_reach(input.map());
    if sets_legend(p) {
        reach = reach.with(crate::policy::Effect::Network);
    }
    if matches!(cog_look(p), Ok(Some(_)))
        && let Some(tile) = find(input, p).ok().flatten().and_then(|i| input.map().tiles.get(i))
        && tile.kind == TileKind::Cog
    {
        reach = reach.union(tile_source_reach(tile));
    }
    reach
}

/// Retains raw tile routes alongside the map and ordinary layers consumed by an export.
/// Only separately redacted addresses enter its public review; private state is never a label.
pub(crate) fn render_inputs(map: &rustgis_map::Map) -> super::Inputs {
    let mut inputs = super::Inputs::layers(map.layers.iter().map(|layer| (map, layer)));
    inputs.maps.push(map.instance_id());
    inputs.reach = render_reach(map);
    inputs.state = json!({"map":map.instance_id(),"tiles":map.tiles.iter().map(tile_source_state).collect::<Vec<_>>()});
    for tile in map.tiles.iter().filter(|t| t.draws() && t.opacity > 0.0) {
        inputs.review_places.push(crate::sources::redact(&tile.url));
        inputs.review_places.extend(tile.legends.iter().map(|l| crate::sources::redact(&l.url)));
    }
    if let Some(url) = terrain_tiles(map) {
        inputs.state["terrain"] = json!(url);
        inputs.review_places.push(crate::sources::redact(url));
    }
    inputs
}

/// The address a map's terrain reads its heights from, when they come as elevation tiles: a
/// tilted frame fetches them as it fetches a tile layer's.
pub(super) fn terrain_tiles(map: &rustgis_map::Map) -> Option<&str> {
    match &map.view.terrain.as_ref()?.source {
        rustgis_map::view::TerrainSource::Tiles { url, .. } => Some(url),
        rustgis_map::view::TerrainSource::Layer(_) => None,
    }
}

/// Source reach of a map's terrain: elevation tiles come from the network, a DEM layer's
/// heights are the layer's own.
pub(crate) fn terrain_reach(map: &rustgis_map::Map) -> crate::policy::Effects {
    let reach = crate::policy::Effects::NONE;
    if terrain_tiles(map).is_some() { reach.with(crate::policy::Effect::Network) } else { reach }
}

/// Source reach of tiles a referenced map draws, including their web legend pictures and the
/// elevation tiles of its terrain. The map's built-in basemap is a drawn palette and has no
/// external source.
pub(crate) fn render_reach(map: &rustgis_map::Map) -> crate::policy::Effects {
    map.tiles.iter().fold(terrain_reach(map), |reach, tile| reach.union(render_tile_reach(tile)))
}

/// A resolved frame's tile uses the same drawing and source rules as an ordinary map export.
pub(crate) fn render_tile_reach(tile: &TileLayer) -> crate::policy::Effects {
    if !(tile.draws() && tile.opacity > 0.0) {
        return crate::policy::Effects::NONE;
    }
    let reach = tile_source_reach(tile);
    if tile.legends.is_empty() { reach } else { reach.with(crate::policy::Effect::Network) }
}

/// Picks a tile layer in the Layers pane: the only one picked, with no map layer active.
fn select_tiles(s: &mut Session, p: &Value) -> CmdResult {
    let i = find(s, p)?.ok_or("name or index is required")?;
    s.set_layer_selection(Vec::new(), None);
    for (j, t) in s.map_mut().tiles.iter_mut().enumerate() {
        t.selected = j == i;
    }
    Ok(json!({"index": i}))
}

/// The names of the active map's tile layers, for [`legends_drop_gone`].
pub(crate) fn names(s: &Session) -> Vec<String> {
    s.map().tiles.iter().map(|t| t.name.clone()).collect()
}

/// Legends follow the tile layers of the names `before` that the active map no longer has, replaced
/// by another basemap, as they do one removed ([`super::layer::legends_follow_layer`], which leaves
/// alone a name the map still has).
pub(crate) fn legends_drop_gone(s: &mut Session, before: &[String]) {
    for name in before {
        super::layer::legends_follow_layer(s, name, None);
    }
}

fn remove(s: &mut Session, p: &Value) -> CmdResult {
    match find(s, p)? {
        Some(i) => {
            let t = s.map_mut().tiles.remove(i);
            super::layer::legends_follow_layer(s, &t.name, None);
            Ok(json!({"removed": [t.name]}))
        }
        None => {
            let gone: Vec<String> = s.map_mut().tiles.drain(..).map(|t| t.name).collect();
            for n in &gone {
                super::layer::legends_follow_layer(s, n, None);
            }
            Ok(json!({"removed": gone}))
        }
    }
}

/// The `blend` mode a command gives, if any.
fn blend(p: &Value) -> Result<Option<Blend>, String> {
    ps(p, "blend").map(|m| Blend::from_code(m).ok_or_else(|| format!("unknown blend mode '{m}'"))).transpose()
}

/// Whether opening this repaired tile converts it to a raster, outside the retained-tile cap.
pub(crate) fn cog_tile_is_raster(t: &TileLayer) -> bool {
    let (file, look) = cog::split(&t.url);
    t.kind == TileKind::Cog
        && t.time_url.is_none()
        && t.time_urls.is_empty()
        && !look.aef
        && !look.cube
        && !rustgis_data::time::is_template(file)
}

/// Turns a map's plain COG tile layers into raster layers read in place, each where it was drawn,
/// with its name, visibility, opacity, blend, look, connection and anonymity: those of projects saved before GeoTIFFs read
/// in place were raster layers, and those `map.addTiles` (kind `cog`) still adds, as a project or
/// a map file opens, and then only: a tile layer added this session stays one until then (a
/// plain GeoTIFF is one kind of layer, however it was added; what a tile layer had that a raster
/// layer hasn't is said once, see `Session::notice_landed_rasters`). A dated series, a data cube's
/// files and AlphaEarth's embeddings stay tile layers.
pub(crate) fn cog_tiles_to_rasters(m: &mut rustgis_map::Map, mut say: impl FnMut(String)) -> usize {
    use rustgis_map::raster::RasterLayer;
    // Capture unambiguous theme matches before removing any tile so removing one cannot make a
    // shared tile name look unique for another.
    let mut themed = m.all_theme_tile_records();
    let mut dropped_theme_entries = 0usize;
    let mut i = 0;
    while let Some(t) = m.tiles.get(i) {
        if !cog_tile_is_raster(t) {
            i += 1;
            continue;
        }
        let records = if i < themed.len() { themed.remove(i) } else { Vec::new() };
        let t = m.tiles.remove(i);
        // The later scan covers only the layers that stay tiles.
        if let Some(text) = ignored_tms(&t) {
            say(text);
        }
        let (file, look) = cog::split(&t.url);
        // What a raster layer hasn't, said once the project is open (see
        // `Session::notice_landed_rasters`).
        let plain = rustgis_map::TileLayer::new(&t.name, TileKind::Cog, file);
        let mut dropped = Vec::new();
        if !t.legends.is_empty() {
            dropped.push("legend");
        }
        if (t.min_zoom, t.max_zoom) != (plain.min_zoom, plain.max_zoom) {
            dropped.push("zoom range");
        }
        if t.bounds.is_some() {
            dropped.push("bounds");
        }
        if t.overlay {
            dropped.push("overlay");
        }
        // Read with the project's other rasters read in place (see `project::read_in_place`), in
        // its look once it lands.
        // In the units it was drawn in (#3955): its range is in them.
        let rl = RasterLayer::unread_in_place(file)
            .with_anonymous(t.anonymous)
            .with_look(address_look(&look))
            .with_scaled(look.scaled)
            .from_tiles_dropping(dropped);
        // A name another layer has: numbered, as a layer added is.
        let mut name = t.name.clone();
        let mut nth = 1;
        while m.layer_by_name(&name).is_some() {
            nth += 1;
            name = format!("{} ({nth})", t.name);
        }
        let id = m.add_raster(name, rl);
        // Map themes record it as the layer it now is.
        dropped_theme_entries += m.follow_tile_to_layer(&t.name, &records, id);
        if let Some(l) = m.layer_mut(id) {
            l.visible = t.visible;
            l.transparency = (1.0 - t.opacity.clamp(0.0, 1.0)) * 100.0;
            l.blend = t.blend;
            // One that changes nothing isn't kept; one out of range is, and is said as a raster's is.
            l.tone = t.tone.clone().filter(rustgis_map::effects::Tone::shows);
            // Read again through the saved connection it came from, as the tile layer was; one an
            // anonymous plugin command added takes no saved login, as before.
            l.connection = t.connection.clone();
            l.anonymous = t.anonymous;
            // Its credit, the layer's own and whole: it stands in for the file's. A layer keeps a
            // credit of any length it is given by a file, as a project keeps a hand-edited one; one
            // too long for the credit line is left out of it and said there.
            let credit = t.attribution.trim();
            if !credit.is_empty() {
                l.credit = Some(credit.to_string());
            }
        }
        // Just over the layer it was drawn over, in its group; under them all without one.
        let group = t.over.and_then(|o| m.group_of(o).map(|g| g.id));
        if m.place_layer(id, group, t.over).is_err() {
            let _ = m.place_layer(id, None, None);
        }
    }
    dropped_theme_entries
}

/// The look a COG tile layer's address keeps (see [`Look`]) as a raster layer's: its bands, one
/// grey or three as red, green and blue, and its fixed range. A COG tile layer becomes a raster
/// layer read in place with it.
pub(crate) fn address_look(look: &Look) -> rustgis_map::raster::AddressLook {
    rustgis_map::raster::AddressLook { bands: look.bands.clone(), range: look.range.map(|(lo, hi)| (f64::from(lo), f64::from(hi))) }
}

/// A change of a COG layer's look a command asks for (`bands`, `range`, `dequantize`, `scaled`),
/// applied to the look it has; `None` when it asks for none.
fn cog_look(p: &Value) -> Result<Option<Box<dyn Fn(Look) -> Look>>, String> {
    // `scaled` null asks for nothing (a script's unused key), as `b` reads it.
    if ["bands", "range", "dequantize"].iter().all(|k| p.get(*k).is_none()) && p.get("scaled").is_none_or(Value::is_null) {
        return Ok(None);
    }
    let bands: Option<Vec<usize>> = match p.get("bands") {
        None => None,
        Some(Value::Array(a)) => {
            let b: Option<Vec<usize>> = a.iter().map(|v| v.as_u64().filter(|b| (1..=65_535).contains(b)).map(|b| b as usize - 1)).collect();
            match b {
                Some(b) if matches!(b.len(), 0 | 1 | 3) => Some(b),
                _ => return Err("bands is [red, green, blue] or [band], each from 1".into()),
            }
        }
        Some(_) => return Err("bands is [red, green, blue] or [band], each from 1".into()),
    };
    let range: Option<Option<(f32, f32)>> = match p.get("range") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(Value::Array(a)) => match (a.first().and_then(Value::as_f64), a.get(1).and_then(Value::as_f64), a.len()) {
            // Finite as the 32-bit values kept, not only as given.
            (Some(lo), Some(hi), 2) if (lo as f32).is_finite() && (hi as f32).is_finite() && (hi as f32) > (lo as f32) => {
                Some(Some((lo as f32, hi as f32)))
            }
            _ => return Err("range is [low, high], low below high".into()),
        },
        Some(_) => return Err("range is [low, high], low below high".into()),
    };
    let aef = match ps(p, "dequantize") {
        None => None,
        Some("aef") => Some(true),
        Some("none") => Some(false),
        Some(other) => return Err(format!("unknown dequantize '{other}' (aef or none)")),
    };
    let scaled = b(p, "scaled");
    Ok(Some(Box::new(move |old: Look| Look {
        bands: bands.clone().unwrap_or(old.bands),
        range: range.unwrap_or(old.range),
        aef: aef.unwrap_or(old.aef),
        cube: old.cube,
        scaled: scaled.unwrap_or(old.scaled),
    })))
}

/// `new`, a COG layer's look changed from `old`, with the range `old` had put in `new`'s units
/// when it changes between stored values and physical units ([`Look::scaled`], #3955) and the
/// command gives no range of its own: through the scale and offset of the bands shown, which
/// must be one for them all, as one range is (none: the range is the same). Refused when that
/// can't be: embeddings in physical units (they are dequantised from their stored values), a
/// header not read yet, bands scaled apart, a range that doesn't hold once put through.
fn in_new_units(url: &str, dated: bool, p: &Value, old: &Look, mut new: Look) -> Result<Look, String> {
    if new.aef && new.scaled && !(old.aef && old.scaled) {
        return Err(
            "embeddings are dequantised from their stored values, so they can't be drawn in physical units: give scaled false".into()
        );
    }
    let Some((lo, hi)) = new.range.filter(|_| new.scaled != old.scaled && p.get("range").is_none()) else { return Ok(new) };
    let to = new.scaled;
    let refused = |why: &str| format!("its range {lo} to {hi} can't be put in the new units, as {why}: give a range with scaled {to}");
    // Each date's file has its own header, only the one shown read: one range can't be put for all.
    if dated {
        return Err(refused("its dates are files of their own, whose scales may differ"));
    }
    let info = match cog::info(url) {
        Ok(Some(info)) => info,
        Ok(None) => return Err(refused("its GeoTIFF's header isn't read yet")),
        Err(e) => return Err(refused(&format!("its GeoTIFF's header couldn't be read ({e})"))),
    };
    let scaled = Look { scaled: true, ..new.clone() };
    let mut scalings = info.scalings(&scaled, &info.colour(&scaled)).into_iter();
    let first = scalings.next().flatten();
    if scalings.any(|s| s != first) {
        return Err(refused("the bands shown have different scales and offsets"));
    }
    let Some(s) = first else { return Ok(new) };
    // Its low end would be the high one: the same range turned round draws the greys reversed.
    if s.scale < 0.0 {
        return Err(refused("its scale is negative, which would turn its greys round"));
    }
    let put = |v: f32| if new.scaled { s.apply(v, false).0 } else { ((f64::from(v) - s.offset) / s.scale) as f32 };
    let (a, b) = (put(lo), put(hi));
    let (a, b) = (a.min(b), a.max(b));
    if !(a.is_finite() && b.is_finite() && b > a) {
        return Err(refused("it doesn't hold as 32-bit numbers once put through the scale"));
    }
    new.range = Some((a, b));
    Ok(new)
}

/// A legend given to `map.addTiles` or `map.setTiles`: an address, or a list of addresses and
/// `{url, minScale?, maxScale?}` (the scales each is for). Each must be a web address; a scale
/// that isn't a positive number is none. A login wrapper in it must be this session's own (or is
/// bound to `connection`): another session's token never gives this one its credential.
fn legends(s: &mut Session, connection: Option<&str>, v: &Value) -> Result<Vec<rustgis_data::ogc::Legend>, String> {
    use rustgis_data::ogc::{Legend, MAX_LEGENDS};
    let bad = || "legend must be a web address, or a list of addresses and {url, minScale?, maxScale?}".to_string();
    let mut one = |v: &Value| -> Result<Legend, String> {
        let mut legend = match v {
            Value::String(url) => Legend { url: url.clone(), ..Legend::default() },
            Value::Object(o) => {
                let url = o.get("url").and_then(Value::as_str).ok_or_else(bad)?;
                let scale = |k: &str| o.get(k).and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())));
                Legend { url: url.to_string(), min_scale: scale("minScale"), max_scale: scale("maxScale") }
            }
            _ => return Err(bad()),
        };
        // A wrapper must be this session's own (checked on the trimmed text the layer keeps).
        legend.url = legend.url.trim().to_string();
        if rustgis_data::login_address::is_wrapper(&legend.url) {
            legend.url = crate::service_logins::request(s, connection.filter(|c| !c.trim().is_empty()), &legend.url)?;
        }
        // Kept as a tile layer keeps it, or refused: an address the layer wouldn't keep.
        rustgis_map::tiles::checked_legends([legend.clone()]).pop().ok_or_else(|| {
            crate::sources::shortened_message_with_address(
                &legend.url,
                200,
                &format!("a legend is a web address (http or https) of at most {} bytes", rustgis_map::tiles::MAX_LEGEND_URL),
            )
        })
    };
    let list = match v {
        Value::Array(list) if list.len() <= MAX_LEGENDS => list.iter().map(one).collect::<Result<Vec<_>, _>>()?,
        Value::Array(_) => return Err(format!("a tile layer has at most {MAX_LEGENDS} legends")),
        v => vec![one(v)?],
    };
    Ok(list)
}

/// The style as kept in a project. An explicit empty array draws nothing; null restores
/// the named layers or, without those, the default look.
fn style_layers(value: &Value) -> Result<String, String> {
    match value {
        Value::String(text) => rustgis_map::tiles::checked_style_layers(text),
        Value::Array(_) => rustgis_map::tiles::checked_style_layers(&value.to_string()),
        Value::Null => Ok(String::new()),
        _ => Err("styleLayers is a JSON array of MapLibre style layers".into()),
    }
}

/// A replacement must survive `TileLayer::sanitize` exactly, including order and spelling.
fn named_layers(value: &Value) -> Result<Vec<String>, String> {
    if value.is_null() {
        return Ok(Vec::new());
    }
    let names = value.as_array().ok_or("layers is a list of vector tile source layer names")?;
    if names.len() > rustgis_map::tiles::MAX_NAMED_LAYERS {
        return Err(format!("layers takes at most {} names", rustgis_map::tiles::MAX_NAMED_LAYERS));
    }
    names
        .iter()
        .map(|name| {
            name.as_str()
                .filter(|n| rustgis_map::tiles::valid_named_layer(n))
                .map(str::to_string)
                .ok_or_else(|| "layers takes non-blank names of at most 200 bytes without control characters".to_string())
        })
        .collect()
}

/// Only layers drawn by `archive_style` or `vector_style` take an inline look.
fn takes_style(t: &TileLayer, names: Option<&[String]>, style: Option<&str>) -> Result<(), String> {
    // Never wait on metadata during replay. Refuse an override on a known picture
    // archive (it would prevent reload), but always let the user remove one.
    let setting = names.is_some_and(|n| !n.is_empty()) || style.is_some_and(|s| !s.is_empty());
    if !matches!(t.kind, TileKind::Vector | TileKind::PmTiles | TileKind::MbTiles)
        || (setting && matches!(t.open_guard.with(|| rustgis_render::tile_draws_pictures(t)), Ok(Some(true))))
    {
        return Err("layers and styleLayers are for vector tiles, not picture tiles or a style document".into());
    }
    if t.kind == TileKind::Vector && !t.url.contains("{z}") && names.is_some_and(|n| !n.is_empty()) {
        return Err("layers needs a vector tile template or archive; use styleLayers for TileJSON".into());
    }
    Ok(())
}

/// The `hiddenLayers` a command gives, if any: a list of names (null for none).
fn hidden_layers(p: &Value) -> Result<Option<Vec<String>>, String> {
    use rustgis_map::tiles::{MAX_SOURCE_LAYERS, checked_source_layers};
    let bad = || "hiddenLayers is a list of source layer names".to_string();
    match p.get("hiddenLayers") {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(Vec::new())),
        Some(Value::Array(names)) if names.len() > MAX_SOURCE_LAYERS => Err(format!("at most {MAX_SOURCE_LAYERS} hidden source layers")),
        Some(Value::Array(names)) => {
            let names: Vec<&str> = names.iter().map(Value::as_str).collect::<Option<_>>().ok_or_else(bad)?;
            Ok(Some(checked_source_layers(names)))
        }
        Some(_) => Err(bad()),
    }
}

/// A resampling as the `resampling` parameter names it.
fn sampling_code(r: rustgis_map::raster::Resampling) -> &'static str {
    match r {
        rustgis_map::raster::Resampling::Nearest => "nearest",
        rustgis_map::raster::Resampling::Bilinear => "bilinear",
    }
}

/// Refused for a layer that draws vector shapes: there are no pictures to resample.
const NOT_PICTURES: &str = "resampling is for a layer of picture tiles, not vector tiles or a style";

/// Refused for an archive whose header isn't read yet: it may hold vector tiles.
const NOT_KNOWN_YET: &str =
    "this archive is still being read: add it without resampling, then set its resampling with map.setTiles once it shows on the map";

/// Refused unless `t` is known to draw pictures: a vector layer, style or archive draws shapes,
/// and an archive not read yet might (a setting it would ignore isn't kept).
fn takes_resampling(t: &TileLayer) -> Result<(), String> {
    match rustgis_render::tile_draws_pictures(t) {
        Ok(Some(true)) => Ok(()),
        Ok(Some(false)) => Err(NOT_PICTURES.into()),
        Ok(None) => Err(NOT_KNOWN_YET.into()),
        Err(e) => Err(format!("resampling can't be set: the archive couldn't be read ({e})")),
    }
}

/// Reads a local archive's header, waiting up to `wait`, so what it holds is known (natively; a
/// web address and the browser's files are read as they draw).
fn read_local_header(t: &TileLayer, wait: web_time::Duration) {
    let _guard = t.open_guard.enter();
    #[cfg(not(target_arch = "wasm32"))]
    match t.kind {
        TileKind::PmTiles if rustgis_render::rustgis_tiles::pmtiles::is_local(&t.url) => {
            // Its error, if any, is reported when the setting is refused or the layer draws.
            let _ = rustgis_render::rustgis_tiles::pmtiles::info_blocking(&t.url, wait);
        }
        TileKind::MbTiles => {
            let _ = rustgis_render::rustgis_tiles::mbtiles::info_ready(&t.url, wait);
        }
        _ => {}
    }
    #[cfg(target_arch = "wasm32")]
    let _ = (t, wait);
}

/// The `resampling` parameter: how the layer's pictures are drawn at a size other than their own.
pub(crate) fn resampling(p: &Value) -> Result<Option<rustgis_map::raster::Resampling>, String> {
    match p.get("resampling") {
        None | Some(Value::Null) => Ok(None),
        // A name with no letters (blank, or separators alone, which `from_name` drops) names none.
        Some(Value::String(name)) => Some(name.trim())
            .filter(|n| n.chars().any(char::is_alphanumeric))
            .and_then(rustgis_map::raster::Resampling::from_name)
            .map(Some)
            .ok_or_else(|| format!("unknown resampling '{name}': nearest or bilinear")),
        Some(_) => Err("resampling is \"nearest\" or \"bilinear\"".into()),
    }
}

fn set(s: &mut Session, p: &Value) -> CmdResult {
    let i = find(s, p)?.ok_or("name or index is required")?;
    let mode = blend(p)?;
    let sampling = resampling(p)?;
    let look = cog_look(p)?;
    let names = p.get("layers").map(named_layers).transpose()?;
    let style = p.get("styleLayers").map(style_layers).transpose()?;
    if names.is_some() || style.is_some() {
        takes_style(s.map().tiles.get(i).ok_or("no tile layer at that index")?, names.as_deref(), style.as_deref())?;
    }
    // Before the legends are prepared: a refused name must leave no login activated.
    let rename = ps(p, "rename")
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .map(|r| super::within("rename", "a tile layer's name", r, 120))
        .transpose()?;
    let mut new_legends = match p.get("legend") {
        None => None,
        Some(Value::Null) => Some(Vec::new()),
        Some(v) => Some(legends(s, None, v)?),
    };
    // A plain legend address of a layer that recorded a logged-in connection reads through it,
    // as the layer's own address does.
    if let Some(connection) = s.map().tiles.get(i).map(|t| t.connection.clone()).filter(|c| !c.is_empty()) {
        for legend in new_legends.iter_mut().flatten() {
            legend.url = crate::service_logins::bind_logged_in(s, &connection, &legend.url)?;
        }
    }
    let hidden = hidden_layers(p)?;
    let (min_zoom, max_zoom) = (zoom_level(p, "minZoom")?, zoom_level(p, "maxZoom")?);
    let mask = super::effects::tile_mask(s.map(), p)?;
    let old_name = s.map().tiles.get(i).map(|t| t.name.clone());
    let m = s.map_mut();
    let Some(t) = m.tiles.get_mut(i) else { return Err("no tile layer at that index".into()) };
    // Refused before anything changes.
    if look.is_some() && t.kind != TileKind::Cog {
        return Err("bands, range, dequantize and scaled are for a cloud-optimised GeoTIFF's layer".into());
    }
    if hidden.as_ref().is_some_and(|h| !h.is_empty()) && matches!(t.kind, TileKind::Raster | TileKind::Cog) {
        return Err("hiddenLayers is for vector tiles' source layers".into());
    }
    if sampling.is_some() {
        takes_resampling(t)?;
    }
    // A zoom range: the one given, the other end kept (#4088).
    let zooms = match (min_zoom, max_zoom) {
        (None, None) => None,
        _ if !takes_zoom_range(t) => return Err(NO_ZOOM_RANGE.into()),
        (given_min, given_max) => {
            let (min, max) = (given_min.unwrap_or(t.min_zoom), given_max.unwrap_or(t.max_zoom));
            if min > max {
                let kept = |given: Option<u8>| if given.is_some() { "" } else { ", the layer's" };
                return Err(above_max((min, kept(given_min)), (max, kept(given_max))));
            }
            Some((min, max))
        }
    };
    let single = b(p, "singleImage");
    if single == Some(true) && !t.on_request() {
        return Err(NOT_ON_REQUEST.into());
    }
    let side = match p.get("tileSize").filter(|v| !v.is_null()) {
        None => None,
        Some(v) => match v.as_f64().filter(|n| [256.0, 512.0, 1024.0].contains(n)) {
            Some(n) if t.sized_tiles() => Some(n as u32),
            Some(_) => return Err("tileSize is for a WMS or map service layer asked for in Web Mercator".into()),
            None => return Err("tileSize is 256, 512 or 1024".into()),
        },
    };
    let new_url = match look {
        Some(look) => {
            let _guard = t.open_guard.enter();
            let fetch = crate::service_logins::fetch_url(t.reads_anonymously(&t.url), &t.url);
            let old = cog::split(&t.url).1;
            let dated = t.time_url.is_some() || t.time_urls.iter().any(|(_, u)| cog::split(u).0 != cog::split(&t.url).0);
            let new = in_new_units(&fetch, dated, p, &old, look(old.clone()))?;
            // Bands the file hasn't (when its header is in): said, not shown as its own look.
            if let Ok(Some(info)) = cog::info(&fetch)
                && let Some(b) = new.bands.iter().find(|b| **b >= info.layout.bands)
            {
                return Err(format!("the GeoTIFF has {} bands, not {}", info.layout.bands, b.saturating_add(1)));
            }
            Some(cog::with_look(&t.url, &new))
        }
        None => None,
    };
    if let Some(v) = b(p, "visible") {
        t.visible = v;
    }
    if let Some(single) = single {
        t.single_image = single;
    }
    if let Some(side) = side {
        t.tile_size = side;
        t.size_tiles();
    }
    if let Some((min, max)) = zooms {
        (t.min_zoom, t.max_zoom) = (min, max);
    }
    if let Some(l) = new_legends {
        t.legends = l;
    }
    if let Some(h) = hidden {
        t.hidden_layers = h;
    }
    if let Some(names) = names {
        t.layers = names;
    }
    if let Some(style) = style {
        t.style_layers = style;
    }
    if let Some(o) = f(p, "opacity") {
        t.opacity = if o.is_finite() { o.clamp(0.0, 1.0) as f32 } else { 1.0 };
    }
    if let Some(m) = mode {
        t.blend = m;
    }
    if let Some(r) = sampling {
        t.resampling = r;
    }
    if let Some(mask) = mask {
        t.mask = mask;
    }
    if let Some(r) = rename {
        t.name = r;
    }
    if let Some(url) = new_url {
        // A dated layer keeps the look at every date: its template takes it too, and a data
        // cube's file of each date (the slider would bring the old look back at the next step).
        let look = cog::split(&url).1;
        if let Some(template) = t.time_url.as_mut() {
            *template = cog::with_look(template, &look);
        }
        for (_, u) in &mut t.time_urls {
            *u = cog::with_look(u, &look);
        }
        t.url = url;
    }
    let new_name = t.name.clone();
    // Map themes record tile layers by name: theirs follows.
    if let Some(old) = old_name.as_deref().filter(|o| *o != new_name) {
        m.follow_tile_rename(i, old);
    }
    // In the drawing order of all the map's layers: past the next layer, a map layer too (#808).
    match (ps(p, "move"), p.get("to").filter(|v| !v.is_null())) {
        (Some(_), Some(_)) => return Err("give move or to, not both".into()),
        (Some(mv), None) => {
            m.move_tile(i, mv)?;
        }
        (None, Some(to)) => {
            let to = to.as_u64().ok_or("to is a place in the drawing order: a whole number, 0 at the top")?;
            m.place_tile(i, usize::try_from(to).unwrap_or(usize::MAX))?;
        }
        (None, None) => {}
    }
    // Legends that leave it out follow it to its new name.
    if let Some(old) = old_name.filter(|o| *o != new_name) {
        super::layer::legends_follow_layer(s, &old, Some(&new_name));
    }
    Ok(list(s, !s.policy_user()))
}

#[cfg(test)]
mod tests {
    use crate::{Project, Session};
    use serde_json::json;

    #[test]
    fn protomaps_basemaps_keep_their_look_through_replacement_undo_and_reopen() {
        let url = "https://example.org/world.pmtiles";
        let mut s = Session::new(Project::default());
        s.run("map.addTiles", &json!({"url":url,"name":"Atlas","flavour":"light","zoom":false})).unwrap();
        let light = s.map().tiles[0].style_layers.clone();
        assert!(!s.map().tiles[0].overlay);
        s.run("map.addTiles", &json!({"url":url,"name":"Atlas","flavour":"dark","zoom":false})).unwrap();
        assert_eq!(s.map().tiles.len(), 1);
        assert_ne!(s.map().tiles[0].style_layers, light);
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(s.map().tiles[0].style_layers, light);
        let text = serde_json::to_string(&s.project).unwrap();
        let mut reopened = Session::new(Project::default());
        reopened.run("project.openText", &json!({"text": text})).unwrap();
        assert_eq!(reopened.map().tiles[0].style_layers, light);
        for mut bad in [
            json!({"flavour":"midnight"}),
            json!({"flavour":true}),
            json!({"flavour":"light","overlay":true}),
            json!({"flavour":"white","layers":["water"]}),
            json!({"flavour":"white","styleLayers":[]}),
            json!({"flavour":"black","top":true}),
            json!({"flavour":"dark","kind":"vector"}),
        ] {
            bad["url"] = json!(url);
            bad["replace"] = json!(true);
            assert!(s.run("map.addTiles", &bad).is_err(), "{bad}");
            assert_eq!(s.map().tiles[0].style_layers, light);
        }
    }

    #[test]
    fn protomaps_checks_the_archive_before_replacing_a_working_basemap() {
        use rustgis_render::rustgis_tiles::pmtiles;
        let mut s = Session::new(Project::default());
        let original = "https://example.org/{z}/{x}/{y}.png";
        s.run("map.addTiles", &json!({"url":original})).unwrap();
        let add = |s: &mut Session, url: &str| s.run("map.addTiles", &json!({"url":url,"replace":true,"flavour":"white"}));
        assert!(add(&mut s, "https://unread.invalid/world.pmtiles").unwrap_err().contains("without replace"));
        let dir = std::env::temp_dir().join(format!("rustgis-basemap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = |name: &str| dir.join(format!("{name}.pmtiles")).display().to_string();
        let file = |name: &str, metadata| {
            let archive = pmtiles::NewArchive {
                tile_type: pmtiles::TileType::Mvt,
                gzipped_tiles: false,
                bounds: [-180.0, -85.0, 180.0, 85.0],
                metadata,
            };
            let url = path(name);
            std::fs::write(&url, pmtiles::write(vec![(0, 0, 0, vec![1])], &archive).unwrap()).unwrap();
            url
        };
        let other = file(
            "openmaptiles",
            json!({"vector_layers":[{"id":"water"},{"id":"landcover"},{"id":"landuse"},
            {"id":"transportation"},{"id":"building"},{"id":"place"},{"id":"boundary"}]}),
        );
        assert!(add(&mut s, &other).unwrap_err().contains("use Automatic"));
        assert!(add(&mut s, &path("missing")).is_err());
        assert_eq!(s.map().tiles.len(), 1);
        assert_eq!(s.map().tiles[0].url, original);
        let unlisted = file("unlisted", json!({}));
        add(&mut s, &unlisted).unwrap();
        assert_eq!(s.map().tiles[0].url, unlisted);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// `map.addTiles` takes the layer names `map.setTiles` takes, and refuses the rest (#6176).
    #[test]
    fn adding_tiles_refuses_layer_names_the_project_could_not_keep() {
        let mut s = Session::new(Project::default());
        for bad in [
            json!(1),
            json!("parks"),
            json!(["parks", null]),
            json!([" "]),
            json!(["a\nb"]),
            json!(["a".repeat(201)]),
            json!(vec!["x"; 65]),
        ] {
            let p = json!({"url": "https://example.org/{z}/{x}/{y}.pbf", "layers": bad});
            let error = s.run("map.addTiles", &p).expect_err(&p.to_string());
            assert!(error.contains("layers"), "{error}");
            assert!(s.map().tiles.is_empty(), "{p}");
        }
        s.run("map.addTiles", &json!({"url": "https://example.org/{z}/{x}/{y}.pbf", "layers": null})).unwrap();
        assert!(s.map().tiles[0].layers.is_empty());
    }

    #[test]
    fn changing_a_vector_look_refuses_invalid_or_ignored_values_atomically() {
        let mut s = Session::new(Project::default());
        s.run("map.addTiles", &json!({"url":"https://example.org/{z}/{x}/{y}.pbf", "layers":["parks"]})).unwrap();
        for bad in [
            json!({"layers":1}),
            json!({"layers":["parks",null]}),
            json!({"layers":[" "]}),
            json!({"layers":["a\nb"]}),
            json!({"layers":["a".repeat(201)]}),
            json!({"layers":vec!["x";65]}),
            json!({"styleLayers":[1]}),
            json!({"styleLayers":"{}"}),
            json!({"styleLayers":{}}),
            json!({"styleLayers":vec![json!({});257]}),
            json!({"styleLayers":[{"id":"x".repeat(65536)}]}),
        ] {
            let mut p = bad;
            p["index"] = json!(0);
            p["opacity"] = json!(0.3);
            assert!(s.run("map.setTiles", &p).is_err());
            assert_eq!(s.map().tiles[0].opacity, 1.0);
            assert_eq!(s.map().tiles[0].layers, ["parks"]);
        }
        let style = r#"[{"type":"line","source-layer":"roads"}]"#;
        s.run("map.setTiles", &json!({"index":0,"styleLayers":style,"layers":["roads","parks"]})).unwrap();
        assert_eq!(s.map().tiles[0].style_layers, style);
        assert_eq!(s.map().tiles[0].layers, ["roads", "parks"]);
        s.run("map.addTiles", &json!({"url":"https://example.org/{z}/{x}/{y}.png", "name":"Raster"})).unwrap();
        assert!(s.run("map.setTiles", &json!({"name":"Raster","styleLayers":style})).is_err());
        s.run("map.addTiles", &json!({"url":"https://example.org/style.json","kind":"style","name":"Style"})).unwrap();
        assert!(s.run("map.setTiles", &json!({"name":"Style","layers":["x"]})).is_err());
    }

    #[test]
    fn stacks_tile_layers() {
        let mut s = Session::new(Project::default());
        let osm = json!({"url": "https://tile.openstreetmap.org/{z}/{x}/{y}.png", "name": "OSM", "attribution": "© OpenStreetMap"});
        assert!(s.run("map.addTiles", &osm).is_ok());
        let labels = json!({"url": "https://x.example.com/labels/{z}/{x}/{y}.png", "name": "Labels", "overlay": true});
        assert!(s.run("map.addTiles", &labels).is_ok());
        let style = json!({"url": "https://tiles.openfreemap.org/styles/liberty", "name": "Liberty"});
        assert!(s.run("map.addTiles", &style).is_ok());
        let names: Vec<&str> = s.map().tiles.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["Labels", "Liberty", "OSM"]);
        assert_eq!(s.map().tiles[1].kind, rustgis_map::TileKind::Style);
        // Replacing keeps the overlays.
        assert!(s.run("map.addTiles", &json!({"url": "https://y.example.com/{z}/{x}/{y}.jpg", "replace": true})).is_ok());
        let names: Vec<&str> = s.map().tiles.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["Labels", "y.example.com"]);
        assert!(s.run("map.setTiles", &json!({"name": "labels", "opacity": 0.5, "move": "bottom"})).is_ok());
        assert_eq!(s.map().tiles[1].opacity, 0.5);
        assert!(s.run("edit.undo", &json!({})).is_ok());
        assert_eq!(s.map().tiles[0].name, "Labels");
        assert!(s.run("map.addTiles", &json!({"url": "file:///etc/passwd"})).is_err());
        assert!(s.run("map.addTiles", &json!({"url": "https://a/{z}", "kind": "nope"})).is_err());
        assert!(s.run("map.removeTiles", &json!({"index": 7})).is_err());
        // A look is for a COG's layer: refused for others, which are left as they were.
        assert!(s.run("map.setTiles", &json!({"index": 0, "opacity": 0.2, "bands": [1, 2, 3]})).is_err());
        assert_ne!(s.map().tiles[0].opacity, 0.2);
        // A range past what 32 bits hold is refused.
        assert!(super::cog_look(&json!({"range": [0, 1e39]})).is_err());
        assert!(super::cog_look(&json!({"range": [-0.3, 0.3]})).is_ok_and(|l| l.is_some()));
        assert!(s.run("map.removeTiles", &json!({})).is_ok());
        assert!(s.map().tiles.is_empty());
        // Saved and read back with the project.
        assert!(s.run("map.addTiles", &osm).is_ok());
        let text = serde_json::to_string(&s.project).unwrap();
        let p = Project::from_json(&text).unwrap();
        assert_eq!(p.map().tiles.len(), 1);
        assert_eq!(p.map().tiles[0].attribution, "© OpenStreetMap");
    }

    #[test]
    fn stacks_basemaps_and_blends_them() {
        use rustgis_map::effects::Blend;
        let mut s = Session::new(Project::default());
        let relief = json!({"url": "https://relief.example.com/{z}/{x}/{y}.png", "name": "Relief", "replace": true});
        assert!(s.run("map.addTiles", &relief).is_ok());
        // Without `replace`, a second basemap goes over the first, here multiplied with it.
        let imagery = json!({"url": "https://imagery.example.com/{z}/{x}/{y}.jpg", "name": "Imagery", "blend": "multiply"});
        assert!(s.run("map.addTiles", &imagery).is_ok());
        let names: Vec<&str> = s.map().tiles.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["Imagery", "Relief"]);
        assert_eq!(s.map().tiles[0].blend, Blend::Multiply);
        assert_eq!(s.map().tiles[1].blend, Blend::Normal);
        let listed = s.run("map.tiles", &json!({})).unwrap();
        assert_eq!(listed[0]["blend"], "multiply");
        assert!(s.run("map.setTiles", &json!({"name": "Relief", "blend": "Screen"})).is_ok());
        assert_eq!(s.map().tiles[1].blend, Blend::Screen);
        assert!(s.run("edit.undo", &json!({})).is_ok());
        assert_eq!(s.map().tiles[1].blend, Blend::Normal);
        assert!(s.run("map.setTiles", &json!({"index": 0, "blend": "nope"})).is_err());
        assert!(s.run("map.addTiles", &json!({"url": "https://z.example.com/{z}/{x}/{y}.png", "blend": "nope"})).is_err());
        assert_eq!(s.map().tiles.len(), 2);
        // Saved with the project; a normal layer saves no blend.
        let text = serde_json::to_string(&s.project).unwrap();
        let p = Project::from_json(&text).unwrap();
        assert_eq!(p.map().tiles[0].blend, Blend::Multiply);
        assert_eq!(text.matches("\"blend\"").count(), 1, "{text}");
    }

    #[test]
    fn picture_tiles_can_be_drawn_crisp_and_vector_tiles_refuse_it() {
        use rustgis_map::raster::Resampling;
        let mut s = Session::new(Project::default());
        let wms = json!({"url": "https://wms.example.com/{z}/{x}/{y}.png", "name": "Imagery", "resampling": "nearest"});
        assert!(s.run("map.addTiles", &wms).is_ok());
        assert!(s.run("map.addTiles", &json!({"url": "https://b.example.com/{z}/{x}/{y}.png", "name": "Base"})).is_ok());
        let of = |s: &Session, name: &str| s.map().tiles.iter().find(|t| t.name == name).map(|t| t.resampling);
        assert_eq!(of(&s, "Imagery"), Some(Resampling::Nearest));
        // Blended as before unless asked.
        assert_eq!(of(&s, "Base"), Some(Resampling::Bilinear));
        let listed = s.run("map.tiles", &json!({})).unwrap();
        let base = listed.as_array().and_then(|l| l.iter().find(|t| t["name"] == "Base")).cloned().unwrap_or_default();
        assert_eq!(base["resampling"], "bilinear");
        assert!(s.run("map.setTiles", &json!({"name": "Base", "resampling": "nearest"})).is_ok());
        assert_eq!(of(&s, "Base"), Some(Resampling::Nearest));
        assert!(s.run("edit.undo", &json!({})).is_ok());
        assert_eq!(of(&s, "Base"), Some(Resampling::Bilinear));
        assert!(s.run("map.setTiles", &json!({"name": "Base", "resampling": "cubic"})).is_err());
        for blank in [" ", "-", "_"] {
            assert!(s.run("map.setTiles", &json!({"name": "Base", "resampling": blank})).is_err(), "{blank:?}");
        }
        let vector = json!({"url": "https://v.example.com/{z}/{x}/{y}.pbf", "kind": "vector", "name": "Roads"});
        assert!(s.run("map.addTiles", &vector).is_ok());
        assert!(s.run("map.setTiles", &json!({"name": "Roads", "resampling": "nearest"})).is_err());
        // Saved with the project; a blended layer saves none.
        let text = serde_json::to_string(&s.project).unwrap();
        let p = Project::from_json(&text).unwrap();
        assert_eq!(p.map().tiles.iter().find(|t| t.name == "Imagery").map(|t| t.resampling), Some(Resampling::Nearest));
        assert_eq!(text.matches("\"resampling\"").count(), 1, "{text}");
    }

    /// A refused legend's address is shortened for the error without cutting its omission
    /// marker in half: the address before it is cut instead, and the query stays out.
    #[test]
    fn a_refused_legend_keeps_whole_omission_markers() {
        let mut s = Session::new(Project::default());
        let tail = ": a legend is a web address (http or https) of at most 4096 bytes";
        // A kept query and a secret one (source redaction removes it first) both say they went.
        for query in ["page=2&layer=x", "token=hidden"] {
            let legend = format!("ftp://h.example/{}?{query}", "a".repeat(190));
            let tiles = json!({"url": "https://basemap.example.org/{z}/{x}/{y}.png", "name": "T", "legend": legend});
            let error = s.run("map.addTiles", &tiles).unwrap_err();
            assert!(!error.contains(query) && error.ends_with(&format!("a…[query omitted]{tail}")), "{error}");
            assert_eq!(error.split(": a legend").next().map(|a| a.chars().count()), Some(200), "{error}");
            assert_eq!(Session::redacted(&error).as_str(), error);
        }
        // Shorter, the same secret query is still said to have gone.
        let tiles = json!({"url": "https://basemap.example.org/{z}/{x}/{y}.png", "name": "T", "legend": "ftp://h.example/a?token=hidden"});
        assert_eq!(s.run("map.addTiles", &tiles).unwrap_err(), format!("ftp://h.example/a[query omitted]{tail}"));
    }

    /// A login wrapper given as a legend or a download's address is that session's own, or refused.
    #[test]
    fn another_sessions_login_address_is_refused_in_legends_and_downloads() {
        use crate::{render::rustgis_tiles::logins, service_logins::NOT_THIS_SESSION};
        let origin = "https://legend-owner757.example.org";
        let definition = json!({"kind": "wms", "address": format!("{origin}/wms"), "auth": "header", "keyName": "X-Key"});
        let fresh = || {
            let mut s = Session::new(Project::default());
            s.database_logins.set_store(None);
            s
        };
        let id_of = |s: &mut Session| s.run("connection.new", &definition).unwrap()["id"].as_str().unwrap().to_string();
        let (mut a, mut b) = (fresh(), fresh());
        let (ida, idb) = (id_of(&mut a), id_of(&mut b));
        a.run("connection.login", &json!({"id": ida, "apiKey": "owner-a-757"})).unwrap();
        let theirs = crate::service_logins::request(&mut a, Some(&ida), &format!("{origin}/legend.png")).unwrap();
        let key = |address: &str| logins::apply(address).unwrap().and_then(|x| x.header).map(|(_, v)| v);
        assert_eq!(key(&theirs).as_deref(), Some("owner-a-757"));
        // The tile layer itself is on another origin, so only the legend carries a wrapper.
        let tiles =
            |legend: serde_json::Value| json!({"url": "https://basemap757.example.org/{z}/{x}/{y}.png", "name": "T", "legend": legend});
        for legend in [json!(theirs), json!(format!("  {theirs}")), json!({"url": theirs}), json!([theirs])] {
            assert_eq!(b.run("map.addTiles", &tiles(legend)).unwrap_err(), NOT_THIS_SESSION);
        }
        assert!(b.map().tiles.is_empty());
        // The owner keeps its own wrapper.
        a.run("map.addTiles", &tiles(json!(theirs))).unwrap();
        assert_eq!(a.map().tiles[0].legends[0].url, theirs);
        // Set on an existing layer: refused and left as it was.
        b.run("map.addTiles", &json!({"url": "https://basemap757.example.org/{z}/{x}/{y}.png", "name": "T"})).unwrap();
        assert_eq!(b.run("map.setTiles", &json!({"name": "T", "legend": theirs})).unwrap_err(), NOT_THIS_SESSION);
        assert!(b.map().tiles[0].legends.is_empty());
        // Given with its own connection, the wrapper's plain address is bound to that login.
        b.run("connection.login", &json!({"id": idb, "apiKey": "owner-b-757"})).unwrap();
        let mut add = tiles(json!(theirs));
        add["connection"] = json!(idb);
        add["replace"] = json!(true);
        b.run("map.addTiles", &add).unwrap();
        let mine = b.map().tiles[0].legends[0].url.clone();
        assert_ne!(mine, theirs);
        assert_eq!(key(&mine).as_deref(), Some("owner-b-757"));
        // A downloaded file's address: refused before the download is taken.
        let id = b.download_started();
        assert!(b.download_landed(id, b"{}".to_vec()));
        let err = b.run("layer.addDownload", &json!({"id": id, "url": theirs})).unwrap_err();
        assert_eq!(err, NOT_THIS_SESSION);
        assert!(b.work.downloaded.iter().any(|(d, _)| *d == id));
    }

    #[test]
    fn percent_encoded_tile_templates_decode_with_a_notice() {
        let mut s = Session::new(Project::default());
        // Encoded OSM template (QGIS form) → decoded url stored, one factual notice.
        let mark = s.notice_mark();
        let osm = "https://tile.openstreetmap.org/%7Bz%7D/%7Bx%7D/%7By%7D.png";
        s.run("map.addTiles", &json!({"url": osm, "name": "OSM"})).unwrap();
        assert_eq!(s.map().tiles[0].url, "https://tile.openstreetmap.org/{z}/{x}/{y}.png");
        let notices = s.notices_since(mark);
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(!notices[0].error);
        assert_eq!(notices[0].text, "'OSM': read %7Bz%7D/%7Bx%7D/%7By%7D in the address as {z}/{x}/{y}");

        // Lowercase hex and percent-encoded query string: placeholders decode, `?key=a%2Bb` stays.
        let mark = s.notice_mark();
        let keyed = "https://tiles.example.com/%7bz%7d/%7bx%7d/%7by%7d.png?key=a%2Bb";
        s.run("map.addTiles", &json!({"url": keyed, "name": "Keyed", "overlay": true})).unwrap();
        assert_eq!(s.map().tiles[0].url, "https://tiles.example.com/{z}/{x}/{y}.png?key=a%2Bb");
        let notices = s.notices_since(mark);
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert_eq!(notices[0].text, "'Keyed': read %7Bz%7D/%7Bx%7D/%7By%7D in the address as {z}/{x}/{y}");

        // Mixed literal `{z}` and encoded `%7B` → left unchanged, no notice.
        let mark = s.notice_mark();
        let mixed = "https://mixed.example.com/{z}/%7Bx%7D/%7By%7D.png";
        s.run("map.addTiles", &json!({"url": mixed, "name": "Mixed", "overlay": true})).unwrap();
        assert_eq!(s.map().tiles[0].url, mixed);
        assert!(s.notices_since(mark).is_empty());

        // No placeholder at all (valid raster TileJSON address) → unchanged, no notice.
        let mark = s.notice_mark();
        let tilejson = "https://tiles.example.com/tilejson.json?assets=a%7Cb";
        s.run("map.addTiles", &json!({"url": tilejson, "name": "TileJSON", "overlay": true})).unwrap();
        assert_eq!(s.map().tiles[0].url, tilejson);
        assert!(s.notices_since(mark).is_empty());

        // Clean template → unchanged, no notice.
        let mark = s.notice_mark();
        let clean = "https://clean.example.com/{z}/{x}/{y}.png";
        s.run("map.addTiles", &json!({"url": clean, "name": "Clean", "overlay": true})).unwrap();
        assert_eq!(s.map().tiles[0].url, clean);
        assert!(s.notices_since(mark).is_empty());

        // Non-template kinds (PMTiles, style) leave `%7B…%7D` alone, no notice.
        let mark = s.notice_mark();
        let pmtiles = "https://archive.example.com/world.pmtiles?q=%7Bz%7D";
        s.run("map.addTiles", &json!({"url": pmtiles, "name": "Archive", "overlay": true})).unwrap();
        assert_eq!(s.map().tiles[0].url, pmtiles);
        assert!(s.notices_since(mark).is_empty());

        // A refused add emits no decode notice (only the command's own error).
        let mark = s.notice_mark();
        assert!(s.run("map.addTiles", &json!({"url": osm, "view": true})).is_err());
        assert!(s.notices_since(mark).iter().all(|n| n.error), "{:?}", s.notices_since(mark));
    }

    /// A tile layer's zoom range is changed after it is added, as one undo step (#4088).
    #[test]
    fn a_tile_layers_zoom_range_is_set_after_it_is_added() {
        let mut s = Session::new(Project::default());
        let osm = json!({"url": "https://tile.openstreetmap.org/{z}/{x}/{y}.png", "name": "OSM", "maxZoom": 19});
        s.run("map.addTiles", &osm).unwrap();
        let range = |s: &Session| (s.map().tiles[0].min_zoom, s.map().tiles[0].max_zoom);
        assert_eq!(range(&s), (0, 19));

        let mark = s.notice_mark();
        let listed = s.run("map.setTiles", &json!({"name": "OSM", "minZoom": 12, "maxZoom": 16})).unwrap();
        assert!(s.notices_since(mark).is_empty(), "neither key is ignored: {:?}", s.notices_since(mark));
        assert_eq!(range(&s), (12, 16));
        assert_eq!((listed[0]["minZoom"].as_u64(), listed[0]["maxZoom"].as_u64()), (Some(12), Some(16)));
        // One end given keeps the other.
        s.run("map.setTiles", &json!({"name": "OSM", "maxZoom": 18})).unwrap();
        assert_eq!(range(&s), (12, 18));
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(range(&s), (12, 16));
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(range(&s), (0, 19));
        // Saved and read back with the project.
        s.run("map.setTiles", &json!({"index": 0, "minZoom": 3})).unwrap();
        let p = Project::from_json(&serde_json::to_string(&s.project).unwrap()).unwrap();
        assert_eq!((p.map().tiles[0].min_zoom, p.map().tiles[0].max_zoom), (3, 19));

        // Refused, leaving the layer as it was: past either end, not whole, above the other end.
        for bad in [
            json!({"index": 0, "minZoom": 25}),
            json!({"index": 0, "maxZoom": -1}),
            json!({"index": 0, "maxZoom": 12.5}),
            json!({"index": 0, "minZoom": "4"}),
            json!({"index": 0, "minZoom": 20}),
            json!({"index": 0, "minZoom": 10, "maxZoom": 9}),
        ] {
            assert!(s.run("map.setTiles", &bad).is_err(), "{bad}");
            assert_eq!(range(&s), (3, 19), "{bad}");
        }
        let err = s.run("map.setTiles", &json!({"index": 0, "minZoom": 20})).unwrap_err();
        assert_eq!(err, "minZoom (20) is above maxZoom (19, the layer's): the layer would never be drawn");
        let err = s.run("map.addTiles", &json!({"url": "https://y.example.com/{z}/{x}/{y}.png", "minZoom": 20})).unwrap_err();
        assert_eq!(err, "minZoom (20) is above maxZoom (19, the default): the layer would never be drawn");
        assert_eq!(
            s.run("map.addTiles", &json!({"url": "https://x.example.com/{z}/{x}/{y}.png", "minZoom": 12, "maxZoom": 10})).unwrap_err(),
            "minZoom (12) is above maxZoom (10): the layer would never be drawn"
        );
        assert_eq!(s.map().tiles.len(), 1);

        // A style and a TileJSON (vector or raster) give their own range: refused, not kept unused.
        s.run("map.addTiles", &json!({"url": "https://tiles.openfreemap.org/styles/liberty", "name": "Liberty"})).unwrap();
        s.run("map.addTiles", &json!({"url": "https://v.example.com/tiles.json", "kind": "vector", "name": "V"})).unwrap();
        s.run("map.addTiles", &json!({"url": "https://r.example.com/tilejson.json", "kind": "raster", "name": "R"})).unwrap();
        for name in ["Liberty", "V", "R"] {
            let err = s.run("map.setTiles", &json!({"name": name, "maxZoom": 10})).unwrap_err();
            assert!(err.starts_with("minZoom and maxZoom are for a layer of tile addresses"), "{name}: {err}");
        }
    }

    #[test]
    fn adding_tiles_says_when_tms_is_ignored() {
        let mut s = Session::new(Project::default());
        for (kind, path, ignored) in [
            ("raster", "tiles.json", true),
            ("vector", "tiles.json", true),
            ("style", "style.json", true),
            ("raster", "{z}/{x}/{y}.png", false),
            ("vector", "{z}/{x}/{y}.pbf", false),
        ] {
            for tms in [false, true] {
                let mark = s.notice_mark();
                let args = json!({"url": format!("https://rows.example/{path}"), "name": "Rows", "kind": kind, "tms": tms});
                s.run("map.addTiles", &args).unwrap();
                let notices = s.notices_since(mark);
                if ignored && tms {
                    assert_eq!(notices.len(), 1, "{args}");
                    assert_eq!(notices[0].text, "'Rows': ignored tms for a TileJSON or style. The default scheme is XYZ.");
                    assert_eq!(notices[0].loss, None);
                } else {
                    assert!(notices.is_empty(), "{args}: {notices:?}");
                }
            }
        }
    }

    #[test]
    fn geolibre_says_when_its_tms_scheme_does_not_apply_to_tilejson() {
        for kind in ["xyz", "vector-tiles"] {
            for (path, scheme, ignored) in [("tiles.json", "tms", true), ("tiles.json", "xyz", false), ("{z}/{x}/{y}", "tms", false)] {
                let mut s = Session::new(Project::default());
                let doc = json!({"version":"0.2.0", "name":"Test", "mapView":{}, "basemapStyleUrl":"", "layers":[
                    {"id":"r", "name":"Rows", "type":kind, "source":{"scheme":scheme, "url":format!("https://rows.example/{path}")}}
                ]});
                let mark = s.notice_mark();
                let out = s.run("project.importGeolibre", &json!({"text":doc.to_string()})).unwrap();
                assert_eq!(out["layers"], json!(["Rows"]));
                let notes = out["notes"].as_array().unwrap();
                let reason = "GeoLibre's TMS scheme was not applied. A TileJSON without a scheme defaults to XYZ.";
                assert_eq!(notes.iter().filter(|n| n["layer"] == "Rows" && n["text"] == reason).count(), usize::from(ignored), "{out}");
                let notices = s.notices_since(mark);
                assert_eq!(notices.iter().filter(|n| n.text.contains("ignored tms")).count(), usize::from(ignored), "{notices:?}");
            }
        }
    }

    #[test]
    fn reopening_says_once_which_layers_ignore_tms_in_each_map() {
        let text = include_str!("../../../../schema/fixtures/tile_document_tms.rgis");
        let mut reopened = Session::new(Project::default());
        let mark = reopened.notice_mark();
        reopened.run("project.openText", &json!({"text":text})).unwrap();
        let notices = reopened.notices_since(mark);
        let said: Vec<_> = notices.iter().filter(|n| n.text.contains("ignored tms")).collect();
        assert_eq!(said.len(), 3, "{notices:?}");
        for name in ["Raster", "Style", "Vector"] {
            let expected = format!("'{name}': ignored tms for a TileJSON or style. The default scheme is XYZ.");
            assert!(said.iter().any(|n| n.text == expected && n.loss.is_none()), "{said:?}");
        }
        assert_eq!(reopened.project.maps.iter().flat_map(|m| &m.tiles).filter(|t| t.tms).count(), 4);
        assert!(!reopened.project.normalize().iter().any(|n| n.contains("ignored tms")));
        let first = serde_json::to_string(reopened.project.maps.first().unwrap()).unwrap();
        for (file, count) in [(first.as_str(), 1), (text, 3)] {
            let mark = reopened.notice_mark();
            reopened.run("map.import", &json!({"text":file})).unwrap();
            let notices = reopened.notices_since(mark);
            assert_eq!(notices.iter().filter(|n| n.text.contains("ignored tms")).count(), count, "{notices:?}");
            assert!(notices.iter().any(|n| n.text.contains("'Raster': ignored tms")), "{notices:?}");
        }
    }

    #[test]
    fn offline_open_says_which_tiles_ignore_tms_only_when_creating_the_map() {
        let mut s = Session::new(Project::default());
        let args = json!({"name":"Rows", "kind":"raster", "url":"https://rows.example/tiles.json", "tms":true});
        s.run("map.addTiles", &args).unwrap();
        s.run("offline.download", &json!({"name":"A","extent":[10,20,60,60]})).unwrap();
        s.run("map.removeTiles", &json!({"name":"Rows"})).unwrap();
        let (text, _) = s.project.saved_text(None).unwrap();
        let mut reopened = Session::new(Project::default());
        let mark = reopened.notice_mark();
        reopened.run("project.openText", &json!({"text":text})).unwrap();
        assert!(!reopened.notices_since(mark).iter().any(|n| n.text.contains("ignored tms")));
        for count in [1, 0] {
            let mark = reopened.notice_mark();
            reopened.run("offline.open", &json!({"name":"A"})).unwrap();
            let notices = reopened.notices_since(mark);
            let expected = "'Rows': ignored tms for a TileJSON or style. The default scheme is XYZ.";
            assert_eq!(notices.iter().filter(|n| n.text == expected).count(), count, "{notices:?}");
        }
    }

    /// `map.addTiles` says what it did with a zoom range it can't keep as given (#4088): a QGIS
    /// project's or a service's comes here too, so it is fitted or ignored rather than refused.
    #[test]
    fn adding_tiles_says_how_it_took_a_zoom_range() {
        let mut s = Session::new(Project::default());
        let zooms = |s: &Session, name: &str| {
            let t = s.map().tiles.iter().find(|t| t.name == name).unwrap();
            (t.min_zoom, t.max_zoom)
        };
        // Past the last level, or between two: the nearest below, said.
        let mark = s.notice_mark();
        let odd = json!({"url": "https://o.example.com/{z}/{x}/{y}.png", "name": "Odd", "minZoom": 2.5, "maxZoom": 30});
        s.run("map.addTiles", &odd).unwrap();
        assert_eq!(zooms(&s, "Odd"), (2, 24));
        // A loss with its code, so --strict sees it.
        let notices: Vec<_> = s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss)).collect();
        let fitted = "'Odd': took minZoom 2.5 as 2 and maxZoom 30 as 24 (zoom levels are whole numbers from 0 to 24)";
        assert_eq!(notices, [(fitted.to_string(), Some(rustgis_data::loss::LossCode::ChangedRepaired))]);
        // Whole levels in range: kept, nothing said.
        let mark = s.notice_mark();
        s.run("map.addTiles", &json!({"url": "https://w.example.com/{z}/{x}/{y}.png", "name": "Whole", "minZoom": 3, "maxZoom": 17}))
            .unwrap();
        assert_eq!(zooms(&s, "Whole"), (3, 17));
        assert!(s.notices_since(mark).is_empty(), "{:?}", s.notices_since(mark));
        // A TileJSON reads its own: the range is left out and that is said, so the layer keeps a
        // range it can be reopened with (not 16 to its fallback 14, repaired on reading).
        let mark = s.notice_mark();
        let deep = json!({"url": "https://deep.example.com/tiles.json", "kind": "vector", "name": "Deep", "minZoom": 16});
        s.run("map.addTiles", &deep).unwrap();
        assert_eq!(zooms(&s, "Deep"), (0, 14));
        // An ignored parameter, not a loss: no code.
        let notices: Vec<_> = s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss)).collect();
        assert_eq!(notices, [(format!("'Deep': ignored minZoom: {}", super::ZOOM_OF_ITS_OWN), None)]);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn extent_of_uses_the_layers_kept_guard() {
        use super::{TileKind, TileLayer};
        use rustgis_data::open_guard::{Guard, Kept, with_guard};
        let dir = std::env::temp_dir().join(format!("rustgis-tile-extent-guard-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let root = dir.canonicalize().unwrap();
        for (name, kind) in [("extent.mbtiles", TileKind::MbTiles), ("extent.pmtiles", TileKind::PmTiles)] {
            let path = dir.join(name);
            std::fs::write(&path, b"{}").unwrap();
            let guard = Guard::new(vec![root.clone()], std::slice::from_ref(&path), "guarded extent");
            let mut t = TileLayer::new(name, kind, path.to_string_lossy());
            t.open_guard = with_guard(Some(guard), Kept::now);
            let end = std::time::Instant::now() + std::time::Duration::from_secs(30); // test-wait: bound the background file read
            loop {
                match super::extent_of(&t) {
                    Ok(None) => {
                        assert!(std::time::Instant::now() < end);
                        std::thread::yield_now();
                    }
                    result => {
                        assert!(matches!(&result, Err(e) if e.contains("guarded extent")), "{name}: {result:?}");
                        break;
                    }
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
