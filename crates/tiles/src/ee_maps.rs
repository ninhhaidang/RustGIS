//! Showing a Google Earth Engine asset as tiles (#3368), with the sign-in of
//! [`ee_auth`](crate::ee_auth).
//!
//! Earth Engine's REST API makes a map of an image with `projects.maps.create`: the request names
//! the image by an expression graph (here only `Image.load` of the asset), the bands shown and how
//! they are drawn (`visualizationOptions`: one value range, a palette). Its answer names the map,
//! whose tiles are then asked for at `v1/{map}/tiles/{z}/{x}/{y}`, in Google Maps' XYZ scheme.
//! Every request carries the session's access token as a bearer token: the tile cache adds it to
//! requests for the session project's maps ([`authorization_for`]), renewed first when it is about
//! to expire, and a tile refused with HTTP 401 has its token renewed once ([`tile_refused`]).
//!
//! An Earth Engine map lasts a limited time: a layer whose map has expired has its tiles refused,
//! and is added again with `ee.add`. The requests and answers are built and read here; the request
//! itself is desktop only.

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

/// What a refused tile says.
pub const TILE_REFUSED: &str = "Earth Engine refused this layer's tiles (HTTP 401): its map or the sign-in has expired; sign in (ee.signIn) and add the asset again (ee.add)";

/// What a tile of a map Earth Engine no longer has says.
pub const MAP_GONE: &str = "Earth Engine no longer has this layer's map (HTTP 404): it has expired; add the asset again (ee.add)";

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

/// How the asset is drawn: the bands shown (none: Earth Engine's choice), the values shown from
/// the palette's first colour (or black) to its last (or full colour), and the palette.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Look {
    pub bands: Vec<String>,
    pub range: Option<(f64, f64)>,
    pub palette: Vec<String>,
}

/// The `projects.maps.create` request's body: the asset loaded as an image, as PNG tiles (masked
/// cells stay transparent), drawn with `look`.
pub fn map_request(asset: &str, look: &Look) -> Value {
    let load = json!({"functionInvocationValue": {"functionName": "Image.load", "arguments": {"id": {"constantValue": asset}}}});
    let mut body = json!({"expression": {"result": "0", "values": {"0": load}}, "fileFormat": "PNG"});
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
    body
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
    refusal_without(status, body, "")
}

/// [`refusal`], `token` (when not empty) taken out of the message before it is cut to 300
/// characters, so no part of it is left.
pub(crate) fn refusal_without(status: u16, body: &[u8], token: &str) -> String {
    let message = serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| v.pointer("/error/message").and_then(Value::as_str).map(str::to_string))
        .map(|m| if token.is_empty() { m } else { m.replace(token, "…") })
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

    /// Makes a map of `asset` drawn with `look` in the session's project and returns its name.
    /// Refused with HTTP 401, the token is renewed once and the request sent again.
    pub fn create_map(asset: &str, look: &super::Look) -> Result<String, String> {
        create_map_using(asset, look, &mut post_json, &mut |url, body| crate::arcgis_auth::post_form_to("Google", url, body))
    }

    /// The status and body of a JSON POST to `url` with `authorization`.
    fn post_json(url: &str, authorization: &str, body: &str) -> Result<(u16, Vec<u8>), String> {
        let resp = crate::arcgis_auth::agent(true)
            .post(url)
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
    /// by `arcgis_auth`'s 30 s timeout.
    pub(crate) fn create_map_using(
        asset: &str,
        look: &super::Look,
        post: &mut dyn FnMut(&str, &str, &str) -> Result<(u16, Vec<u8>), String>,
        renew: &mut dyn FnMut(&str, &str) -> Result<Vec<u8>, String>,
    ) -> Result<String, String> {
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        let project = crate::ee_auth::signed_in().ok_or(super::NOT_SIGNED_IN)?.project;
        let body = super::map_request(asset, look).to_string();
        let answer = post_renewing(&project, &super::maps_url(&project), &body, &mut false, post, renew)?;
        super::map_name(&answer, &project)
    }

    /// Sends `body` to `url` with `project`'s token (renewed first when it is about to expire) and
    /// returns a successful answer. Refused with HTTP 401 while `renewed` is false, the token is
    /// renewed once and the request sent again; any other refusal says Earth Engine's message,
    /// without the token. Looks at Cancel before each request and before a renewal.
    pub(crate) fn post_renewing(
        project: &str,
        url: &str,
        body: &str,
        renewed: &mut bool,
        post: &mut dyn FnMut(&str, &str, &str) -> Result<(u16, Vec<u8>), String>,
        renew: &mut dyn FnMut(&str, &str) -> Result<Vec<u8>, String>,
    ) -> Result<Vec<u8>, String> {
        let mut auth = crate::ee_auth::authorization_fresh_for_using(project, |u, b| renew(u, b)).ok_or(super::EXPIRED)?;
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
                    match crate::ee_auth::authorization_fresh_for_using(project, |u, b| renew(u, b)) {
                        Some(fresh) if fresh != auth => auth = fresh,
                        _ => return Err(super::REFUSED.into()),
                    }
                }
                401 => return Err(super::REFUSED.into()),
                _ => return Err(super::refusal_without(status, &answer, auth.strip_prefix("Bearer ").unwrap_or(&auth))),
            }
        }
    }
}

#[cfg(test)]
mod tests;
