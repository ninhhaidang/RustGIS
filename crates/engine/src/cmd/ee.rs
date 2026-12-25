//! Signing in to Google Earth Engine (#3368) with the user's own OAuth client, as `arcgis.signIn`
//! signs in to an ArcGIS Enterprise portal. The session is kept in memory for the session only,
//! never in the project (see `rustgis_tiles::ee_auth`). With it, `ee.add` shows an asset, or the
//! image an expression computes (#5550; one RustGIS writes, with `ee.composite`), as a tile layer drawn by Earth Engine (see
//! `rustgis_tiles::ee_maps`), or reads a box of it as a raster (`rustgis_tiles::ee_pixels`).

use std::sync::Arc;

use rustgis_data::error::ErrorCode;
use rustgis_map::tiles::EarthEngineSource;
use serde_json::{Value, json};

#[cfg(target_arch = "wasm32")]
use super::reads::{no_read as prepare_add, no_read as prepare_composite, no_read as prepare_renew, no_read as prepare_sign_in};
use super::{ps, required_parameter};
use crate::render::rustgis_tiles::{ee_auth, ee_maps};
use crate::{CmdResult, CommandSpec as C, Session};

#[cfg(not(target_arch = "wasm32"))]
mod composite;
#[cfg(not(target_arch = "wasm32"))]
use composite::{add as add_composite, prepare as prepare_composite};
#[cfg(target_arch = "wasm32")]
fn add_composite(_: &mut Session, _: &Value) -> CmdResult {
    Err("adding an Earth Engine image needs the desktop app or the command line, where ee.signIn signs in".into())
}

/// Declares sign-in changes as reserved account operations, as the ArcGIS ones are, and adding
/// an image as a network read.
pub fn commands() -> Vec<C> {
    use crate::policy::{Effect, Effects};
    let account = Effects::NONE.with(Effect::Network).with(Effect::Reserved);
    vec![
        C::new("ee.signIn", "Sign In to Earth Engine", "Command Search", sign_in)
            .roles(&[])
            .effects(account.with(Effect::Files))
            .view()
            .read_ahead("Sign In to Earth Engine", true, prepare_sign_in)
            .params(
            r#"{"project": "the ID of your Google Cloud project registered for Earth Engine (such as my-ee-project); Earth Engine requests name it", "clientId"?: "the client ID of a Desktop app OAuth client in that project (Google Cloud console › APIs & Services › Credentials), ending in .apps.googleusercontent.com; a Desktop client's loopback redirect needs no registration. Required without serviceAccountKey", "clientSecret"?: "that Desktop client's secret, as Google Cloud shows it beside the client ID: give it only if Google answers that the client secret is missing. Kept in memory for the session; never in the project, the history or the result", "port"?: "the callback server's port (7291)", "serviceAccountKey"?: "instead of clientId, for scripts and the command line without a browser: the path of a Google service account's JSON key file, whose account has Earth Engine access in the project. RustGIS signs a request with its private key and trades it at Google's token endpoint for a read-only access token, renewed the same way; the file is read again for each token, never kept or shown"} → Google's sign-in page to open in the browser, asking for read-only access to Earth Engine; the session is kept in memory when the browser comes back (ee.status tells), never in the project. With serviceAccountKey, the session at once. Desktop and command line only"#,
        ),
        C::new("ee.signOut", "Sign Out of Earth Engine", "Command Search", sign_out).roles(&[]).effects(account).view(),
        C::new("ee.cancelSignIn", "Cancel Earth Engine Sign-In", "Command Search", |_s, _p| {
            #[cfg(not(target_arch = "wasm32"))]
            ee_auth::cancel_sign_in();
            Ok(status())
        })
        .roles(&[])
        .effects(Effects::NONE.with(Effect::Reserved))
        .view(),
        C::new("ee.status", "Earth Engine Sign-In Status", "Command Search", |_s, _p| Ok(status())).roles(&[]).effects(Effects::NONE).view(),
        // Commands that use request_account must also be listed in Session::earth_engine_sign_in.
        C::new("ee.add", "Add Earth Engine Layer", "Command Search", add)
            .roles(&[])
            .effects(Effects::NONE.with(Effect::Network))
            .scoped_read(crate::ScopedRead::Native)
            .inputs(add_inputs)
            .read_ahead("Add Earth Engine Layer", true, prepare_add)
            .params(
            r##"{"asset"?: "an Earth Engine image's asset ID, such as USGS/SRTMGL1_003 or projects/…/assets/… (this or expression)", "expression"?: "in place of asset, an image computed by Earth Engine: the JSON that image.serialize() gives in Earth Engine's Python library (text, or the object itself; the whole request is at most 10 MB), such as a cloud-masked median of a collection or an NDVI", "bands"?: [band] | [red, green, blue] (band names; absent: as Earth Engine draws the image; with bbox, required: the bands read, one or more), "min"?: number, "max"?: number (the values drawn from the palette's first colour, or black, to its last, or full colour: both or neither; with bbox, the raster's stretch), "palette"?: [colour] (hex colours such as "0000ff" or "#0000ff", for one band; not with bbox), "bbox"?: [west, south, east, north] in degrees | "view" (a box of the image read as a raster layer instead, with Earth Engine's getPixels, or computePixels for an expression, on a longitude/latitude grid of whole cells from the box's west and north edges; a box past one request's 32,768 cells a side or 48 MiB, counted at 8 bytes a value, is read in several requests, one after another, and put together; at most 64 million values, all bands together; when Earth Engine's answer gives no no-data value, cells it masks may come as 0, as the notice says), "cellSize"?: number (with bbox, required: the cells' size in degrees, such as 0.00025, about 28 m), "name"?: text (the asset ID's last part, or "Earth Engine image" for an expression)} → a tile layer of the image drawn by Earth Engine for the project signed in with ee.signIn; every tile is a request to Earth Engine, counted against that project's quota. A computation may take far more of it than an asset; Earth Engine's error is given when it can't compute one or takes too long. The project saves the layer's address and what it shows (the asset or expression, asset IDs and coordinates written in it included, with the bands, values and palette), never the sign-in; Earth Engine keeps the map for a limited time: after that, its tiles say the map has expired, and ee.renew makes it again (without a sign-in for its project, they say they are refused). With bbox, a raster layer whose cells the project keeps, with the asset or expression, bands, box and cell size they came from (never the sign-in), each request counted against the project's quota. Desktop app, command line and Python; not in the browser, which has no ee.signIn"##,
        ),
        C::new("ee.composite", "Add Earth Engine Composite", "Command Search", add_composite)
            .roles(&[])
            .effects(Effects::NONE.with(Effect::Network))
            .scoped_read(crate::ScopedRead::Native)
            .inputs(add_inputs)
            .read_ahead("Add Earth Engine Composite", true, prepare_composite)
            .params(
            r#"{"collection": "an Earth Engine image collection's ID, such as COPERNICUS/S2_SR_HARMONIZED", "start": "YYYY-MM-DD, the first day", "end": "YYYY-MM-DD, the day after the last one taken, as in Earth Engine", "area"?: [west, south, east, north] in degrees | "view" (only images reaching into it are taken; absent: the bbox, else images from anywhere), "method"?: "median" | "mean" | "min" | "max" | "mosaic" (how the images become one, cell by cell; median), "maxCloud"?: number (only images with at most this percentage of clouds; Sentinel-2 and Landsat 4 to 9 Collection 2), "maskClouds"?: boolean (leave out cells marked as cloud, cloud shadow or cirrus in each image: Sentinel-2 surface reflectance and Landsat 4 to 9 Collection 2), "index"?: [first, second] (draw the normalized difference of two bands of the one image made, (first − second) / (first + second), such as ["B8", "B4"] for a Sentinel-2 NDVI; its band is nd, and Earth Engine leaves out cells where either is negative), "bands"?: [band] | [red, green, blue], "min"?: number, "max"?: number, "palette"?: [colour], "bbox"?: [west, south, east, north] | "view", "cellSize"?: number, "name"?: text (these seven as in ee.add)} → a layer of the image Earth Engine makes of the collection's images in those dates, as ee.add adds an expression's: tiles, or with bbox and cellSize a raster of the box. For any other computation, write it with Earth Engine's Python library and give ee.add its expression. Every request is counted against the quota of the project signed in with ee.signIn. Desktop app, command line and Python; not in the browser, which has no ee.signIn"#,
        ),
        C::new("ee.renew", "Renew Earth Engine Layer", "Command Search", renew)
            .roles(&[])
            .effects(Effects::NONE.with(Effect::Network))
            .inputs(renew_inputs)
            .scoped_read(crate::ScopedRead::Native)
            .read_ahead("Renew Earth Engine Layer", true, prepare_renew)
            .params(
            r#"{"name"?: unique name | "index"?: number (0 = top) | "id"?: unique catalog id (a tile layer added by ee.add; absent: the one picked in the Layers pane, else the map's only one)} → makes the layer's Earth Engine map again from what the project keeps of it (its asset or expression, bands, values and palette), for when its tiles say the map has expired: in the project signed in with ee.signIn, with a request counted against that project's quota. The layer keeps its place and settings. Desktop app, command line and Python; not in the browser, which has no ee.signIn"#,
        ),
    ]
}

/// What `ee.add` says of its asset parameter.
const ASSET: &str = "asset is an Earth Engine image's asset ID (text, such as USGS/SRTMGL1_003)";
/// What `ee.add` says of its expression parameter.
const EXPRESSION: &str = "expression is the JSON that image.serialize() gives in Earth Engine's Python library for a computed image (text, or the object itself)";
/// The layer's name when an expression comes without one.
const COMPUTED: &str = "Earth Engine image";
/// Shorten a generated name and remember the loss until the layer is added.
fn derived_name(derived: &str) -> (String, bool) {
    if derived.chars().count() > MAX_TILE_NAME {
        (format!("{}\u{2026}", derived.chars().take(MAX_TILE_NAME - 1).collect::<String>()), true)
    } else {
        (derived.to_string(), false)
    }
}

/// What `ee.add` says of its bands parameter.
const BANDS: &str = "bands is one band name, or three for red, green and blue (a list of text without spaces or commas, such as [\"B4\", \"B3\", \"B2\"], or one text with commas, \"B4,B3,B2\")";
/// What `ee.add` says of its palette parameter.
const PALETTE: &str = "palette is a list of hex colours, such as [\"0000ff\", \"#ff0000\"], for one band";
/// What `ee.add` says of the cell size of a box to read.
const CELL: &str = "with bbox, cellSize is the size of the raster's cells in degrees, above 0 (such as 0.00025, about 28 m)";
/// What `ee.add` says of the bands of a box to read.
const BOX_BANDS: &str = "with bbox, bands names the bands to read, one or more (a list of text without spaces or commas, such as [\"elevation\"], or one text with commas, \"B4,B3,B2\"): each request's size is worked out from them";

/// Which image an `ee.add` request names. An expression may be megabytes, so it is only told apart
/// here and read by [`Given::image`], off the window's thread.
#[derive(Clone, Debug)]
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
enum Given {
    Asset(String),
    /// JSON text, or the object itself.
    Expression(std::sync::Arc<Value>),
}

impl Given {
    /// The image, its expression read and checked.
    #[cfg(not(target_arch = "wasm32"))]
    fn image(self) -> Result<ee_maps::Image, String> {
        let invalid = |e: String| ErrorCode::InvalidParameter.message(format!("{EXPRESSION}: {e}"));
        let given = match self {
            Given::Asset(id) => return Ok(ee_maps::Image::Asset(id)),
            Given::Expression(given) => given,
        };
        match &*given {
            Value::String(text) => {
                let graph = serde_json::from_str(text).map_err(|e| invalid(e.to_string()))?;
                ee_maps::Image::from_expression(&graph).map_err(invalid)
            }
            graph => ee_maps::Image::from_expression(graph).map_err(invalid),
        }
    }
}

/// An `ee.add` request: the image, how it is drawn and the layer's name.
#[derive(Clone, Debug)]
struct Request {
    image: Given,
    look: ee_maps::Look,
    name: String,
    name_cut: bool,
    /// With `"bbox"`: the cell size of the raster read.
    cell: Option<f64>,
}

/// A tile layer's name takes at most 120 characters (see `TileLayer::sanitize` and `map.setTiles`).
const MAX_TILE_NAME: usize = 120;

/// The image `ee.add` adds: the stored asset or the expression given.
fn image_of(p: &Value) -> Result<Given, String> {
    let invalid = |m: &str| ErrorCode::InvalidParameter.message(m);
    let given = |key: &str| p.get(key).filter(|v| !v.is_null());
    if let Some(expression) = given("expression") {
        if given("asset").is_some() {
            return Err(invalid("asset and expression are two ways to say which image: give one of them"));
        }
        return match expression {
            Value::String(text) if text.len() > ee_maps::MAX_REQUEST => Err(invalid(&format!(
                "expression is {} bytes of JSON, and Earth Engine takes at most {} in a request: keep large geometries in an asset (and write the JSON without spaces between its parts)",
                text.len(),
                ee_maps::MAX_REQUEST
            ))),
            Value::String(_) | Value::Object(_) => Ok(Given::Expression(std::sync::Arc::new(expression.clone()))),
            _ => Err(invalid(EXPRESSION)),
        };
    }
    let asset = ps(p, "asset").map(str::trim).filter(|v| !v.is_empty()).ok_or_else(|| {
        let either = format!("{ASSET}, or give expression, an image computed by Earth Engine");
        required_parameter(p, "asset", &either)
    })?;
    if !ee_maps::valid_asset(asset) {
        return Err(invalid(&format!(
            "asset {asset:?} isn't an Earth Engine asset ID: parts of letters, digits, '_', '-' and '.' between single slashes, such as USGS/SRTMGL1_003"
        )));
    }
    Ok(Given::Asset(asset.to_string()))
}

/// Reads `ee.add`'s parameters, for the command and for the request made before it.
fn request(p: &Value) -> Result<Request, String> {
    let invalid = |m: &str| ErrorCode::InvalidParameter.message(m);
    let image = image_of(p)?;
    let texts = |key: &str, what: &str| -> Result<Option<Vec<String>>, String> {
        match p.get(key) {
            None | Some(Value::Null) => Ok(None),
            // "B4,B3,B2" as one text, as Earth Engine's own libraries take it.
            Some(Value::String(one)) => Ok(Some(one.split(',').map(|t| t.trim().to_string()).collect())),
            Some(Value::Array(list)) => list
                .iter()
                .map(|v| v.as_str().map(|t| t.trim().to_string()))
                .collect::<Option<Vec<_>>>()
                .map(Some)
                .ok_or_else(|| invalid(what)),
            Some(_) => Err(invalid(what)),
        }
    };
    let boxed = p.get("bbox").is_some_and(|v| !v.is_null());
    let cell = match p.get("cellSize") {
        None | Some(Value::Null) => None,
        Some(v) => Some(v.as_f64().filter(|c| c.is_finite() && *c > 0.0).ok_or_else(|| invalid(CELL))?),
    };
    match (boxed, cell) {
        (true, None) => return Err(invalid(CELL)),
        (false, Some(_)) => return Err(invalid("cellSize goes with bbox, the box read as a raster: give bbox too, or leave cellSize out")),
        _ => {}
    }
    let bad = |b: &String| b.is_empty() || b.contains(',') || b.chars().any(char::is_whitespace);
    let bands = texts("bands", if boxed { BOX_BANDS } else { BANDS })?.unwrap_or_default();
    if boxed && (bands.is_empty() || bands.iter().any(bad)) {
        return Err(invalid(BOX_BANDS));
    }
    if !boxed && p.get("bands").is_some_and(|b| !b.is_null()) && (!matches!(bands.len(), 1 | 3) || bands.iter().any(bad)) {
        return Err(invalid(BANDS));
    }
    let number = |key: &str, what: &str| match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_f64().map(Some).ok_or_else(|| invalid(&format!("{key} is a number: {what}"))),
    };
    let min = number("min", "the value drawn in the palette's first colour, or black")?;
    let max = number("max", "the value drawn in the palette's last colour, or full colour")?;
    let range = match (min, max) {
        (None, None) => None,
        (Some(min), Some(max)) if min < max => Some((min, max)),
        (Some(min), Some(max)) => return Err(invalid(&format!("min ({min}) must be less than max ({max})"))),
        _ => return Err(invalid("min and max go together: give both, or neither")),
    };
    let palette = match texts("palette", PALETTE)? {
        None => Vec::new(),
        Some(list) => {
            // A list's colours may have commas too.
            let list: Vec<String> = list.iter().flat_map(|c| c.split(',')).map(|c| c.trim().to_string()).collect();
            if list.iter().all(String::is_empty) {
                return Err(invalid(PALETTE));
            }
            list.iter()
                .map(|c| {
                    ee_maps::palette_colour(c)
                        .ok_or_else(|| invalid(&format!("palette colour {c:?} isn't a hex colour such as \"0000ff\" or \"#0000ff\"")))
                })
                .collect::<Result<Vec<_>, _>>()?
        }
    };
    if boxed && !palette.is_empty() {
        return Err(invalid(
            "palette doesn't go with bbox: the raster is drawn with the app's own colour ramps (raster.symbology); leave palette out",
        ));
    }
    if bands.len() == 3 && !palette.is_empty() {
        return Err(invalid("a palette colours one band: give one band in bands, or no palette"));
    }
    let name = match p.get("name") {
        None | Some(Value::Null) => None,
        Some(Value::String(n)) => Some(n.trim()).filter(|n| !n.is_empty()),
        Some(_) => return Err(invalid("name is text: the layer's name")),
    };
    let (name, name_cut) = match name {
        Some(n) => (super::within("name", "a tile layer's name", n, MAX_TILE_NAME)?, false),
        None => {
            let derived = match &image {
                Given::Asset(id) => id.rsplit('/').next().unwrap_or(id),
                Given::Expression(_) => COMPUTED,
            };
            derived_name(derived)
        }
    };
    Ok(Request { image, look: ee_maps::Look { bands, range, palette }, name, name_cut, cell })
}

/// Makes the image's map, or reads its box, off the window's thread; wrong parameters are
/// refused before that. The read-ahead always runs even with no session
/// yet, and `add` takes whatever result the worker produced (including a missing-session error),
/// so the window's thread never calls Earth Engine even if a sign-in finishes after the worker
/// ran. `ee_maps::create_map` checks Cancel (`rustgis_data::progress::check`) between its up to
/// four sequential HTTP requests (token renewal, map POST, and one 401 retry), and
/// `ee_pixels::read_box` before each of its requests and after each answer is placed, counting
/// them as progress; each blocking request itself has no Cancel check inside it and is bounded by
/// a timeout (30 s for a map, and more to send a large expression; for a box's request 2 minutes, or
/// 6 for an expression's). An expression is read there too, with no check inside: one parse of the
/// parameter's JSON.
#[cfg(not(target_arch = "wasm32"))]
fn prepare_add(s: &mut Session, p: &Value, _: super::reads::ReadContext) -> Result<super::reads::Preparation, String> {
    // Refused here, not left to the command: by then the view may be another.
    let r = request(p)?;
    let work = work(s, p, &r)?;
    let ahead = move || -> Ahead { (r, work()) };
    Ok(Some(super::reads::ahead("Add Earth Engine Layer", "ee.add".into(), ahead)).into())
}

/// The tile layer `ee.renew` renews and what it shows: the one named, else the one picked in the
/// Layers pane, else the map's only one.
fn renewable(s: &impl super::InputSource, p: &Value) -> Result<(usize, Arc<EarthEngineSource>), String> {
    let context = s.input_context();
    let tiles = &context.map().tiles;
    let keeps = |i: &usize| tiles.get(*i).is_some_and(|t| t.earth_engine.is_some());
    // One picked that an earlier RustGIS added is what is meant too: another isn't renewed for it.
    let shows = |i: &usize| tiles.get(*i).is_some_and(|t| t.earth_engine.is_some() || ee_maps::is_map(&t.url));
    let named = super::tiles::find(&context, p)?;
    // A recorded selector can have become ambiguous. Match find's index/name/id precedence,
    // but never renew the first of several matches just because it comes first now.
    if let Some(first) = named
        && super::f(p, "index").is_none()
    {
        let mut rest = tiles.iter().skip(first + 1);
        let ambiguous = if let Some(name) = ps(p, "name") {
            rest.any(|t| t.name.eq_ignore_ascii_case(name.trim()))
        } else {
            ps(p, "id").is_some_and(|id| rest.any(|t| t.id == id))
        };
        if ambiguous {
            return Err(ErrorCode::InvalidParameter.message("several tile layers match: give a unique name or the layer's index"));
        }
    }
    // One that can't be read ("index": "first") isn't taken for none: that would renew another.
    if named.is_none() && ["name", "index", "id"].iter().any(|key| p.get(key).is_some_and(|v| !v.is_null())) {
        return Err(ErrorCode::InvalidParameter.message("name and id are text, and index is a whole number (0 = top)"));
    }
    let i = match named.or_else(|| context.session.selected_tile().filter(shows)) {
        Some(i) => i,
        None => {
            let mut all = (0..tiles.len()).filter(keeps);
            match (all.next(), all.next()) {
                (Some(only), None) => only,
                (None, _) => return Err("the map has no Earth Engine tile layer that can be renewed: add one with ee.add".into()),
                _ => return Err("the map has several Earth Engine tile layers: give the name or index of one".into()),
            }
        }
    };
    let layer = tiles.get(i).ok_or("no tile layer at that index")?;
    let source = layer.earth_engine.clone().ok_or_else(|| {
        format!(
            "'{}' keeps no Earth Engine image to renew it from (one added by an earlier RustGIS doesn't): add it again with ee.add",
            layer.name
        )
    })?;
    Ok((i, source))
}

/// The request that makes the map of `source` again, checked as `ee.add`'s: a project's file is
/// anyone's.
fn request_again(source: &EarthEngineSource) -> Result<Request, String> {
    let mut p = json!({"asset": source.asset, "expression": source.expression, "min": source.min, "max": source.max});
    if !source.bands.is_empty() {
        p["bands"] = json!(source.bands);
    }
    if !source.palette.is_empty() {
        p["palette"] = json!(source.palette);
    }
    request(&p)
}

/// What a listing gives of `source`: all of it, by `ee.add`'s parameters, when `whole` (asked by
/// the user), else only which kind of image it is. An expression or asset ID may name private
/// assets and places, which the Assistant or an agent listing the layers didn't ask for.
pub(super) fn listed(source: &EarthEngineSource, whole: bool) -> Value {
    if whole {
        return json!(source);
    }
    json!({"image": if source.expression.is_some() { "computed" } else { "stored" }})
}

/// What the project keeps of `image` drawn with `look`, and of the box and cell size a raster was
/// read with.
#[cfg(not(target_arch = "wasm32"))]
fn source_of(image: &ee_maps::Image, look: ee_maps::Look, read: Option<([f64; 4], f64)>) -> Arc<EarthEngineSource> {
    let (asset, expression) = match image {
        ee_maps::Image::Asset(id) => (Some(id.clone()), None),
        ee_maps::Image::Expression(graph) => (None, Some(graph.to_string())),
    };
    let ((min, max), (bbox, cell_size)) = (look.range.unzip(), read.unzip());
    Arc::new(EarthEngineSource { asset, expression, bands: look.bands, min, max, palette: look.palette, bbox, cell_size })
}

/// Hashes what `source` holds without copying its expression text into a JSON string.
fn hash_source(source: &EarthEngineSource, hasher: &mut impl std::hash::Hasher) {
    use std::hash::Hash;
    source.asset.hash(hasher);
    source.expression.hash(hasher);
    source.bands.hash(hasher);
    source.min.map(f64::to_bits).hash(hasher);
    source.max.map(f64::to_bits).hash(hasher);
    source.palette.hash(hasher);
    source.bbox.map(|b| b.map(f64::to_bits)).hash(hasher);
    source.cell_size.map(f64::to_bits).hash(hasher);
}

/// Both add commands spend the signed-in project's quota, even for public images.
fn add_inputs(_: &super::InputContext<'_>, _: &Value) -> Result<super::Inputs, String> {
    let mut inputs = super::Inputs::layers([]);
    inputs.state["earthEngineSignIn"] = sign_in_identity(ee_auth::SignIn::now().as_ref());
    Ok(inputs)
}

/// Binds an approval to the layer, the image asked for, and the active Earth Engine sign-in.
fn renew_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    use std::hash::{DefaultHasher, Hasher};
    let (i, c) = renewable(input, p)?;
    let mut inputs = super::tiles::tile_inputs(input.map(), [i]);
    let mut digest = DefaultHasher::new();
    hash_source(&c, &mut digest);
    inputs.state["earthEngine"] = json!(digest.finish());
    inputs.state["earthEngineSignIn"] = sign_in_identity(ee_auth::SignIn::now().as_ref());
    Ok(inputs)
}

fn sign_in_identity(sign_in: Option<&ee_auth::SignIn>) -> Value {
    sign_in.map_or(Value::Null, |s| json!({"project": s.project(), "generation": s.generation()}))
}

/// Dispatch rechecks the plan, but the process-wide session can change afterwards. Pass
/// exactly the sign-in checked here to the request, including when it waits on a worker.
#[cfg(not(target_arch = "wasm32"))]
fn request_account(s: &Session) -> Result<Option<ee_auth::SignIn>, String> {
    if s.policy_user() {
        return Ok(ee_auth::SignIn::now());
    }
    checked_account(s.earth_engine_sign_in().ok_or(ee_maps::SIGN_IN_CHANGED)?)
}

#[cfg(not(target_arch = "wasm32"))]
fn checked_account(admitted: &Value) -> Result<Option<ee_auth::SignIn>, String> {
    let sign_in = ee_auth::SignIn::now();
    if *admitted != sign_in_identity(sign_in.as_ref()) {
        return Err(ee_maps::SIGN_IN_CHANGED.into());
    }
    Ok(sign_in)
}

/// Hides saved asset IDs, expressions and palette strings from scoped callers when a stored
/// Earth Engine record isn't valid, matching [`listed`].
fn scoped_record_error(err: String, user: bool) -> String {
    if user {
        return err;
    }
    ErrorCode::InvalidParameter.message("the layer's saved Earth Engine record isn't valid: add the layer again with ee.add")
}

/// Hides saved source details that Earth Engine's answer or an expression parse error might echo
/// to a scoped caller, while keeping sign-in and cancellation errors.
#[cfg(not(target_arch = "wasm32"))]
fn scoped_renew_error(err: String, user: bool) -> String {
    let sign_in = [ee_maps::NOT_SIGNED_IN, ee_maps::SIGN_IN_CHANGED, ee_maps::EXPIRED, ee_maps::REFUSED];
    if user || sign_in.contains(&err.as_str()) || err == rustgis_data::DataError::Cancelled.to_string() {
        return err;
    }
    if ErrorCode::from_message(&err) == Some(ErrorCode::InvalidParameter) {
        return scoped_record_error(err, false);
    }
    "Earth Engine couldn't renew this layer's map; check the layer in the app".into()
}

/// A layer's map made again for `ee.renew`, before the command ran: the layer it was made for (its
/// live identity), the address it had, what it shows and the new map.
#[cfg(not(target_arch = "wasm32"))]
struct Renewed {
    layer: u64,
    url: String,
    source: Arc<EarthEngineSource>,
    image: Given,
    map: Result<Asked<String>, String>,
}

/// Makes the layer's map off the window's thread, as [`prepare_add`] does: up to four HTTP
/// requests, with a look at Cancel between them. [`request_again`] checks the saved record's
/// shape and expression byte limit before spawning; parsing the expression's JSON runs in
/// [`map_of`] on the worker thread.
#[cfg(not(target_arch = "wasm32"))]
fn prepare_renew(s: &mut Session, p: &Value, _: super::reads::ReadContext) -> Result<super::reads::Preparation, String> {
    // Refused here, not left to the command: by then another layer may be picked.
    let user = s.policy_user();
    let (i, source) = renewable(s, p)?;
    let r = request_again(&source).map_err(|e| scoped_record_error(e, user))?;
    let (layer, url) = s.map().tiles.get(i).map(|t| (t.instance_id(), t.url.clone())).ok_or("no tile layer at that index")?;
    let sign_in = request_account(s)?;
    let image = r.image.clone();
    let work = move || Renewed { layer, url, source, image, map: map_of(sign_in, r.image, &r.look) };
    Ok(Some(super::reads::ahead("Renew Earth Engine Layer", "ee.renew".into(), work)).into())
}

/// A map of `image` drawn with `look`, asked for under `sign_in`.
#[cfg(not(target_arch = "wasm32"))]
fn map_of(sign_in: Option<ee_auth::SignIn>, image: Given, look: &ee_maps::Look) -> Result<Asked<String>, String> {
    let image = image.image()?;
    let sign_in = sign_in.ok_or(ee_maps::NOT_SIGNED_IN)?;
    let made = ee_maps::create_map(&sign_in, &image, look)?;
    Ok(Asked { sign_in, made })
}

/// Gives the layer the map made again; its place and settings stay.
fn renew(s: &mut Session, p: &Value) -> CmdResult {
    let (i, image, map) = map_again(s, p)?;
    let layer = s.map_mut().tiles.get_mut(i).ok_or("no tile layer at that index")?;
    layer.url = ee_maps::tiles_url(&map);
    let name = layer.name.clone();
    s.notify_text(kept_note(&name, &image), false);
    Ok(json!({"index": i, "name": name, "map": map}))
}

/// The layer to renew, by its index, its image and its new map: as [`prepare_renew`] made it, for
/// the layer it was asked for wherever that is by now, or made here (the command line waits).
#[cfg(not(target_arch = "wasm32"))]
fn map_again(s: &mut Session, p: &Value) -> Result<(usize, Given, String), String> {
    let user = s.policy_user();
    let Some(made) = super::reads::take::<Renewed>(s, "ee.renew") else {
        let (i, source) = renewable(s, p)?;
        let r = request_again(&source).map_err(|e| scoped_record_error(e, user))?;
        let map = map_of(request_account(s)?, r.image.clone(), &r.look).map_err(|e| scoped_renew_error(e, user))?.made()?;
        return Ok((i, r.image, map));
    };
    let map = made.map.map_err(|e| scoped_renew_error(e, user))?.made()?;
    let still = |t: &rustgis_map::TileLayer| {
        t.instance_id() == made.layer && t.url == made.url && t.earth_engine.as_ref().is_some_and(|now| *now == made.source)
    };
    let i = s.map().tiles.iter().position(still);
    let i = i.ok_or("the layer was changed or removed while Earth Engine made its map, which isn't used: renew it again")?;
    Ok((i, made.image, map))
}

#[cfg(target_arch = "wasm32")]
fn map_again(s: &mut Session, p: &Value) -> Result<(usize, Given, String), String> {
    let _ = request_again(&renewable(s, p)?.1).map_err(|e| scoped_record_error(e, s.policy_user()))?;
    Err("renewing an Earth Engine layer needs the desktop app or the command line, where ee.signIn signs in".into())
}

/// What Earth Engine made for `ee.add`: the image's map and what the project keeps to make it
/// again, or its box read as a raster. (The browser makes neither.)
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
enum Made {
    Map(String, Arc<EarthEngineSource>),
    Raster(Box<BoxRead>),
}

/// A box read as a raster layer (its GeoTIFF written for the project), its size and requests.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
struct BoxRead {
    layer: rustgis_map::RasterLayer,
    columns: u32,
    rows: u32,
    cell: f64,
    requests: usize,
    /// Whether Earth Engine's answer gave no no-data value.
    unmarked: bool,
}

/// What [`prepare_add`] made: the request as read then (its expression may be megabytes, so it isn't
/// read again) and what Earth Engine answered.
#[cfg(not(target_arch = "wasm32"))]
type Ahead = (Request, Result<Asked<Made>, String>);

/// What was made and the sign-in it was asked under ([`Asked::made`] looks at it again).
#[cfg(not(target_arch = "wasm32"))]
struct Asked<T> {
    sign_in: ee_auth::SignIn,
    made: T,
}

#[cfg(not(target_arch = "wasm32"))]
impl<T> Asked<T> {
    /// What was made, unless the user signed out or in again meanwhile.
    fn made(self) -> Result<T, String> {
        if self.sign_in.is_current() { Ok(self.made) } else { Err(ee_maps::SIGN_IN_CHANGED.into()) }
    }
}

/// The work of `ee.add` for `r`, planned here (the box, which may be the view, its requests and the
/// sign-in they are sent with) and run off the window's thread.
#[cfg(not(target_arch = "wasm32"))]
fn work(s: &Session, p: &Value, r: &Request) -> Result<Box<dyn FnOnce() -> Result<Asked<Made>, String> + Send>, String> {
    use crate::render::rustgis_tiles::ee_pixels;
    let (image, look) = (r.image.clone(), r.look.clone());
    let sign_in = request_account(s)?;
    let Some(cell) = r.cell else {
        return Ok(Box::new(move || {
            let image = image.image()?;
            let sign_in = sign_in.ok_or(ee_maps::NOT_SIGNED_IN)?;
            let map = ee_maps::create_map(&sign_in, &image, &look)?;
            Ok(Asked { sign_in, made: Made::Map(map, source_of(&image, look, None)) })
        }));
    };
    let invalid = |e: String| ErrorCode::InvalidParameter.message(&e);
    let bbox = super::layer::window_box_of(s, p).map_err(invalid)?;
    let grid = ee_pixels::plan(bbox, cell, look.bands.clone()).map_err(invalid)?;
    let name = r.name.clone();
    Ok(Box::new(move || {
        let image = image.image()?;
        let sign_in = sign_in.ok_or(ee_maps::NOT_SIGNED_IN)?;
        let (raster, requests) = ee_pixels::read_box(&sign_in, &image, &grid)?;
        let unmarked = raster.nodata.is_none();
        let tif = rustgis_data::raster::geotiff::write_all(&raster).map_err(|e| e.to_string())?;
        let mut layer = rustgis_map::RasterLayer::from_written(raster, format!("{name}.tif"), tif);
        // The box as resolved, which for "view" was the view.
        layer.earth_engine = Some(source_of(&image, look, Some((bbox, cell))));
        let (columns, rows, cell) = (grid.columns, grid.rows, grid.cell);
        Ok(Asked { sign_in, made: Made::Raster(Box::new(BoxRead { layer, columns, rows, cell, requests, unmarked })) })
    }))
}

/// What a saved project keeps of an Earth Engine layer, and what to do when it is reopened.
fn kept_note(name: &str, image: &Given) -> crate::notice_text::NoticeText {
    let key = match image {
        Given::Asset(_) => {
            "{name}: Earth Engine keeps this layer's map for a limited time. The project saves its address and its asset ID, never the sign-in: reopened later, its tiles say when the map has expired (HTTP 404) or when there is no sign-in for its project (HTTP 401); then sign in (ee.signIn) if needed and renew the layer (ee.renew)."
        }
        Given::Expression(_) => {
            "{name}: Earth Engine keeps this layer's map for a limited time. The project saves its address and its expression, with the asset IDs and coordinates in it, never the sign-in: reopened later, its tiles say when the map has expired (HTTP 404) or when there is no sign-in for its project (HTTP 401); then sign in (ee.signIn) if needed and renew the layer (ee.renew)."
        }
    };
    crate::notice_text::NoticeText::format(key, [("name", name.to_string().into())])
}

fn add(s: &mut Session, p: &Value) -> CmdResult {
    let (r, made) = made(s, p)?;
    add_made(s, &r, made)
}

/// Adds the layer of what Earth Engine made for `r`.
fn add_made(s: &mut Session, r: &Request, made: Made) -> CmdResult {
    let (map, source) = match made {
        Made::Map(map, source) => (map, source),
        Made::Raster(read) => return add_box(s, r, *read),
    };
    let tiles =
        json!({"url": ee_maps::tiles_url(&map), "kind": "raster", "name": r.name, "overlay": true, "attribution": "Google Earth Engine"});
    // The approved operation includes placing its result. Dispatching another command
    // here would require a second approval for a URL that only exists after the request.
    let mut added = super::tiles::add(s, &tiles)?;
    let layer = added["index"].as_u64().and_then(|i| s.map_mut().tiles.get_mut(i as usize));
    layer.ok_or("the layer added isn't on the map")?.earth_engine = Some(source);
    name_cut(s, r);
    s.notify_text(kept_note(&r.name, &r.image), false);
    added["map"] = json!(map);
    Ok(added)
}

/// Says a layer name derived from the asset ID was cut.
fn name_cut(s: &mut Session, r: &Request) {
    if r.name_cut {
        s.notify_loss(
            rustgis_data::loss::LossCode::ChangedCut,
            crate::notice_text::NoticeText::format(
                "{name}: layer name cut to {max} characters",
                [("name", r.name.clone().into()), ("max", MAX_TILE_NAME.to_string().into())],
            ),
        );
    }
}

/// Adds a box read as a raster layer, with `min` and `max` as its stretch, and says what was read.
fn add_box(s: &mut Session, r: &Request, read: BoxRead) -> CmdResult {
    let BoxRead { layer, columns, rows, cell, requests, unmarked } = read;
    let mut added = super::raster::add_file_raster(s, &r.name, layer, None, None)?;
    if let Some((min, max)) = r.look.range {
        // Apply the approved range to the new raster as part of this same operation.
        super::raster::stretch(s, &json!({"layer": added["layer"], "type": "custom", "min": min, "max": max}))?;
    }
    name_cut(s, r);
    s.notify_text(box_note(&r.name, (columns, rows, cell), requests, unmarked), false);
    added["read"] = json!({"columns": columns, "rows": rows, "cellSize": cell, "requests": requests});
    Ok(added)
}

/// What `ee.add` says of a box it read: `columns` × `rows` cells of `cell` degrees, in `requests`
/// requests, and when the answer gave no no-data value (`unmarked`), how masked cells may come.
fn box_note(name: &str, (columns, rows, cell): (u32, u32, f64), requests: usize, unmarked: bool) -> crate::notice_text::NoticeText {
    use crate::notice_text::NoticeText;
    let read = NoticeText::format(
        "{name}: {columns} × {rows} cells of {cell}° read from Earth Engine (requests: {requests}), counted against the project's quota. The project keeps these cells and what they were read from, never the sign-in: reopened, it doesn't ask Earth Engine again.",
        [
            ("name", name.to_string().into()),
            ("columns", columns.to_string().into()),
            ("rows", rows.to_string().into()),
            ("cell", cell.to_string().into()),
            ("requests", requests.to_string().into()),
        ],
    );
    if !unmarked {
        return read;
    }
    NoticeText::format(
        "{read} Earth Engine's answer gives no no-data value, so cells it masks may come as 0: unmask the image to another value in Earth Engine to tell them apart.",
        [("read", read)],
    )
}

/// What Earth Engine made before the command ran ([`prepare_add`]), or made here (the command
/// line waits).
#[cfg(not(target_arch = "wasm32"))]
fn made(s: &mut Session, p: &Value) -> Result<(Request, Made), String> {
    let (r, asked) = match super::reads::take::<Ahead>(s, "ee.add") {
        Some(ahead) => ahead,
        None => {
            let r = request(p)?;
            let asked = work(s, p, &r)?();
            (r, asked)
        }
    };
    Ok((r, asked?.made()?))
}

/// The browser doesn't sign in to Earth Engine (`ee.signIn`), so it can't make a map or read a box.
#[cfg(target_arch = "wasm32")]
fn made(_: &mut Session, p: &Value) -> Result<(Request, Made), String> {
    let r = request(p)?;
    let _ = (&r.image, &r.look, r.cell);
    Err("adding an Earth Engine image needs the desktop app or the command line, where ee.signIn signs in".into())
}

/// The session kept (never its tokens), and the sign-in under way or how the last one ended.
pub fn status() -> Value {
    let session = ee_auth::signed_in().map(session_of);
    let mut status = json!({"session": session, "signIn": progress(), "signOut": revocation()});
    if let w @ Value::String(_) = warning() {
        status["warning"] = w;
    }
    status
}

/// What may be shown of a session (never its tokens): a user's, signed in in the browser, or a
/// service account's, with its address.
fn session_of(i: ee_auth::Info) -> Value {
    let mut v = json!({
        "project": i.project,
        "kind": if i.account.is_some() { "serviceAccount" } else { "user" },
        "expires": crate::render::rustgis_tiles::earthdata::date_of(i.expires_at),
        "renews": i.renews,
        "expired": i.expired,
    });
    if let Some(account) = i.account {
        v["account"] = json!(account);
    }
    if let Some(e) = i.renewal_error {
        v["renewalError"] = json!(e);
    }
    if i.expired {
        v["note"] = json!(EXPIRED);
    }
    v
}

/// What `ee.status` says of a session whose access token has expired.
const EXPIRED: &str = "the access token has expired: sign in again (ee.signIn)";

/// What `ee.signIn` says of its serviceAccountKey parameter.
const KEY: &str = "serviceAccountKey is the path of a Google service account's JSON key file (text)";

/// What `ee.signOut` says of a service account's sign-in.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
const NOT_REVOKED: &str =
    "the service account's access token was forgotten here, not revoked at Google: it stays valid there until it expires";

#[cfg(not(target_arch = "wasm32"))]
fn progress() -> Value {
    use ee_auth::Progress;
    match ee_auth::progress() {
        Progress::Idle => json!({"state": "idle"}),
        Progress::Pending { project } => json!({"state": "pending", "project": project}),
        Progress::Done(i) => json!({"state": "signedIn", "project": i.project}),
        Progress::Failed(e) => json!({"state": "failed", "error": e}),
    }
}

/// How the last sign-out's revocation at Google went; null when none was sent.
#[cfg(not(target_arch = "wasm32"))]
fn revocation() -> Value {
    use ee_auth::Revoked;
    match ee_auth::revoked() {
        None => Value::Null,
        Some(Revoked::Sending) => json!({"state": "revoking"}),
        Some(Revoked::Done) => json!({"state": "revoked"}),
        Some(Revoked::Failed(e)) => json!({"state": "failed", "error": e}),
        Some(Revoked::NotRevoked) => json!({"state": "notRevoked", "note": NOT_REVOKED}),
    }
}

/// The browser doesn't sign in, so it doesn't revoke either.
#[cfg(target_arch = "wasm32")]
fn revocation() -> Value {
    Value::Null
}

/// What a cancelled sign-in replaced by a newer one left to say (a token it couldn't revoke).
#[cfg(not(target_arch = "wasm32"))]
fn warning() -> Value {
    ee_auth::warning().map_or(Value::Null, Value::from)
}

#[cfg(target_arch = "wasm32")]
fn warning() -> Value {
    Value::Null
}

/// The browser doesn't sign in (see `start`).
#[cfg(target_arch = "wasm32")]
fn progress() -> Value {
    json!({"state": "idle"})
}

/// `ee.signIn`'s project, refused unless it is a Google Cloud project ID.
fn project_of(p: &Value) -> Result<&str, String> {
    let project = ps(p, "project").map(str::trim).filter(|v| !v.is_empty()).ok_or_else(|| {
        required_parameter(
            p,
            "project",
            "project is the ID of your Google Cloud project registered for Earth Engine (text, such as my-ee-project)",
        )
    })?;
    if !ee_auth::valid_project(project) {
        // Not repeated: a secret pasted there reaches no result, notice or log.
        return Err(ErrorCode::InvalidParameter.message(
            "project isn't a Google Cloud project ID: 6 to 30 lowercase letters, digits and hyphens, starting with a letter and not ending with a hyphen",
        ));
    }
    Ok(project)
}

/// `ee.signIn`'s service account key file, if one is given (null: none), refused with what the
/// browser's sign-in takes beside it.
fn key_of(p: &Value) -> Result<Option<&str>, String> {
    let path = match p.get("serviceAccountKey") {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::String(k)) if !k.trim().is_empty() => k.trim(),
        Some(_) => return Err(ErrorCode::InvalidParameter.message(KEY)),
    };
    if ["clientId", "clientSecret", "port"].iter().any(|k| p.get(*k).is_some_and(|v| !v.is_null())) {
        return Err(ErrorCode::InvalidParameter.message(
            "serviceAccountKey signs in without the browser: leave out clientId, clientSecret and port, which are the browser's sign-in",
        ));
    }
    Ok(Some(path))
}

/// Reads the service account key and asks Google for an access token off the window's thread:
/// one file read and one token request, which has no Cancel check inside it and is bounded by its
/// timeout. A request the command refuses reads nothing.
#[cfg(not(target_arch = "wasm32"))]
fn prepare_sign_in(_s: &mut Session, p: &Value, _: super::reads::ReadContext) -> Result<super::reads::Preparation, String> {
    let (Ok(_), Ok(Some(path))) = (project_of(p), key_of(p)) else { return Ok(None.into()) };
    let path = std::path::PathBuf::from(path);
    Ok(Some(super::reads::ahead("Sign In to Earth Engine", "ee.signIn".into(), move || ee_auth::service_grant(&path))).into())
}

fn sign_in(s: &mut Session, p: &Value) -> CmdResult {
    let project = project_of(p)?;
    if let Some(path) = key_of(p)? {
        return sign_in_key(s, project, path);
    }
    let client_id = ps(p, "clientId").map(str::trim).filter(|v| !v.is_empty()).ok_or_else(|| {
        required_parameter(
            p,
            "clientId",
            "clientId is the client ID of a Desktop app OAuth client in your Google Cloud project (text, ending in .apps.googleusercontent.com), or give serviceAccountKey, the path of a service account's JSON key file, to sign in without a browser",
        )
    })?;
    if !ee_auth::valid_client_id(client_id) {
        return Err(ErrorCode::InvalidParameter.message("clientId isn't a Google OAuth client ID: it ends in .apps.googleusercontent.com"));
    }
    // Never echoed: a refusal names the parameter, not its value.
    let client_secret = match p.get("clientSecret") {
        None | Some(Value::Null) => None,
        Some(Value::String(c)) if c.trim().is_empty() => None,
        Some(Value::String(c)) if ee_auth::valid_client_secret(c.trim()) => Some(c.trim()),
        Some(Value::String(_)) => {
            return Err(ErrorCode::InvalidParameter.message(
                "clientSecret isn't a Google OAuth client secret: letters, digits, hyphens and underscores, as Google Cloud shows it",
            ));
        }
        Some(_) => {
            return Err(ErrorCode::InvalidParameter.message("clientSecret is text: the Desktop client's secret, as Google Cloud shows it"));
        }
    };
    let port = super::arcgis::callback_port(p, ee_auth::PORT)?;
    start(project, client_id, client_secret, port)
}

#[cfg(not(target_arch = "wasm32"))]
fn start(project: &str, client_id: &str, client_secret: Option<&str>, port: u16) -> CmdResult {
    let url = ee_auth::start_sign_in(project, client_id, client_secret, port)?;
    Ok(json!({"url": url, "project": project, "redirectUri": ee_auth::redirect_uri(port), "state": "pending"}))
}

#[cfg(target_arch = "wasm32")]
fn start(_project: &str, _client_id: &str, _client_secret: Option<&str>, _port: u16) -> CmdResult {
    Err("signing in to Earth Engine needs the desktop app or the command line".into())
}

/// Signs in with the service account key at `path`: its token, asked for before the command ran
/// ([`prepare_sign_in`]) or here (the command line waits), is kept for `project`.
#[cfg(not(target_arch = "wasm32"))]
fn sign_in_key(s: &mut Session, project: &str, path: &str) -> CmdResult {
    let path = std::path::Path::new(path);
    let (email, grant) = match super::reads::take::<Result<_, String>>(s, "ee.signIn") {
        Some(got) => got,
        None => ee_auth::service_grant(path),
    }?;
    let info = ee_auth::sign_in_service(project, path, email, grant);
    Ok(json!({"project": project, "state": "signedIn", "session": session_of(info)}))
}

#[cfg(target_arch = "wasm32")]
fn sign_in_key(_s: &mut Session, _project: &str, _path: &str) -> CmdResult {
    Err("signing in to Earth Engine with a service account's key needs the desktop app or the command line".into())
}

/// Cancels a sign-in under way first, so it can't keep a session after the sign-out, then forgets
/// the session and what was read with it, and revokes it at Google off the window's thread;
/// `ee.status` tells how that went.
fn sign_out(_s: &mut Session, _p: &Value) -> CmdResult {
    #[cfg(not(target_arch = "wasm32"))]
    ee_auth::cancel_sign_in();
    let revocation = ee_auth::sign_out_client();
    let signed_out = revocation.is_some();
    // Always: a session that ended by itself (Google refused its renewal) left what it read cached.
    crate::render::rustgis_tiles::cache::sign_out();
    #[cfg(not(target_arch = "wasm32"))]
    match revocation {
        Some((client_id, Some(r))) => ee_auth::revoke(client_id, r),
        Some((_, None)) => ee_auth::not_revoked(),
        None => {}
    }
    #[cfg(target_arch = "wasm32")]
    let _ = revocation;
    let mut out = json!({"signedOut": signed_out, "session": Value::Null});
    if signed_out {
        out["signOut"] = self::revocation();
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(target_arch = "wasm32"))]
    mod boxes;
    #[cfg(not(target_arch = "wasm32"))]
    mod composites;
    #[cfg(not(target_arch = "wasm32"))]
    mod expressions;
    #[cfg(not(target_arch = "wasm32"))]
    mod service;

    fn refusal(p: Value) -> String {
        Session::new(crate::Project::default()).run("ee.signIn", &p).unwrap_err()
    }

    fn add_refusal(p: Value) -> String {
        Session::new(crate::Project::default()).run("ee.add", &p).unwrap_err()
    }

    /// Each `ee.add` parameter is refused with what it takes; absent (or null), the request goes
    /// on to the sign-in, which is missing.
    #[test]
    fn add_refuses_bad_parameters_and_a_missing_sign_in() {
        let _turn = one_at_a_time();
        let _ = ee_auth::sign_out();
        let asset = "asset is an Earth Engine image's asset ID (text, such as USGS/SRTMGL1_003)";
        let either = format!("{asset}, or give expression, an image computed by Earth Engine");
        assert_eq!(add_refusal(json!({})), format!("[error.missing-parameter] {either}"));
        for junk in [json!(null), json!(false), json!(7), json!("  ")] {
            assert_eq!(add_refusal(json!({"asset": junk})), format!("[error.invalid-parameter] {either}"), "{junk}");
        }
        assert_eq!(
            add_refusal(json!({"asset": "USGS/SRTM GL1"})),
            "[error.invalid-parameter] asset \"USGS/SRTM GL1\" isn't an Earth Engine asset ID: parts of letters, digits, '_', '-' and '.' between single slashes, such as USGS/SRTMGL1_003"
        );
        let with = |key: &str, v: Value| {
            let mut p = json!({"asset": "USGS/SRTMGL1_003"});
            p[key] = v;
            add_refusal(p)
        };
        let bands = "[error.invalid-parameter] bands is one band name, or three for red, green and blue (a list of text without spaces or commas, such as [\"B4\", \"B3\", \"B2\"], or one text with commas, \"B4,B3,B2\")";
        for junk in [
            json!(false),
            json!(4),
            json!([]),
            json!(["B4", "B3"]),
            json!(["B 4"]),
            json!([" "]),
            json!([1]),
            json!("B4,,B2"),
            json!("B4,B3"),
            json!(["B4,B3,B2"]),
        ] {
            assert_eq!(with("bands", junk.clone()), bands, "{junk}");
        }
        assert_eq!(
            with("min", json!(false)),
            "[error.invalid-parameter] min is a number: the value drawn in the palette's first colour, or black"
        );
        assert_eq!(
            with("max", json!("9")),
            "[error.invalid-parameter] max is a number: the value drawn in the palette's last colour, or full colour"
        );
        assert_eq!(with("min", json!(1)), "[error.invalid-parameter] min and max go together: give both, or neither");
        let mut p = json!({"asset": "USGS/SRTMGL1_003", "min": 5, "max": 2});
        assert_eq!(add_refusal(p.clone()), "[error.invalid-parameter] min (5) must be less than max (2)");
        p["max"] = json!(5);
        assert_eq!(add_refusal(p), "[error.invalid-parameter] min (5) must be less than max (5)");
        let palette = "[error.invalid-parameter] palette is a list of hex colours, such as [\"0000ff\", \"#ff0000\"], for one band";
        for junk in [json!(false), json!([]), json!(""), json!([7])] {
            assert_eq!(with("palette", junk.clone()), palette, "{junk}");
        }
        assert_eq!(
            with("palette", json!(["0000ff", "red"])),
            "[error.invalid-parameter] palette colour \"red\" isn't a hex colour such as \"0000ff\" or \"#0000ff\""
        );
        assert_eq!(
            add_refusal(json!({"asset": "A/b", "bands": ["B4", "B3", "B2"], "palette": ["0000ff"]})),
            "[error.invalid-parameter] a palette colours one band: give one band in bands, or no palette"
        );
        assert_eq!(with("name", json!(false)), "[error.invalid-parameter] name is text: the layer's name");
        assert_eq!(
            with("name", json!("a".repeat(MAX_TILE_NAME + 1))),
            format!(
                "[error.invalid-parameter] name is {} characters: a tile layer's name takes at most {MAX_TILE_NAME}",
                MAX_TILE_NAME + 1
            )
        );
        // Good parameters, null ones taken as absent: the sign-in is what's missing.
        let good = json!({"asset": " USGS/SRTMGL1_003 ", "bands": "elevation", "min": -10, "max": 1e20, "palette": "#00f, ff0000",
            "name": null, "bbox": null});
        assert_eq!(add_refusal(good), "sign in to Earth Engine first (ee.signIn)");
        assert_eq!(with("bands", json!(" B4, B3 ,B2 ")), "sign in to Earth Engine first (ee.signIn)");
        for null in ["bands", "min", "palette"] {
            assert_eq!(with(null, Value::Null), "sign in to Earth Engine first (ee.signIn)", "{null}");
        }
    }

    /// Reads one request, head and body, from `stream`.
    #[cfg(not(target_arch = "wasm32"))]
    fn read_request(stream: &mut std::net::TcpStream) -> String {
        use std::io::Read;
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let n = stream.read(&mut chunk).unwrap_or(0);
            buf.extend_from_slice(&chunk[..n]);
            let text = String::from_utf8_lossy(&buf).to_string();
            if let Some(end) = text.find("\r\n\r\n") {
                let length = text[..end]
                    .lines()
                    .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0)))
                    .unwrap_or(0);
                if buf.len() >= end + 4 + length || n == 0 {
                    return text;
                }
            } else if n == 0 {
                return text;
            }
        }
    }

    /// A mock Earth Engine on 127.0.0.1 answering one request with `status` and `body`; the
    /// request goes to the receiver.
    #[cfg(not(target_arch = "wasm32"))]
    fn earth_engine(status: &str, body: &str) -> (String, std::sync::mpsc::Receiver<String>) {
        use std::io::Write;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let answer = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let (sent, received) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .spawn(move || {
                if let Ok((mut stream, _)) = listener.accept() {
                    let _ = sent.send(read_request(&mut stream));
                    let _ = stream.write_all(answer.as_bytes());
                }
            })
            .unwrap();
        (format!("http://{addr}"), received)
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn signed_in(refresh: Option<&str>) {
        use crate::render::rustgis_tiles::arcgis_auth::Grant;
        let soon = web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).unwrap().as_secs() as i64 + 3600;
        let grant = Grant {
            access_token: "ee-token".into(),
            refresh_token: refresh.map(str::to_string),
            expires_at: soon,
            username: String::new(),
        };
        ee_auth::sign_in("my-ee-project", "1-a.apps.googleusercontent.com", None, grant);
    }

    /// `ee.add` makes a map of the asset in the session's project, with its bearer token, and
    /// adds its tiles as a layer whose address holds no token; what a saved project keeps is said.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn add_makes_a_map_and_adds_its_tiles() {
        let _turn = one_at_a_time();
        let (base, asked) = earth_engine("200 OK", r#"{"name":"projects/my-ee-project/maps/m-1"}"#);
        ee_maps::set_test_api(Some(&base));
        signed_in(None);
        let mut s = Session::new(crate::Project::default());
        let p = json!({"asset": "USGS/SRTMGL1_003", "bands": ["elevation"], "min": 0, "max": 4000, "palette": ["#0000FF", "f00"]});
        let added = s.run("ee.add", &p);
        let request = asked.recv().unwrap();
        // Signed out first: no request with its token goes to Google in between.
        let _ = ee_auth::sign_out();
        ee_maps::set_test_api(None);
        let added = added.unwrap();
        assert_eq!(added["map"], "projects/my-ee-project/maps/m-1");
        let (head, body) = request.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("POST /v1/projects/my-ee-project/maps?fields=name HTTP/1.1"), "{head}");
        assert!(head.to_ascii_lowercase().contains("authorization: bearer ee-token"), "{head}");
        let look =
            ee_maps::Look { bands: vec!["elevation".into()], range: Some((0.0, 4000.0)), palette: vec!["0000ff".into(), "f00".into()] };
        assert_eq!(
            serde_json::from_str::<Value>(body).unwrap(),
            serde_json::from_str::<Value>(&ee_maps::map_request(&ee_maps::Image::Asset("USGS/SRTMGL1_003".into()), &look)).unwrap()
        );
        let tile = s.map().tiles.last().unwrap();
        assert_eq!(tile.url, format!("{base}/v1/projects/my-ee-project/maps/m-1/tiles/{{z}}/{{x}}/{{y}}"));
        assert_eq!(tile.name, "SRTMGL1_003");
        assert!(!tile.url.contains("ee-token"));
        let note = "SRTMGL1_003: Earth Engine keeps this layer's map for a limited time. The project saves its address and its asset ID, never the sign-in: reopened later, its tiles say when the map has expired (HTTP 404) or when there is no sign-in for its project (HTTP 401); then sign in (ee.signIn) if needed and renew the layer (ee.renew).";
        assert!(s.notices.iter().any(|n| n.text == note), "{:?}", s.notices);
        assert!(s.notices.iter().all(|n| n.loss() != Some(rustgis_data::loss::LossCode::ChangedCut)), "{:?}", s.notices);
    }

    /// A default layer name derived from an asset segment past `MAX_TILE_NAME` is cut with a
    /// `ChangedCut` loss notice.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn add_cuts_overlong_derived_name_with_loss_notice() {
        let _turn = one_at_a_time();
        let (base, asked) = earth_engine("200 OK", r#"{"name":"projects/my-ee-project/maps/m-cut"}"#);
        ee_maps::set_test_api(Some(&base));
        signed_in(None);
        let long_seg = "x".repeat(MAX_TILE_NAME + 5);
        let asset = format!("USGS/{long_seg}");
        let mut s = Session::new(crate::Project::default());
        let added = s.run("ee.add", &json!({"asset": asset}));
        let _ = asked.recv().unwrap();
        let _ = ee_auth::sign_out();
        ee_maps::set_test_api(None);
        assert!(added.is_ok(), "{added:?}");
        let tile = s.map().tiles.last().unwrap();
        assert_eq!(tile.name.chars().count(), MAX_TILE_NAME);
        assert!(tile.name.ends_with('\u{2026}'), "{}", tile.name);
        assert!(s.notices.iter().any(|n| n.loss() == Some(rustgis_data::loss::LossCode::ChangedCut)), "{:?}", s.notices);
    }

    /// The map is asked for off the window's thread even when no session was kept then: one
    /// signed in before the command runs isn't used on the window's thread, which never waits
    /// for Earth Engine.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn add_never_asks_earth_engine_on_the_window_thread() {
        let _turn = one_at_a_time();
        let _ = ee_auth::sign_out();
        let (base, asked) = earth_engine("200 OK", r#"{"name":"projects/my-ee-project/maps/m-2"}"#);
        ee_maps::set_test_api(Some(&base));
        let mut s = Session::new(crate::Project::default());
        let p = json!({"asset": "USGS/SRTMGL1_003"});
        let context = super::super::reads::ReadContext { command: "ee.add", name: "Add Earth Engine Layer", native: true };
        let work = prepare_add(&mut s, &p, context).unwrap().work.expect("the map is asked for ahead");
        // The worker, before any sign-in.
        let ready = work.run_here().unwrap();
        signed_in(None);
        let result = super::super::reads::placing(&mut s, Some(ready), |s| s.run("ee.add", &p));
        let reached = asked.recv_timeout(std::time::Duration::from_millis(300)).is_ok();
        // Signed out first: no request with its token goes to Google in between.
        let _ = ee_auth::sign_out();
        ee_maps::set_test_api(None);
        assert_eq!(result.unwrap_err(), "sign in to Earth Engine first (ee.signIn)");
        assert!(!reached, "the window's thread asked Earth Engine");
        assert!(s.map().tiles.is_empty());
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn assistant_scope() -> crate::policy::Scope {
        struct Live;
        impl crate::policy::Revocation for Live {
            fn allows(&self, _: crate::policy::Effects) -> bool {
                true
            }
        }
        crate::policy::Scope::assistant(1, Arc::new(Live))
    }

    /// Earth Engine refusing the token, with nothing to renew it: said, and no layer is added.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn add_says_a_refused_sign_in() {
        let _turn = one_at_a_time();
        let (base, asked) = earth_engine("401 Unauthorized", r#"{"error":{"code":401,"status":"UNAUTHENTICATED"}}"#);
        ee_maps::set_test_api(Some(&base));
        signed_in(None);
        let mut s = Session::new(crate::Project::default());
        let refused = s.run("ee.add", &json!({"asset": "USGS/SRTMGL1_003", "name": "Relief"}));
        let _ = asked.recv();
        // Signed out first: no request with its token goes to Google in between.
        let _ = ee_auth::sign_out();
        ee_maps::set_test_api(None);
        assert_eq!(refused.unwrap_err(), "Earth Engine refused the sign-in (HTTP 401): sign in again (ee.signIn)");
        assert!(s.map().tiles.is_empty());
    }

    /// Each parameter is refused, with what it takes, before any callback server listens.
    #[test]
    fn sign_in_refuses_bad_parameters_with_what_they_take() {
        let project = "project is the ID of your Google Cloud project registered for Earth Engine (text, such as my-ee-project)";
        assert_eq!(refusal(json!({})), format!("[error.missing-parameter] {project}"));
        for junk in [json!(null), json!(false), json!(7), json!("  ")] {
            assert_eq!(refusal(json!({"project": junk})), format!("[error.invalid-parameter] {project}"), "{junk}");
        }
        // Not repeated: a client secret pasted there reaches no result, notice or log.
        for bad in ["my project", "GOCSPX-pasted_3368"] {
            assert_eq!(
                refusal(json!({"project": bad})),
                "[error.invalid-parameter] project isn't a Google Cloud project ID: 6 to 30 lowercase letters, digits and hyphens, starting with a letter and not ending with a hyphen"
            );
        }
        // Spaces around a project ID are trimmed: the client ID is what's missing.
        let client = "clientId is the client ID of a Desktop app OAuth client in your Google Cloud project (text, ending in .apps.googleusercontent.com), or give serviceAccountKey, the path of a service account's JSON key file, to sign in without a browser";
        assert_eq!(refusal(json!({"project": " my-ee-project "})), format!("[error.missing-parameter] {client}"));
        for junk in [json!(null), json!(false), json!(["a"])] {
            assert_eq!(
                refusal(json!({"project": "my-ee-project", "clientId": junk})),
                format!("[error.invalid-parameter] {client}"),
                "{junk}"
            );
        }
        // Not repeated: a client secret pasted there reaches no result, notice or log.
        assert_eq!(
            refusal(json!({"project": "my-ee-project", "clientId": "GOCSPX-pasted_3368"})),
            "[error.invalid-parameter] clientId isn't a Google OAuth client ID: it ends in .apps.googleusercontent.com"
        );
        let ok = |port: Value| json!({"project": "my-ee-project", "clientId": "1-a.apps.googleusercontent.com", "port": port});
        for junk in [json!(false), json!(80), json!(7291.5), json!("seven")] {
            assert_eq!(refusal(ok(junk.clone())), "port is a whole number from 1024 to 65535", "{junk}");
        }
    }

    /// The session and the sign-in's progress are the process's: the tests that change them take
    /// turns (the hostile runs leave `ee.signOut` out, see `hostile_skips`).
    fn one_at_a_time() -> std::sync::MutexGuard<'static, ()> {
        static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());
        TURN.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A client secret of the wrong kind is refused without being repeated.
    #[test]
    fn a_client_secret_is_refused_without_its_value() {
        let with =
            |secret: Value| json!({"project": "my-ee-project", "clientId": "1-a.apps.googleusercontent.com", "clientSecret": secret});
        assert_eq!(
            refusal(with(json!("GOCSPX-has space"))),
            "[error.invalid-parameter] clientSecret isn't a Google OAuth client secret: letters, digits, hyphens and underscores, as Google Cloud shows it"
        );
        for junk in [json!(false), json!(7)] {
            assert_eq!(
                refusal(with(junk.clone())),
                "[error.invalid-parameter] clientSecret is text: the Desktop client's secret, as Google Cloud shows it",
                "{junk}"
            );
        }
    }

    /// A sign-in given a client secret keeps it out of its result, the session log and the
    /// notices; where its parameters are shown or kept (Copy as Code, the session log, an
    /// approval card), the secret is emptied by its name.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_client_secret_reaches_no_record() {
        let _turn = one_at_a_time();
        let secret = "GOCSPX-sentinel_3368";
        let mut s = Session::new(crate::Project::default());
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let params =
            json!({"project": "my-ee-project", "clientId": "1-a.apps.googleusercontent.com", "clientSecret": secret, "port": port});
        let result = s.run("ee.signIn", &params).unwrap();
        // A sign-out cancels the sign-in under way, so it can't keep a session after it.
        assert_eq!(s.run("ee.signOut", &json!({})).unwrap(), json!({"signedOut": false, "session": null}));
        assert_eq!(s.run("ee.status", &json!({})).unwrap()["signIn"], json!({"state": "failed", "error": "the sign-in was cancelled"}));
        let mut recording = Vec::new();
        s.log.write(&mut recording, false).unwrap();
        let text = format!("{result}\n{}\n{:?}", String::from_utf8(recording).unwrap(), s.notices);
        assert!(!text.contains("sentinel_3368"), "the client secret reached a record: {text}");
        let emptied = json!({"project": "my-ee-project", "clientId": "1-a.apps.googleusercontent.com", "clientSecret": "", "port": port});
        assert_eq!(crate::cmd::history::redacted(&params), emptied);
        assert_eq!(crate::project_log::review_params(&params).unwrap(), emptied);
    }

    /// An expired session is said, with what to do.
    #[test]
    fn status_says_an_expired_session() {
        let _turn = one_at_a_time();
        use crate::render::rustgis_tiles::arcgis_auth::Grant;
        let mut s = Session::new(crate::Project::default());
        assert_eq!(s.run("ee.status", &json!({})).unwrap()["session"], Value::Null);
        assert_eq!(s.run("ee.signOut", &json!({})).unwrap(), json!({"signedOut": false, "session": null}));
        let grant = Grant { access_token: "t".into(), refresh_token: None, expires_at: 1, username: String::new() };
        ee_auth::sign_in("my-ee-project", "1-a.apps.googleusercontent.com", None, grant);
        let session = s.run("ee.status", &json!({})).unwrap()["session"].clone();
        // Forgotten without sending its revocation: no request leaves the test.
        let _ = ee_auth::sign_out();
        assert_eq!((&session["expired"], &session["renews"]), (&json!(true), &json!(false)));
        assert_eq!(session["note"], "the access token has expired: sign in again (ee.signIn)");
    }
}
