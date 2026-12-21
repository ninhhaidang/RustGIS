//! Signing in to Earth Engine with a Google service account's key, for scripts and the command
//! line without a browser (#3368): RustGIS signs a JWT with the key's private key (RS256, RFC 7523)
//! and trades it at Google's token endpoint for an access token with [`SCOPE`]. The key file is
//! read again for each token and never kept: the session holds its path, the account's address
//! and the access token. Errors name the file and the field, never what the file holds.

use std::path::Path;

use base64::Engine;
use ring::signature::RsaKeyPair;
use serde_json::{Value, json};

use super::{SCOPE, TOKEN};
use crate::arcgis_auth::{Grant, form};

/// The largest key file read: Google's are about 2.4 KB.
const MAX_KEY_FILE: u64 = 64 << 10;
/// A signed assertion's lifetime, the longest Google takes (seconds).
const ASSERTION_LIFETIME: i64 = 3600;
/// How far back a signed assertion is dated, for a clock running ahead of Google's (seconds).
const CLOCK_SKEW: i64 = 10;
/// The grant type of a signed assertion (RFC 7523).
const JWT_BEARER: &str = "urn:ietf:params:oauth:grant-type:jwt-bearer";

/// What a service account's key gives: the account's address and its private key.
pub(super) struct Key {
    pub(super) email: String,
    pair: RsaKeyPair,
}

/// Reads the service account key file at `path`.
pub(super) fn read_key(path: &Path) -> Result<Key, String> {
    use std::io::Read;
    let shown = path.display().to_string();
    let unread = |e: std::io::Error| format!("couldn't read the service account key {shown}: {e}");
    // A pipe or a device would block the open or the read: only a regular file is opened.
    let not_a_file = || format!("{shown} isn't a service account key: it isn't a regular file");
    if !std::fs::metadata(path).map_err(unread)?.is_file() {
        return Err(not_a_file());
    }
    let file = std::fs::File::open(path).map_err(unread)?;
    if !file.metadata().map_err(unread)?.is_file() {
        return Err(not_a_file());
    }
    let mut text = Vec::new();
    file.take(MAX_KEY_FILE + 1).read_to_end(&mut text).map_err(unread)?;
    if text.len() as u64 > MAX_KEY_FILE {
        return Err(format!("{shown} isn't a service account key: it is larger than 64 KiB"));
    }
    parse_key(&text, &shown)
}

/// Reads a service account key file's text; `shown` names the file in errors.
pub(super) fn parse_key(text: &[u8], shown: &str) -> Result<Key, String> {
    let not = |why: &str| format!("{shown} isn't a service account key: {why}");
    let v: Value = serde_json::from_slice(text).map_err(|_| not("it isn't JSON"))?;
    if !v.is_object() {
        return Err(not("it isn't a JSON object"));
    }
    if v.get("type").and_then(Value::as_str) != Some("service_account") {
        return Err(not("its type isn't service_account"));
    }
    let field = |name: &str| {
        v.get(name).and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()).ok_or_else(|| not(&format!("it has no {name}")))
    };
    let email = field("client_email")?;
    if email.len() > 254 || !email.contains('@') || email.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(not("its client_email isn't an account's address"));
    }
    // A key file is untrusted: a signed assertion goes to Google's token endpoint, nowhere else.
    if field("token_uri")? != TOKEN {
        return Err(not(&format!("its token_uri isn't Google's token endpoint ({TOKEN})")));
    }
    let pem = field("private_key")?;
    let body = pem
        .strip_prefix("-----BEGIN PRIVATE KEY-----")
        .and_then(|p| p.trim_end().strip_suffix("-----END PRIVATE KEY-----"))
        .ok_or_else(|| not("its private_key isn't a PEM private key"))?;
    let b64: String = body.chars().filter(|c| !c.is_whitespace()).collect();
    let der = base64::engine::general_purpose::STANDARD.decode(b64).map_err(|_| not("its private_key isn't a PEM private key"))?;
    let pair = RsaKeyPair::from_pkcs8(&der).map_err(|_| not("its private_key isn't an RSA key"))?;
    Ok(Key { email: email.to_string(), pair })
}

/// The signed assertion (a JWT) asking Google for [`SCOPE`] for `key`'s account at `now` (Unix
/// seconds), dated [`CLOCK_SKEW`] back and valid for an hour from then.
pub(super) fn assertion(key: &Key, now: i64) -> Result<String, String> {
    let b64 = |b: &[u8]| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b);
    let header = json!({"alg": "RS256", "typ": "JWT"});
    let claims =
        json!({"iss": key.email, "scope": SCOPE, "aud": TOKEN, "iat": now - CLOCK_SKEW, "exp": now - CLOCK_SKEW + ASSERTION_LIFETIME});
    let signed = format!("{}.{}", b64(header.to_string().as_bytes()), b64(claims.to_string().as_bytes()));
    let mut signature = vec![0; key.pair.public().modulus_len()];
    key.pair
        .sign(&ring::signature::RSA_PKCS1_SHA256, &ring::rand::SystemRandom::new(), signed.as_bytes(), &mut signature)
        .map_err(|_| "couldn't sign the service account's token request".to_string())?;
    Ok(format!("{signed}.{}", b64(&signature)))
}

/// The token request trading `assertion` for an access token.
pub(super) fn token_body(assertion: &str) -> String {
    form(&[("grant_type", JWT_BEARER), ("assertion", assertion)])
}

/// The token request for the key at `path`, made at `now`: the request's form and the key's
/// account's address.
pub(super) fn request(path: &Path, now: i64) -> Result<(String, String), String> {
    let key = read_key(path)?;
    Ok((token_body(&assertion(&key, now)?), key.email))
}

/// Trades the key at `path` for an access token, the request sent by `post` to Google's token
/// endpoint. Gives the account's address and the grant.
pub(super) fn grant_using(path: &Path, post: impl FnOnce(&str, &str) -> Result<Vec<u8>, String>) -> Result<(String, Grant), String> {
    let now = super::now_secs();
    let (body, email) = request(path, now)?;
    let answer = post(TOKEN, &body)?;
    Ok((email, super::parse_grant(&answer, now)?))
}
