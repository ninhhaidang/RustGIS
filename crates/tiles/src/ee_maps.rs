//! Showing a Google Earth Engine image as tiles (#3368), with the sign-in of
//! [`ee_auth`](crate::ee_auth).
//!
//! Earth Engine's REST API makes a map of an image with `projects.maps.create`: the request names
//! the image by an expression graph (`Image.load` of a stored asset, or a computation written
//! elsewhere, #5550), the bands shown and how they are drawn (`visualizationOptions`: one value range,
//! a palette). Its answer names the map, whose tiles are then asked for at
//! `v1/{map}/tiles/{z}/{x}/{y}`, in Google Maps' XYZ scheme.
//! Every request carries the session's access token as a bearer token: the tile cache adds it to
//! requests for the session project's maps ([`authorization_for`]), renewed first when it is about
//! to expire, and a tile refused with HTTP 401 has its token renewed once ([`tile_refused`]).
//!
//! An Earth Engine map lasts a limited time: a layer whose map has expired has its tiles refused,
//! and is made again with `ee.renew`. The requests and answers are built and read here; the request
//! itself is desktop only.

use std::sync::Arc;
#[cfg(any(test, feature = "testing"))]
use std::sync::Mutex;

use serde_json::{Value, json};

/// Earth Engine's REST API.
pub const API: &str = "https://earthengine.googleapis.com";

/// What a refused map request says.
pub const REFUSED: &str = "Earth Engine refused the sign-in (HTTP 401): sign in again (ee.signIn)";

/// What a request without a session says.
pub const NOT_SIGNED_IN: &str = "sign in to Earth Engine first (ee.signIn)";

/// What a request with an expired session says.
pub const EXPIRED: &str = "the Earth Engine sign-in has expired: sign in again (ee.signIn)";

/// What a request says when the sign-in it was asked under has ended or been replaced.
pub const SIGN_IN_CHANGED: &str = "the Earth Engine sign-in this was asked under has ended or been replaced: run the command again";

/// What a refused tile says.
pub const TILE_REFUSED: &str = "Earth Engine refused this layer's tiles (HTTP 401): its map or the sign-in has expired; sign in (ee.signIn) and renew the layer (ee.renew), or add it again (ee.add) if an earlier RustGIS added it";

/// What a tile of a map Earth Engine no longer has says.
pub const MAP_GONE: &str = "Earth Engine no longer has this layer's map (HTTP 404): it has expired; renew the layer (ee.renew), or add it again (ee.add) if an earlier RustGIS added it";

/// A test's Earth Engine on 127.0.0.1, in place of [`API`].
#[cfg(any(test, feature = "testing"))]
static TEST_API: Mutex<Option<String>> = Mutex::new(None);
/// Whether a test's Earth Engine is set: until one is, no address is looked up under a lock.
#[cfg(any(test, feature = "testing"))]
static TESTING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Sends Earth Engine requests to a test's server on 127.0.0.1 instead (`None`: Google's), for
/// tests (`testing` feature). Panics on any other address, so a token is never sent elsewhere.
#[cfg(any(test, feature = "testing"))]
#[doc(hidden)]
pub fn set_test_api(url: Option<&str>) {
    // The host itself, not a prefix: `http://127.0.0.1:@elsewhere/` has 127.0.0.1 as user info.
    let local = |u: &str| {
        let port = u.strip_prefix("http://127.0.0.1:").unwrap_or("");
        !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit())
    };
    assert!(url.is_none_or(local), "a test Earth Engine is on 127.0.0.1");
    *TEST_API.lock().unwrap_or_else(|e| e.into_inner()) = url.map(str::to_string);
    TESTING.store(url.is_some(), std::sync::atomic::Ordering::SeqCst);
}

/// Where Earth Engine requests go.
pub fn api() -> String {
    #[cfg(any(test, feature = "testing"))]
    if let Some(url) = TEST_API.lock().unwrap_or_else(|e| e.into_inner()).clone() {
        return url;
    }
    API.to_string()
}

/// Whether `id` can be an Earth Engine asset ID (`USGS/SRTMGL1_003`,
/// `projects/mapbiomas-public/assets/…`): parts of letters, digits, `_`, `-` and `.` between
/// single slashes.
pub fn valid_asset(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 1024
        && id.split('/').all(|part| {
            !part.is_empty() && part != "." && part != ".." && part.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
        })
}

/// A palette colour as Earth Engine takes it (`ff0000`), from `ff0000`, `#ff0000`, `f00` or
/// `#f00`; `None` for anything else.
pub fn palette_colour(c: &str) -> Option<String> {
    let hex = c.strip_prefix('#').unwrap_or(c);
    (matches!(hex.len(), 3 | 6) && hex.bytes().all(|b| b.is_ascii_hexdigit())).then(|| hex.to_ascii_lowercase())
}

/// The most bytes of JSON a request may have: Earth Engine takes at most 10 MB.
pub const MAX_REQUEST: usize = 10_000_000;

/// What Earth Engine draws or reads: a stored image, or the image a computation makes (#5550).
#[derive(Clone, Debug, PartialEq)]
pub enum Image {
    /// An asset's ID ([`valid_asset`]).
    Asset(String),
    /// An expression graph's JSON ([`Image::from_expression`]), as text: it may be megabytes, and
    /// each request of a box repeats it.
    Expression(Arc<str>),
}

impl Image {
    /// The image of an expression graph in Earth Engine's REST form, `{"result", "values"}`, as
    /// `ee.Image.serialize()` writes it in Earth Engine's Python library. Only that form is checked:
    /// what the graph computes is Earth Engine's to accept or refuse.
    pub fn from_expression(graph: &Value) -> Result<Image, String> {
        let result = graph.get("result").and_then(Value::as_str);
        let node = result.and_then(|r| graph.get("values").and_then(Value::as_object).and_then(|v| v.get(r)));
        if node.is_none() {
            return Err("the JSON has no \"values\" with the one its \"result\" names".into());
        }
        Ok(Image::Expression(graph.to_string().into()))
    }

    /// The JSON of the expression graph Earth Engine computes the image from.
    fn graph(&self) -> Arc<str> {
        match self {
            Image::Asset(id) => {
                let load = json!({"functionInvocationValue": {"functionName": "Image.load", "arguments": {"id": {"constantValue": id}}}});
                json!({"result": "0", "values": {"0": load}}).to_string().into()
            }
            Image::Expression(graph) => graph.clone(),
        }
    }
}

/// How the image is drawn: the bands shown (none: Earth Engine's choice), the values shown from
/// the palette's first colour (or black) to its last (or full colour), and the palette.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Look {
    pub bands: Vec<String>,
    pub range: Option<(f64, f64)>,
    pub palette: Vec<String>,
}

/// The `projects.maps.create` request's body: `image` as PNG tiles (masked cells stay
/// transparent), drawn with `look`.
pub fn map_request(image: &Image, look: &Look) -> String {
    let mut body = json!({"fileFormat": "PNG"});
    if !look.bands.is_empty() {
        body["bandIds"] = json!(look.bands);
    }
    let mut vis = serde_json::Map::new();
    if let Some((min, max)) = look.range {
        vis.insert("ranges".into(), json!([{"min": min, "max": max}]));
    }
    if !look.palette.is_empty() {
        vis.insert("paletteColors".into(), json!(look.palette));
    }
    if !vis.is_empty() {
        body["visualizationOptions"] = Value::Object(vis);
    }
    with_expression(&image.graph(), &body)
}

/// The JSON of `body`, an object, and of `graph` as its `expression`.
pub(crate) fn with_expression(graph: &str, body: &Value) -> String {
    let body = body.to_string();
    let mut out = String::with_capacity(graph.len() + body.len() + 16);
    out.push_str("{\"expression\":");
    out.push_str(graph);
    let members = body.strip_prefix('{').unwrap_or(&body);
    if members != "}" {
        out.push(',');
    }
    out.push_str(members);
    out
}

/// Where `project`'s maps are made; only the new map's name is asked back.
pub fn maps_url(project: &str) -> String {
    format!("{}/v1/projects/{project}/maps?fields=name", api())
}

/// The map's name in Earth Engine's answer: `projects/{project}/maps/{id}`.
pub fn map_name(body: &[u8], project: &str) -> Result<String, String> {
    let v: Value = serde_json::from_slice(body).map_err(|_| "Earth Engine's answer isn't JSON".to_string())?;
    let name = v.get("name").and_then(Value::as_str).unwrap_or("");
    let id = name.strip_prefix(&format!("projects/{project}/maps/")).unwrap_or("");
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b)) {
        return Err("Earth Engine's answer names no map".into());
    }
    Ok(name.to_string())
}

/// The tile address of the map `name` (from [`map_name`]).
pub fn tiles_url(name: &str) -> String {
    format!("{}/v1/{name}/tiles/{{z}}/{{x}}/{{y}}", api())
}

/// Whether `url`, a tile layer's address, is an Earth Engine map's ([`tiles_url`]).
pub fn is_map(url: &str) -> bool {
    map_tile_project(&url.replace("{z}", "0").replace("{x}", "0").replace("{y}", "0")).is_some()
}

/// The project of `url` when it is exactly an Earth Engine map tile,
/// `{api}/v1/projects/{project}/maps/{id}/tiles/{z}/{x}/{y}`: no other segment, query or
/// fragment. Another host is told apart by its first bytes, without a lock.
pub fn map_tile_project(url: &str) -> Option<&str> {
    let rest = match url.strip_prefix(API) {
        Some(rest) => rest,
        #[cfg(any(test, feature = "testing"))]
        None if TESTING.load(std::sync::atomic::Ordering::Relaxed) => {
            let test = TEST_API.lock().unwrap_or_else(|e| e.into_inner()).clone()?;
            url.strip_prefix(test.as_str())?
        }
        None => return None,
    };
    let parts: Vec<&str> = rest.strip_prefix("/v1/projects/")?.split('/').collect();
    let &[project, "maps", id, "tiles", z, x, y] = parts.as_slice() else { return None };
    let digits = |t: &str| !t.is_empty() && t.len() <= 10 && t.bytes().all(|b| b.is_ascii_digit());
    let map_id = !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b));
    (crate::ee_auth::valid_project(project) && map_id && digits(z) && digits(x) && digits(y)).then_some(project)
}

/// What an Earth Engine refusal says: its own message, when it gives one.
pub fn refusal(status: u16, body: &[u8]) -> String {
    refusal_without(status, body, &[])
}

/// [`refusal`], what the request carried in `secrets` taken out of the message before
/// it is cut to 300 characters, so no part of it is left.
pub(crate) fn refusal_without(status: u16, body: &[u8], secrets: &[&str]) -> String {
    let message = serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| v.pointer("/error/message").and_then(Value::as_str).map(str::to_string))
        .map(|m| secrets.iter().filter(|secret| !secret.is_empty()).fold(m, |m, secret| m.replace(secret, "…")))
        .map(|m| m.chars().take(300).collect::<String>())
        .filter(|m| !m.trim().is_empty());
    match message {
        Some(m) => format!("Earth Engine answered HTTP {status}: {m}"),
        None => format!("Earth Engine answered HTTP {status}"),
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use native::*;

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use crate::ee_auth::SignIn;

    /// The bearer token for a request to `url`, a map tile of the session's project (renewed
    /// first when it is about to expire); `None` for any other address or if the session changed
    /// project during renewal.
    pub fn authorization_for(url: &str) -> Option<String> {
        let project = super::map_tile_project(url)?;
        crate::ee_auth::authorization_fresh_for(project)
    }

    /// What an Earth Engine map's tile answering `status` says: refused (401; a saved layer
    /// reopened without a sign-in too), or its map gone (404: Earth Engine draws a place without
    /// data as a transparent tile, so a missing tile means a missing map). A refused tile of the
    /// session's project has its token renewed with the next request, once
    /// ([`crate::ee_auth::refused`]). `None` for another address or status.
    pub fn tile_refused(url: &str, status: u16) -> Option<&'static str> {
        let project = super::map_tile_project(url)?;
        match status {
            401 => {
                if crate::ee_auth::signed_in().is_some_and(|i| i.project == project) {
                    crate::ee_auth::refused(None);
                }
                Some(super::TILE_REFUSED)
            }
            404 => Some(super::MAP_GONE),
            _ => None,
        }
    }

    /// Makes a map of `image` drawn with `look` in the project of `sign_in` and returns its name.
    /// Refused with HTTP 401, the token is renewed once and the request sent again.
    pub fn create_map(sign_in: &SignIn, image: &super::Image, look: &super::Look) -> Result<String, String> {
        create_map_using(sign_in, image, look, &mut post_json, &mut |url, body| crate::arcgis_auth::post_form_to("Google", url, body))
    }

    /// How long a request with `bytes` of JSON may take: 30 s, and 10 s more for each megabyte sent.
    fn wait_for(bytes: usize) -> std::time::Duration {
        std::time::Duration::from_secs(30 + bytes as u64 / 100_000)
    }

    /// The status and body of a JSON POST to `url` with `authorization`.
    fn post_json(url: &str, authorization: &str, body: &str) -> Result<(u16, Vec<u8>), String> {
        let resp = crate::arcgis_auth::agent(true)
            .post(url)
            .config()
            .timeout_global(Some(wait_for(body.len())))
            .build()
            .header("Authorization", authorization)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json")
            .send(body)
            .map_err(|e| format!("couldn't reach Earth Engine: {e}"))?;
        let status = resp.status().as_u16();
        Ok((status, crate::cache::read_bounded(resp.into_body(), 1 << 20)?))
    }

    /// [`create_map`], its requests sent by `post` (Earth Engine's) and `renew` (the token
    /// endpoint's). Looks at Cancel ([`rustgis_data::progress::check`]) between its up to four
    /// sequential HTTP requests; each blocking request itself has no check inside it and is bounded
    /// by its timeout ([`wait_for`]; 30 s for a renewal).
    pub(crate) fn create_map_using(
        sign_in: &SignIn,
        image: &super::Image,
        look: &super::Look,
        post: &mut dyn FnMut(&str, &str, &str) -> Result<(u16, Vec<u8>), String>,
        renew: &mut dyn FnMut(&str, &str) -> Result<Vec<u8>, String>,
    ) -> Result<String, String> {
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        let body = super::map_request(image, look);
        let answer = post_renewing(sign_in, &super::maps_url(sign_in.project()), &body, &mut false, post, renew)?;
        super::map_name(&answer, sign_in.project())
    }

    /// Sends `body` to `url` with the token of `sign_in` (renewed first when it is about to expire) and
    /// returns a successful answer. Refused with HTTP 401 while `renewed` is false, the token is
    /// renewed once and the request sent again; any other refusal says Earth Engine's message,
    /// without the token, and a sign-in that ended or was replaced stops it. A `body` past
    /// [`super::MAX_REQUEST`] isn't sent. Looks at Cancel before each request and before a renewal.
    pub(crate) fn post_renewing(
        sign_in: &SignIn,
        url: &str,
        body: &str,
        renewed: &mut bool,
        post: &mut dyn FnMut(&str, &str, &str) -> Result<(u16, Vec<u8>), String>,
        renew: &mut dyn FnMut(&str, &str) -> Result<Vec<u8>, String>,
    ) -> Result<Vec<u8>, String> {
        if body.len() > super::MAX_REQUEST {
            return Err(format!(
                "the request with the expression is {} bytes of JSON, and Earth Engine takes at most {}: keep large geometries in an asset",
                body.len(),
                super::MAX_REQUEST
            ));
        }
        // Replaced (not ended, as a refused renewal ends it) by another sign-in, or expired.
        let ended = || if sign_in.is_current() || SignIn::now().is_none() { super::EXPIRED } else { super::SIGN_IN_CHANGED };
        let mut auth = sign_in.authorization_fresh_using(|u, b| renew(u, b)).ok_or_else(ended)?;
        loop {
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
            let (status, answer) = post(url, &auth, body)?;
            match status {
                200..=299 => return Ok(answer),
                // Renewed once (or renewed since by another request), then sent again.
                401 if !*renewed => {
                    rustgis_data::progress::check().map_err(|e| e.to_string())?;
                    *renewed = true;
                    crate::ee_auth::refused(Some(&auth));
                    match sign_in.authorization_fresh_using(|u, b| renew(u, b)) {
                        Some(fresh) if fresh != auth => auth = fresh,
                        None if !sign_in.is_current() && SignIn::now().is_some() => return Err(super::SIGN_IN_CHANGED.into()),
                        _ => return Err(super::REFUSED.into()),
                    }
                }
                401 => return Err(super::REFUSED.into()),
                _ => return Err(super::refusal_without(status, &answer, &[auth.strip_prefix("Bearer ").unwrap_or(&auth)])),
            }
        }
    }
}

#[cfg(test)]
mod tests;
