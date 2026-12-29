//! Signing in to ArcGIS: an ArcGIS Online organization or an ArcGIS Enterprise portal, so that
//! its secured services (which otherwise answer error 499, "Token Required") can be read.
//!
//! The sign-in is OAuth 2.0 authorization code with PKCE (S256) in the system browser: the user
//! signs in on the portal's own page (its SSO and MFA included), so RustGIS never sees a password.
//! The portal sends the browser back to a short-lived server on this computer at
//! [`redirect_uri`] (`http://127.0.0.1:7290/arcgis/callback` by default). ArcGIS accepts only
//! the redirect addresses an app registration lists, exactly, so the portal's administrator
//! registers that address with the OAuth client id the user gives.
//!
//! A token kept here goes, in the `X-Esri-Authorization` header ([`with_token`]'s `token`
//! parameter in the browser, so the portal's and any proxy's request logs may keep it there, as
//! with ArcGIS's own web apps), only to the addresses its
//! session covers ([`Scope`]): the portal itself and, for ArcGIS Online, the organization's
//! hosted services (`*.arcgis.com/<org id>/…`); for ArcGIS Enterprise, the portal's host and
//! its federated servers. A token given with a service's address (`…/FeatureServer?token=…`,
//! [`adopt_url_token`]) covers that ArcGIS Server only. Tokens live in memory for the session:
//! never in a project, a connection or the settings. Access tokens are renewed with the refresh
//! token before they expire, and a sign-out revokes the refresh token.
//!
//! The requests and answers are built and read here (sans I/O); the callback server, the
//! renewal and the revocation are desktop only.

use std::sync::Mutex;

use serde_json::Value;

/// ArcGIS Online's portal.
pub const ONLINE: &str = "https://www.arcgis.com";
/// The callback server's port, unless another is given.
pub const PORT: u16 = 7290;
/// The callback's path.
pub const CALLBACK: &str = "/arcgis/callback";
/// An access token is renewed this long before it expires (seconds).
const REFRESH_MARGIN: i64 = 60;
/// After the portal couldn't be reached for a renewal, how long until it is tried again (seconds).
const RETRY_RENEWAL: i64 = 30;
/// RustGIS's own OAuth app on ArcGIS Online, used when no client id is given for an ArcGIS Online
/// portal (an Enterprise portal registers its own). Its redirect URLs are the desktop's
/// [`redirect_uri`] for [`PORT`] and the web app's callback page (`oauth-callback.html`) at
/// https://web.rustgis.app and `trunk serve`'s http://127.0.0.1:8772. A client id isn't a secret.
pub const DEFAULT_CLIENT_ID: &str = "nD2lKYqFqsaddfuD";
/// The web app's callback page, next to its index.
pub const WEB_CALLBACK: &str = "oauth-callback.html";
/// The session asked for: two weeks (the longest ArcGIS gives), in minutes.
const EXPIRATION_MINUTES: &str = "20160";
/// The longest token kept (ArcGIS's are a few hundred characters).
const MAX_TOKEN: usize = 8 << 10;
/// The most sessions kept (one per portal or server).
const MAX_SESSIONS: usize = 64;
/// The most federated servers a session covers.
const MAX_SERVERS: usize = 64;

/// The redirect address of a sign-in whose callback server listens on `port`.
pub fn redirect_uri(port: u16) -> String {
    format!("http://127.0.0.1:{port}{CALLBACK}")
}

/// An HTTPS address's origin (`https://host[:port]`, lowercase) and path (`/` when empty),
/// without its query or fragment. `None` for anything else, or an address with user info.
fn split(url: &str) -> Option<(String, String)> {
    let rest = url.get(..8).filter(|s| s.eq_ignore_ascii_case("https://")).and_then(|_| url.get(8..))?;
    let rest = rest.split(['?', '#']).next()?;
    let (authority, path) = rest.find('/').map_or((rest, "/"), |i| rest.split_at(i));
    if authority.is_empty() || authority.contains(['@', '\\', '[', ']']) || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let authority = authority.to_ascii_lowercase();
    let (host, port) = authority.split_once(':').map_or((authority.as_str(), None), |(h, p)| (h, Some(p)));
    let host = host.trim_end_matches('.');
    if host.is_empty() || port.is_some_and(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    let origin = match port.filter(|p| *p != "443") {
        Some(p) => format!("https://{host}:{p}"),
        None => format!("https://{host}"),
    };
    Some((origin, path.to_string()))
}

fn host_of(origin: &str) -> &str {
    let h = origin.strip_prefix("https://").unwrap_or(origin);
    h.split(':').next().unwrap_or(h)
}

/// A portal's base address: `https://www.arcgis.com` for blank, an organization's
/// (`https://myorg.maps.arcgis.com`) or an Enterprise portal's (`https://gis.example.org/portal`).
/// Takes the base, its home page or any `/sharing/rest…` address. Only HTTPS: tokens go there.
pub fn portal_base(input: &str) -> Result<String, String> {
    let raw = input.trim();
    if raw.is_empty() {
        return Ok(ONLINE.to_string());
    }
    let (origin, path) =
        split(raw).ok_or_else(|| rustgis_data::diagnostics::message_with_address(raw, "a portal is given by its https:// address"))?;
    if crate::address::reach(&origin) == crate::address::Reach::Forbidden {
        return Err(rustgis_data::diagnostics::message_with_address(raw, "that address is never fetched"));
    }
    if origin == "https://arcgis.com" {
        return Ok(ONLINE.to_string());
    }
    let mut kept = Vec::new();
    for part in path.split('/').filter(|p| !p.is_empty()) {
        if ["sharing", "home", "apps", "rest"].iter().any(|s| part.eq_ignore_ascii_case(s)) {
            break;
        }
        kept.push(part);
    }
    // An ArcGIS Online organization's portal is at its root.
    if is_online_host(host_of(&origin)) {
        kept.clear();
    }
    Ok(if kept.is_empty() { origin } else { format!("{origin}/{}", kept.join("/")) })
}

fn is_online_host(host: &str) -> bool {
    host == "arcgis.com" || host.ends_with(".arcgis.com")
}

/// Whether a portal base is ArcGIS Online (www.arcgis.com or an organization's address).
pub fn is_online(portal: &str) -> bool {
    split(portal).is_some_and(|(origin, _)| is_online_host(host_of(&origin)))
}

/// A portal's OAuth 2.0 endpoint (`authorize`, `token` or `revokeToken`). An ArcGIS Online
/// organization's tokens are asked of www.arcgis.com (the only one a web page may read the
/// answers of); its users sign in on its own page.
pub fn endpoint(portal: &str, name: &str) -> String {
    let base = if name != "authorize" && is_online(portal) { ONLINE } else { portal };
    format!("{base}/sharing/rest/oauth2/{name}")
}

/// Percent-encodes a form or query value.
fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub(crate) fn form(params: &[(&str, &str)]) -> String {
    params.iter().map(|(k, v)| format!("{k}={}", encode(v))).collect::<Vec<_>>().join("&")
}

pub use rustgis_data::address::query_params;

/// Whether `id` looks like an OAuth client id (ArcGIS's are 16 letters and digits).
pub fn valid_client_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

pub(crate) fn valid_token(t: &str) -> bool {
    !t.is_empty() && t.len() <= MAX_TOKEN && t.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.~+/=".contains(&b))
}

/// The PKCE challenge (S256) of a verifier.
pub fn pkce_challenge(verifier: &str) -> String {
    use base64::Engine;
    use sha2::Digest;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(verifier.as_bytes()))
}

/// The portal's sign-in page.
pub fn authorize_url(portal: &str, client_id: &str, redirect_uri: &str, challenge: &str, state: &str) -> String {
    let query = form(&[
        ("client_id", client_id),
        ("response_type", "code"),
        ("redirect_uri", redirect_uri),
        ("code_challenge", challenge),
        ("code_challenge_method", "S256"),
        ("state", state),
        ("expiration", EXPIRATION_MINUTES),
    ]);
    format!("{}?{query}", endpoint(portal, "authorize"))
}

/// The form exchanging the browser's code for tokens.
pub fn exchange_body(client_id: &str, code: &str, redirect_uri: &str, verifier: &str) -> String {
    form(&[
        ("f", "json"),
        ("grant_type", "authorization_code"),
        ("client_id", client_id),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("code_verifier", verifier),
    ])
}

/// The form renewing an access token.
pub fn refresh_body(client_id: &str, refresh_token: &str) -> String {
    form(&[("f", "json"), ("grant_type", "refresh_token"), ("client_id", client_id), ("refresh_token", refresh_token)])
}

/// The form revoking a refresh token (or, without one, the access token).
pub fn revoke_body(client_id: &str, token: &str, refresh: bool) -> String {
    let hint = if refresh { "refresh_token" } else { "access_token" };
    form(&[("f", "json"), ("client_id", client_id), ("auth_token", token), ("token_type_hint", hint)])
}

/// The tokens a token request gave.
#[derive(Clone, PartialEq, Eq)]
pub struct Grant {
    pub access_token: String,
    pub refresh_token: Option<String>,
    /// Unix seconds.
    pub expires_at: i64,
    pub username: String,
}

impl std::fmt::Debug for Grant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Grant").field("username", &self.username).field("expires_at", &self.expires_at).finish_non_exhaustive()
    }
}

/// Reads a token answer: ArcGIS reports a refusal as HTTP 200 with an `error` object.
pub fn parse_grant(body: &[u8], now: i64) -> Result<Grant, String> {
    let v: Value = serde_json::from_slice(body).map_err(|_| "the portal's token answer isn't JSON".to_string())?;
    if let Some(e) = v.get("error") {
        let why = e
            .get("error_description")
            .or_else(|| e.get("message"))
            .and_then(Value::as_str)
            .or_else(|| e.get("details").and_then(Value::as_array).and_then(|d| d.first()).and_then(Value::as_str))
            .unwrap_or("(no message)");
        return Err(format!("the portal refused the sign-in: {}", why.chars().take(300).collect::<String>()));
    }
    let token = v.get("access_token").and_then(Value::as_str).filter(|t| valid_token(t)).ok_or("the portal gave no access token")?;
    let refresh = v.get("refresh_token").and_then(Value::as_str).filter(|t| valid_token(t)).map(str::to_string);
    let lifetime = v.get("expires_in").and_then(Value::as_i64).filter(|s| *s > 0).unwrap_or(1800).min(366 * 86_400);
    let username = v.get("username").and_then(Value::as_str).unwrap_or("").chars().take(200).collect();
    Ok(Grant { access_token: token.to_string(), refresh_token: refresh, expires_at: now.saturating_add(lifetime), username })
}

/// Where a session's token may go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Addresses at this origin whose path starts with this (lowercase, ending in `/`).
    Prefix { origin: String, path: String },
    /// An ArcGIS Online organization's hosted services: an `*.arcgis.com` address with its id as
    /// its path's first or second part (`services1.arcgis.com/<id>/…`, `tiles.arcgis.com/tiles/<id>/…`).
    Org(String),
}

impl Scope {
    fn prefix(url: &str) -> Option<Scope> {
        let (origin, path) = split(url)?;
        let mut path = path.to_ascii_lowercase();
        if !path.ends_with('/') {
            path.push('/');
        }
        Some(Scope::Prefix { origin, path })
    }

    fn covers(&self, origin: &str, path: &str) -> bool {
        // A path whose dot segments or encoded/backslash separators a client or server would
        // resolve (`/server/../other/`, `/server/%2f../other/`, `/server\..\other`) is judged by
        // where it leads, so it gets no token at all.
        let lower = path.to_ascii_lowercase();
        if lower.contains('\\') || lower.contains("%5c") || lower.contains("%2f") {
            return false;
        }
        if lower.split('/').any(|seg| {
            let seg = seg.replace("%2e", ".");
            seg == "." || seg == ".."
        }) {
            return false;
        }
        match self {
            Scope::Prefix { origin: o, path: p } => {
                if o != origin {
                    return false;
                }
                lower.starts_with(p.as_str()) || format!("{lower}/") == *p
            }
            Scope::Org(id) => {
                is_online_host(host_of(origin))
                    && !origin.trim_start_matches("https://").contains(':')
                    && path.split('/').filter(|p| !p.is_empty()).take(2).any(|p| p == id)
            }
        }
    }
}

/// What a session's token covers: the portal, then its organization's hosted services (ArcGIS
/// Online, `org` is its id) or its host and federated `servers` (ArcGIS Enterprise).
pub fn scopes_for(portal: &str, org: Option<&str>, servers: &[String]) -> Vec<Scope> {
    let mut scopes = Vec::new();
    if let Some((origin, _)) = split(portal) {
        // An Enterprise portal's own host serves its federated servers too (behind one web adaptor).
        scopes.push(Scope::Prefix { origin, path: "/".into() });
    }
    if is_online(portal) {
        if let Some(s) = Scope::prefix(&format!("{ONLINE}/sharing/rest/")) {
            scopes.push(s);
        }
        if let Some(id) = org.filter(|id| !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric())) {
            scopes.push(Scope::Org(id.to_string()));
        }
    }
    for s in servers.iter().take(MAX_SERVERS).filter_map(|s| Scope::prefix(s)) {
        if !scopes.contains(&s) {
            scopes.push(s);
        }
    }
    scopes
}

/// The federated servers a portal's `portals/self/servers` answer lists.
pub fn parse_servers(body: &[u8]) -> Vec<String> {
    let v: Value = serde_json::from_slice(body).unwrap_or_default();
    let Some(servers) = v.get("servers").and_then(Value::as_array) else { return Vec::new() };
    servers
        .iter()
        .take(MAX_SERVERS)
        .filter_map(|s| s.get("url").and_then(Value::as_str))
        .filter(|u| split(u).is_some())
        .map(str::to_string)
        .collect()
}

/// The organization id a portal's `portals/self` answer gives (ArcGIS Online).
pub fn parse_org(body: &[u8]) -> Option<String> {
    let v: Value = serde_json::from_slice(body).ok()?;
    v.get("id").and_then(Value::as_str).map(str::to_string)
}

/// One sign-in, or a token given for a server.
#[derive(Clone)]
struct Session {
    /// The portal's base, or the server's root for a token given with an address.
    portal: String,
    client_id: String,
    username: String,
    access_token: String,
    /// Unix seconds; `i64::MAX` when unknown (a token given with an address).
    expires_at: i64,
    refresh_token: Option<String>,
    scopes: Vec<Scope>,
    /// Unix seconds before which a renewal isn't tried again (after the portal couldn't be reached).
    retry_at: i64,
}

impl Session {
    /// Whether it is a sign-in that still gives a token at `now`: it renews itself, or it hasn't
    /// expired. A token given with an address isn't a sign-in.
    fn signed_in_at(&self, now: i64) -> bool {
        !self.client_id.is_empty() && (self.refresh_token.is_some() || self.expires_at > now)
    }
}

/// An immutable, exact runtime account snapshot, never an output representation. It contains
/// credentials and deliberately has no formatting, serialization or raw-value accessors.
/// Renewal that rotates credentials invalidates it just like replacing a token does.
#[derive(Clone, PartialEq, Eq)]
pub struct AccountIdentity {
    url: Option<String>,
    accounts: Vec<Account>,
}

#[derive(Clone, PartialEq, Eq)]
struct Account {
    portal: String,
    client_id: String,
    username: String,
    access_token: String,
    expires_at: i64,
    refresh_token: Option<String>,
    scopes: Vec<Scope>,
}

impl From<&Session> for Account {
    fn from(s: &Session) -> Self {
        Self {
            portal: s.portal.clone(),
            client_id: s.client_id.clone(),
            username: s.username.clone(),
            access_token: s.access_token.clone(),
            expires_at: s.expires_at,
            refresh_token: s.refresh_token.clone(),
            scopes: s.scopes.clone(),
        }
    }
}

impl AccountIdentity {
    /// Compares only active in-memory accounts. Never restores, renews or performs I/O;
    /// an unavailable or poisoned store returns false.
    pub fn is_current(&self) -> bool {
        identity(self.url.as_deref()).is_ok_and(|current| *self == current)
    }
}

fn identity(url: Option<&str>) -> Result<AccountIdentity, String> {
    identity_in(store(), url)
}

fn identity_in(store: &Mutex<Vec<Session>>, url: Option<&str>) -> Result<AccountIdentity, String> {
    let all = store.lock().map_err(|_| "active account store unavailable".to_string())?;
    let accounts = match url {
        Some(url) => covering(&all, url).and_then(|i| all.get(i)).map(Account::from).into_iter().collect(),
        None => all.iter().map(Account::from).collect(),
    };
    Ok(AccountIdentity { url: url.map(str::to_string), accounts })
}

/// Snapshots all active runtime accounts in selection order, without I/O. Use when the
/// request's eventual addresses cannot yet be scoped; unrelated account changes invalidate it.
/// An unavailable or poisoned store is an error, never an empty identity.
pub fn account_identity() -> Result<AccountIdentity, String> {
    identity(None)
}

/// Snapshots the account selected for this address, including its absence. Changes to an
/// unrelated account do not invalidate it; a newly covering account or rotation does.
/// Expiry and retry scheduling are not executed by this pure read.
/// An unavailable or poisoned store is an error, never an absent account.
pub fn account_identity_for(url: &str) -> Result<AccountIdentity, String> {
    identity(Some(url))
}

fn store() -> &'static Mutex<Vec<Session>> {
    static S: std::sync::OnceLock<Mutex<Vec<Session>>> = std::sync::OnceLock::new();
    S.get_or_init(Mutex::default)
}

fn sessions() -> std::sync::MutexGuard<'static, Vec<Session>> {
    store().lock().unwrap_or_else(|e| e.into_inner())
}

fn now_secs() -> i64 {
    web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn keep(session: Session) {
    let mut all = sessions();
    // A token given for a portal's own address doesn't replace a sign-in to it (nor the reverse).
    all.retain(|s| !(s.portal == session.portal && s.client_id.is_empty() == session.client_id.is_empty()));
    if all.len() >= MAX_SESSIONS {
        all.remove(0);
    }
    all.push(session);
}

/// Keeps a sign-in to `portal` for the session, its token covering `scopes`.
#[cfg(target_arch = "wasm32")]
static WASM_NOT_REVOKED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Records how many sessions were forgotten locally on wasm without portal revocation.
#[cfg(target_arch = "wasm32")]
pub fn record_wasm_sign_out(count: usize) {
    WASM_NOT_REVOKED.store(count, std::sync::atomic::Ordering::Relaxed);
}

/// How many sessions were forgotten locally in the last browser sign-out (0 if none, or cleared
/// by a later sign-in or token).
#[cfg(target_arch = "wasm32")]
pub fn wasm_not_revoked() -> usize {
    WASM_NOT_REVOKED.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn sign_in(portal: &str, client_id: &str, grant: Grant, scopes: Vec<Scope>) {
    #[cfg(target_arch = "wasm32")]
    WASM_NOT_REVOKED.store(0, std::sync::atomic::Ordering::Relaxed);
    keep(Session {
        portal: portal.to_string(),
        client_id: client_id.to_string(),
        username: grant.username,
        access_token: grant.access_token,
        expires_at: grant.expires_at,
        refresh_token: grant.refresh_token,
        scopes,
        retry_at: 0,
    });
}

/// The ArcGIS Server root of a service's address, which a token given with it covers:
/// everything before its `rest` part (`https://host/server/rest/services/…` → `https://host/server/`).
pub fn server_root(url: &str) -> Option<String> {
    let (origin, path) = split(url)?;
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    let rest = parts.iter().position(|p| p.eq_ignore_ascii_case("rest") || p.eq_ignore_ascii_case("sharing"))?;
    let root = parts.get(..rest)?.join("/");
    Some(if root.is_empty() { format!("{origin}/") } else { format!("{origin}/{root}/") })
}

/// Keeps `token` for the ArcGIS Server (or portal) that `url` is on, for the session. Returns
/// the server root it covers.
pub fn add_token(url: &str, token: &str) -> Result<String, String> {
    let token = token.trim();
    if !valid_token(token) {
        return Err("an ArcGIS token is one word of letters, digits and - _ . ~ + / =".into());
    }
    let root = server_root(url).ok_or_else(|| {
        rustgis_data::diagnostics::message_with_address(
            url.trim(),
            "a token is given with an ArcGIS REST address on https:// (…/rest/services/… or …/sharing/rest)",
        )
    })?;
    let scopes = Scope::prefix(&root).into_iter().collect();
    #[cfg(target_arch = "wasm32")]
    WASM_NOT_REVOKED.store(0, std::sync::atomic::Ordering::Relaxed);
    keep(Session {
        portal: root.trim_end_matches('/').to_string(),
        client_id: String::new(),
        username: String::new(),
        access_token: token.to_string(),
        expires_at: i64::MAX,
        refresh_token: None,
        scopes,
        retry_at: 0,
    });
    Ok(root)
}

/// A service's address with its `token` parameter taken out and kept ([`add_token`]): the token
/// then goes (in a header on the desktop, as the request's `token` parameter in the browser) to
/// every request to that server (the service's layers, its tiles and
/// its feature pages), and the address kept in the project has no token in it.
pub fn adopt_url_token(url: &str) -> Result<String, String> {
    let Some((base, query)) = url.split_once('?') else { return Ok(url.to_string()) };
    let (query, fragment) = query.split_once('#').map_or((query, None), |(q, f)| (q, Some(f)));
    let mut token = None;
    let kept: Vec<&str> = query
        .split('&')
        .filter(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            if rustgis_data::address::normalized_name(k).as_deref() == Some("token") {
                // A token is pasted, not form-encoded: its `+` stays a `+`.
                token = Some(rustgis_data::address::percent_decode(v));
                false
            } else {
                true
            }
        })
        .collect();
    let Some(token) = token else { return Ok(url.to_string()) };
    if !token.trim().is_empty() {
        add_token(base, &token)?;
    }
    let mut out = base.to_string();
    if !kept.is_empty() {
        out.push('?');
        out.push_str(&kept.join("&"));
    }
    if let Some(f) = fragment {
        out.push('#');
        out.push_str(f);
    }
    Ok(out)
}

/// The session covering `url`, by index, the most specific one first: a token given for a
/// server over a portal's sign-in.
fn covering(all: &[Session], url: &str) -> Option<usize> {
    let (origin, path) = split(url)?;
    all.iter()
        .enumerate()
        .filter(|(_, s)| s.scopes.iter().any(|sc| sc.covers(&origin, &path)))
        .max_by_key(|(_, s)| (s.client_id.is_empty(), s.portal.len()))
        .map(|(i, _)| i)
}

/// The `X-Esri-Authorization` header value a request to `url` carries: the token of the session
/// covering it, while it is valid. See [`authorization_fresh`] for one renewed first.
pub fn authorization(url: &str) -> Option<String> {
    let all = sessions();
    let s = all.get(covering(&all, url)?)?;
    (s.expires_at > now_secs()).then(|| format!("Bearer {}", s.access_token))
}

/// `url` with the token of the session covering it as its `token` parameter, for the browser:
/// ArcGIS's `query` endpoints answer a CORS preflight with an error, so a request carrying the
/// header can't be sent from a web page, while a plain GET needs no preflight. Only the request
/// carries it: the address a layer or the cache keeps has no token. `None` when nothing covers it.
pub fn with_token(url: &str) -> Option<String> {
    let token = {
        let all = sessions();
        let s = all.get(covering(&all, url)?)?;
        (s.expires_at > now_secs()).then(|| s.access_token.clone())?
    };
    with_token_value(url, &token)
}

/// `url` with `token` as its `token` parameter; `None` when it carries one already (the user's).
pub fn with_token_value(url: &str, token: &str) -> Option<String> {
    let query = url.split('#').next().unwrap_or(url).split_once('?').map_or("", |(_, q)| q);
    if query.split('&').any(|kv| kv.split('=').next().is_some_and(|k| k.eq_ignore_ascii_case("token"))) {
        return None;
    }
    let (base, fragment) = url.split_once('#').map_or((url, None), |(b, f)| (b, Some(f)));
    let joint = if base.contains('?') { if base.ends_with('?') || base.ends_with('&') { "" } else { "&" } } else { "?" };
    let mut out = format!("{base}{joint}token={}", encode(token));
    if let Some(f) = fragment {
        out.push('#');
        out.push_str(f);
    }
    Some(out)
}

/// A renewal to send: the token request renewing the session covering an address.
#[derive(Clone, PartialEq, Eq)]
pub struct Renewal {
    pub portal: String,
    /// The token endpoint, and the form to POST to it.
    pub endpoint: String,
    pub body: String,
    refresh: String,
}

/// The renewal the session covering `url` needs: it has a refresh token, its access token is
/// about to expire, and its portal wasn't just found unreachable.
pub fn renewal_due(url: &str) -> Option<Renewal> {
    let all = sessions();
    let s = all.get(covering(&all, url)?)?;
    let refresh = s.refresh_token.as_ref()?;
    let now = now_secs();
    (s.expires_at - now <= REFRESH_MARGIN && now >= s.retry_at).then(|| Renewal {
        portal: s.portal.clone(),
        endpoint: endpoint(&s.portal, "token"),
        body: refresh_body(&s.client_id, refresh),
        refresh: refresh.clone(),
    })
}

/// Lands a renewal's answer: a new access token is kept; a refusal ends the session; an
/// unreachable portal (`Err`) keeps it and holds off renewing for a while. Nothing changes for a
/// session signed out or replaced since.
pub fn renewal_done(r: &Renewal, answer: Result<&[u8], String>) {
    let mut all = sessions();
    let Some(i) = all.iter().position(|s| s.portal == r.portal && s.refresh_token.as_deref() == Some(r.refresh.as_str())) else { return };
    // An answer that isn't a JSON object (a proxy's error page) says nothing of the refresh
    // token: tried again later, as an unreachable portal is.
    let answer = answer.and_then(|body| {
        if serde_json::from_slice::<Value>(body).is_ok_and(|v| v.is_object()) {
            Ok(body)
        } else {
            Err("the portal's answer isn't JSON".to_string())
        }
    });
    match answer.map(|body| parse_grant(body, now_secs())) {
        Ok(Ok(grant)) => {
            if let Some(s) = all.get_mut(i) {
                s.access_token = grant.access_token;
                s.expires_at = grant.expires_at;
                if grant.refresh_token.is_some() {
                    s.refresh_token = grant.refresh_token;
                }
            }
        }
        Ok(Err(e)) => {
            log::warn!("{}: the ArcGIS sign-in ended: {e}", r.portal);
            all.remove(i);
        }
        Err(e) => {
            log::warn!("{}: couldn't renew the ArcGIS sign-in: {e}", r.portal);
            if let Some(s) = all.get_mut(i) {
                s.retry_at = now_secs() + RETRY_RENEWAL;
            }
        }
    }
}

/// The client id a sign-in to `portal` uses: the one given, else RustGIS's own for ArcGIS Online.
pub fn client_id_for(portal: &str, given: &str) -> Option<String> {
    let given = given.trim();
    if !given.is_empty() {
        return Some(given.to_string());
    }
    is_online(portal).then(|| DEFAULT_CLIENT_ID.to_string())
}

/// The document telling what a portal's token covers: `portals/self` for ArcGIS Online (its
/// organization's id), `portals/self/servers` for ArcGIS Enterprise (its federated servers).
pub fn discovery_url(portal: &str) -> String {
    if is_online(portal) {
        format!("{portal}/sharing/rest/portals/self?f=json")
    } else {
        format!("{portal}/sharing/rest/portals/self/servers?f=json")
    }
}

/// What a portal's token covers, from its [`discovery_url`] answer (`None` when it couldn't be
/// read: the portal's own host then).
pub fn discovered_scopes(portal: &str, answer: Option<&[u8]>) -> Vec<Scope> {
    if is_online(portal) {
        scopes_for(portal, answer.and_then(parse_org).as_deref(), &[])
    } else {
        scopes_for(portal, None, &answer.map(parse_servers).unwrap_or_default())
    }
}

/// A browser sign-in's start: the page to open, the redirect its callback page has, and what
/// finishing needs. `verifier` and `state` are random (the browser's crypto).
pub struct WebSignIn {
    pub url: String,
    pub portal: String,
    pub client_id: String,
    pub redirect: String,
    verifier: String,
    state: String,
}

/// Starts a sign-in in the browser, whose app's callback page is `redirect`.
pub fn web_sign_in(portal: &str, client_id: &str, redirect: &str, verifier: &str, state: &str) -> Result<WebSignIn, String> {
    let portal = portal_base(portal)?;
    let client_id = client_id_for(&portal, client_id)
        .filter(|c| valid_client_id(c))
        .ok_or("give the OAuth client id of an app registered on the portal (Content › New item › Developer credentials)")?;
    let url = authorize_url(&portal, &client_id, redirect, &pkce_challenge(verifier), state);
    #[cfg(target_arch = "wasm32")]
    WASM_NOT_REVOKED.store(0, std::sync::atomic::Ordering::Relaxed);
    Ok(WebSignIn { url, portal, client_id, redirect: redirect.to_string(), verifier: verifier.to_string(), state: state.to_string() })
}

impl WebSignIn {
    /// The token request (endpoint and form) for the callback page's address, once it holds the
    /// portal's answer: `None` while it doesn't (still signing in), an error for a refusal or a
    /// callback that isn't this sign-in's.
    pub fn exchange(&self, callback: &str) -> Option<Result<(String, String), String>> {
        let (page, query) = callback.split_once('?')?;
        if page != self.redirect {
            return None;
        }
        let params = query_params(query.split('#').next().unwrap_or(query));
        let get = |k: &str| params.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str()).unwrap_or("");
        if params.iter().filter(|(k, _)| k == "state").count() != 1 || get("state") != self.state {
            return Some(Err("the sign-in's answer isn't this sign-in's (try again)".into()));
        }
        if !get("error").is_empty() {
            return Some(Err(if get("error") == "access_denied" {
                "the sign-in was declined".into()
            } else {
                format!("the portal said {}", get("error"))
            }));
        }
        let code = get("code");
        if code.is_empty() {
            return Some(Err("the portal gave no authorization code".into()));
        }
        Some(Ok((endpoint(&self.portal, "token"), exchange_body(&self.client_id, code, &self.redirect, &self.verifier))))
    }
}

/// What may be shown about a session: never its tokens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Info {
    pub portal: String,
    pub username: String,
    /// Unix seconds; `None` when unknown (a token given with an address).
    pub expires_at: Option<i64>,
    /// Whether it renews itself.
    pub renews: bool,
    /// A token given with an address, not a sign-in.
    pub token: bool,
}

/// The sessions kept.
pub fn list() -> Vec<Info> {
    sessions()
        .iter()
        .map(|s| Info {
            portal: s.portal.clone(),
            username: s.username.clone(),
            expires_at: (s.expires_at != i64::MAX).then_some(s.expires_at),
            renews: s.refresh_token.is_some(),
            token: s.client_id.is_empty(),
        })
        .collect()
}

/// The session signed in to `portal` (a base as [`portal_base`] gives), if any.
pub fn signed_in(portal: &str) -> Option<Info> {
    list().into_iter().find(|s| s.portal == portal && !s.token)
}

/// Whether a sign-in kept still gives a token: one that renews itself or hasn't expired. A sign-in
/// past its expiry with nothing to renew it stays in memory but isn't counted (no request uses
/// it); a token given with an address covers its server only and isn't counted either.
pub fn kept() -> bool {
    let now = now_secs();
    sessions().iter().any(|s| s.signed_in_at(now))
}

/// A revocation to send after a sign-out: the endpoint and its form.
#[derive(Clone, PartialEq, Eq)]
pub struct Revocation {
    pub endpoint: String,
    pub body: String,
}

/// Forgets the session of `portal` (a portal base or a server root), or every session for
/// `None`. Returns the revocations to send (sign-ins only) and how many were forgotten.
pub fn sign_out(portal: Option<&str>) -> (Vec<Revocation>, usize) {
    let mut all = sessions();
    let mut revocations = Vec::new();
    let before = all.len();
    all.retain(|s| {
        let gone = portal.is_none_or(|p| p.trim_end_matches('/') == s.portal);
        if gone && !s.client_id.is_empty() {
            let (token, refresh) = match &s.refresh_token {
                Some(r) => (r.as_str(), true),
                None => (s.access_token.as_str(), false),
            };
            revocations.push(Revocation { endpoint: endpoint(&s.portal, "revokeToken"), body: revoke_body(&s.client_id, token, refresh) });
        }
        !gone
    });
    let gone = before - all.len();
    (revocations, gone)
}

// ---------------------------------------------------------------------------------------------
// The desktop and the command line: the callback server, renewing and revoking.

#[cfg(not(target_arch = "wasm32"))]
pub use native::*;

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::{Duration, Instant};

    use super::{Info, Revocation};

    /// How long the browser has to come back.
    const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(5 * 60);
    const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

    /// The sign-in under way, or how the last one ended.
    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    pub enum Progress {
        #[default]
        Idle,
        /// Waiting for the browser to come back from `portal`.
        Pending {
            portal: String,
        },
        Done(Info),
        Failed(String),
    }

    /// How the last sign-out's revocation at the portal went.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum Revoked {
        Sending,
        Done,
        Failed(String),
        /// A static token's sign-out: forgotten here, not revoked at the portal.
        NotRevoked,
    }

    /// Structured failure details from a background sign-out revocation, so the UI can localize
    /// its own warning text without losing queued failures.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct RevocationFailure {
        pub failed: usize,
        pub why: Unconfirmed,
    }

    /// Why the portal didn't confirm revoking a token. `Display` says it in English, for the
    /// status and scripts; the UI words it in its own language.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum Unconfirmed {
        /// The portal refused it, in its own words.
        Refused(String),
        /// It answered with this HTTP status.
        Status(u16),
        /// Its answer doesn't say the token was revoked.
        Unsaid,
        /// Its answer isn't JSON.
        NotJson,
        /// It couldn't be reached: the system's words.
        Unreachable(String),
        /// Its answer couldn't be read: the reader's words.
        Unread(String),
        /// The system refused a thread to send it on, so it was never sent.
        NoThread,
    }

    impl std::fmt::Display for Unconfirmed {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            match self {
                Self::Refused(detail) => write!(f, "the portal refused it: {detail}"),
                Self::Status(status) => write!(f, "the portal answered HTTP {status}"),
                Self::Unsaid => f.write_str("the portal didn't confirm revoking the token"),
                Self::NotJson => f.write_str("the portal's answer isn't JSON"),
                Self::Unreachable(e) => write!(f, "couldn't reach the portal: {e}"),
                Self::Unread(e) => f.write_str(e),
                Self::NoThread => f.write_str("the system refused a thread to send them on"),
            }
        }
    }

    /// The latest failures, at most [`MAX_SESSIONS`](super::MAX_SESSIONS) of them, and how many
    /// tokens the earlier ones left out were for.
    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    pub struct RevocationFailures {
        pub failures: Vec<RevocationFailure>,
        pub left_out: usize,
    }

    impl RevocationFailures {
        const NONE: Self = Self { failures: Vec::new(), left_out: 0 };

        fn push(&mut self, failure: RevocationFailure) {
            if self.failures.len() >= super::MAX_SESSIONS {
                self.left_out = self.left_out.saturating_add(self.failures.remove(0).failed);
            }
            self.failures.push(failure);
        }
    }

    struct Flow {
        progress: Progress,
        cancel: Option<Arc<AtomicBool>>,
        revoked: Option<Revoked>,
        /// Static tokens forgotten in the same sign-out (not revoked at the portal).
        not_revoked: usize,
        /// Which sign-out [`revoked`] tells: an earlier revocation finishing late doesn't
        /// overwrite a later sign-in or sign-out.
        revocations: u64,
        /// Number of background or cancelled-sign-in revocation requests currently in flight.
        in_flight_revocations: usize,
        /// Completed sign-out or cancelled-sign-in revocation failures waiting for the desktop UI.
        revocation_notices: RevocationFailures,
        /// Every one of them since the app started, said or not: the tokens may still be valid,
        /// whatever was signed in or out since.
        unconfirmed: RevocationFailures,
    }

    fn flow() -> std::sync::MutexGuard<'static, Flow> {
        static F: Mutex<Flow> = Mutex::new(Flow {
            progress: Progress::Idle,
            cancel: None,
            revoked: None,
            not_revoked: 0,
            revocations: 0,
            in_flight_revocations: 0,
            revocation_notices: RevocationFailures::NONE,
            unconfirmed: RevocationFailures::NONE,
        });
        F.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn push_revocation_notice(f: &mut Flow, failure: RevocationFailure) {
        f.unconfirmed.push(failure.clone());
        f.revocation_notices.push(failure);
    }

    struct InFlightRevocation;

    impl InFlightRevocation {
        fn enter() -> Self {
            let mut f = flow();
            f.in_flight_revocations = f.in_flight_revocations.saturating_add(1);
            Self
        }
    }

    impl Drop for InFlightRevocation {
        fn drop(&mut self) {
            let mut f = flow();
            f.in_flight_revocations = f.in_flight_revocations.saturating_sub(1);
        }
    }

    /// Whether any background or cancelled-sign-in revocation request is currently in flight.
    pub fn revoking() -> bool {
        flow().in_flight_revocations > 0
    }

    /// The sign-in under way, or how the last one ended.
    pub fn progress() -> Progress {
        flow().progress.clone()
    }

    /// How the last sign-out's revocation went, if a session was signed out.
    pub fn revoked() -> Option<Revoked> {
        flow().revoked.clone()
    }

    /// How the last sign-out's revocation went together with how many static tokens were also
    /// forgotten locally without portal revocation.
    pub fn revocation_status() -> Option<(Revoked, usize)> {
        let f = flow();
        f.revoked.clone().map(|state| (state, f.not_revoked))
    }

    /// Records a static token's sign-out: forgotten here, not revoked at the portal.
    pub fn not_revoked(count: usize) {
        let mut f = flow();
        f.revoked = Some(Revoked::NotRevoked);
        f.not_revoked = count;
        f.revocations = f.revocations.wrapping_add(1);
    }

    /// Drains all completed revocation failures so the UI can warn the user about each one.
    pub fn take_revocation_notices() -> RevocationFailures {
        std::mem::take(&mut flow().revocation_notices)
    }

    /// The tokens forgotten here since the app started that a portal didn't confirm revoking,
    /// kept past later sign-ins and sign-outs for callers with no notices to read.
    pub fn unconfirmed_revocations() -> RevocationFailures {
        flow().unconfirmed.clone()
    }

    /// Stops a sign-in under way.
    pub fn cancel_sign_in() {
        let mut f = flow();
        if let Some(c) = f.cancel.take() {
            c.store(true, Ordering::SeqCst);
        }
        if matches!(f.progress, Progress::Pending { .. }) {
            f.progress = Progress::Failed("the sign-in was cancelled".into());
        }
    }

    pub(crate) fn random_token() -> Result<String, String> {
        use base64::Engine;
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).map_err(|e| format!("no random numbers: {e}"))?;
        Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
    }

    /// The agent for token requests (`forms`: an error status is answered, for the caller to
    /// read) or portal reads (an error status fails). Each is made once, so its TLS setup (the
    /// system's certificates, read from disk on Linux) is too; connections aren't kept, as before.
    pub(crate) fn agent(forms: bool) -> &'static ureq::Agent {
        static FORMS: OnceLock<ureq::Agent> = OnceLock::new();
        static READS: OnceLock<ureq::Agent> = OnceLock::new();
        (if forms { &FORMS } else { &READS }).get_or_init(|| {
            // A token request is never redirected: a redirect would replay the code or the refresh token.
            let config = ureq::Agent::config_builder()
                .tls_config(rustgis_data::http::tls_config())
                .http_status_as_error(!forms)
                .timeout_global(Some(REQUEST_TIMEOUT))
                .user_agent(concat!("RustGIS/", env!("CARGO_PKG_VERSION"), " (+https://rustgis.app)"))
                .proxy(None)
                .max_redirects(0)
                .max_idle_connections(0)
                .build();
            crate::cache::checked_local_agent(config)
        })
    }

    /// POSTs a form; a refusal's answer (an OAuth `error`, often with HTTP 400) is returned for
    /// the caller to read, while a server error (5xx) counts as the portal not being reached.
    pub(crate) fn post_form(url: &str, body: &str) -> Result<Vec<u8>, String> {
        post_form_claimed(url, body, &None)
    }

    /// [`post_form`] to `who`'s endpoint (`"Google"`), whose errors name it.
    pub(crate) fn post_form_to(who: &str, url: &str, body: &str) -> Result<Vec<u8>, String> {
        post_form_named(who, url, body, &None)
    }

    /// Checks a download's owned predicate after request preparation, directly at renewal send.
    /// Interactive sign-in and sign-out use `post_form` without a download predicate.
    fn post_form_claimed(url: &str, body: &str, still: &Option<crate::cache::Still>) -> Result<Vec<u8>, String> {
        post_form_named("the portal", url, body, still)
    }

    fn post_form_named(who: &str, url: &str, body: &str, still: &Option<crate::cache::Still>) -> Result<Vec<u8>, String> {
        answered(who, post_form_answer(url, body, still)).map(|(_, answer)| answer)
    }

    /// [`post_form_to`], with the answer's HTTP status (below 500) beside it.
    pub(crate) fn post_form_status(who: &str, url: &str, body: &str) -> Result<(u16, Vec<u8>), String> {
        answered(who, post_form_answer(url, body, &None))
    }

    /// Why a form has no answer to read.
    enum Unanswered {
        Unreachable(String),
        Other(String),
    }

    impl From<String> for Unanswered {
        fn from(why: String) -> Self {
            Self::Other(why)
        }
    }

    /// `answer` with its failure in words naming `who`; a server error (5xx) is one.
    fn answered(who: &str, answer: Result<(u16, Vec<u8>), Unanswered>) -> Result<(u16, Vec<u8>), String> {
        match answer {
            Ok((status, _)) if status >= 500 => Err(format!("{who} answered HTTP {status}")),
            Ok(answer) => Ok(answer),
            Err(Unanswered::Unreachable(e)) => Err(format!("couldn't reach {who}: {e}")),
            Err(Unanswered::Other(e)) => Err(e),
        }
    }

    /// Sends a revocation: the portal's status and answer.
    fn post_revocation(url: &str, body: &str) -> Result<(u16, Vec<u8>), Unconfirmed> {
        post_form_answer(url, body, &None).map_err(|e| match e {
            Unanswered::Unreachable(e) => Unconfirmed::Unreachable(e),
            Unanswered::Other(e) => Unconfirmed::Unread(e),
        })
    }

    fn post_form_answer(url: &str, body: &str, still: &Option<crate::cache::Still>) -> Result<(u16, Vec<u8>), Unanswered> {
        let resp = send_form(
            still,
            || agent(true).post(url).header("Content-Type", "application/x-www-form-urlencoded").header("Accept", "application/json"),
            |req| req.send(body).map_err(|e| Unanswered::Unreachable(e.to_string())),
        )?;
        let status = resp.status().as_u16();
        // A server error's answer isn't read: its status says it.
        if status >= 500 {
            return Ok((status, Vec::new()));
        }
        Ok((status, crate::cache::read_bounded(resp.into_body(), 1 << 20)?))
    }

    /// Request preparation (including TLS setup) can wait; the final send has its own check.
    fn send_form<T, R, E: From<String>>(
        still: &Option<crate::cache::Still>,
        prepare: impl FnOnce() -> T,
        send: impl FnOnce(T) -> Result<R, E>,
    ) -> Result<R, E> {
        let prepared = prepare();
        crate::cache::check_still(still)?;
        send(prepared)
    }

    fn get_json(url: &str, token: &str) -> Result<Vec<u8>, String> {
        let resp = agent(false)
            .get(url)
            .header("X-Esri-Authorization", &format!("Bearer {token}"))
            .header("Accept", "application/json")
            .call()
            .map_err(|e| e.to_string())?;
        crate::cache::read_bounded(resp.into_body(), 4 << 20)
    }

    /// Starts signing in to `portal` (blank: ArcGIS Online) with an OAuth app's `client_id`:
    /// binds the callback server on `port` and gives the portal's sign-in page to open in the
    /// browser. The session is kept when the browser comes back ([`progress`] tells).
    pub fn start_sign_in(portal: &str, client_id: &str, port: u16) -> Result<String, String> {
        let portal = super::portal_base(portal)?;
        let client_id = super::client_id_for(&portal, client_id).unwrap_or_default();
        let client_id = client_id.as_str();
        if !super::valid_client_id(client_id) {
            return Err("give the OAuth client id of an app registered on the portal (Content › New item › Developer credentials)".into());
        }
        cancel_sign_in();
        let redirect = super::redirect_uri(port);
        let listener = bind(port)?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let verifier = random_token()?;
        let state = random_token()?;
        let url = super::authorize_url(&portal, client_id, &redirect, &super::pkce_challenge(&verifier), &state);
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut f = flow();
            f.progress = Progress::Pending { portal: portal.clone() };
            f.cancel = Some(cancel.clone());
            f.revoked = None;
            f.not_revoked = 0;
            f.revocations = f.revocations.wrapping_add(1);
        }
        let pending = Pending { portal, client_id: client_id.to_string(), redirect, verifier, state };
        let spawned = std::thread::Builder::new().name("rustgis-portal-sign-in".into()).spawn(move || {
            let result = serve(listener, &cancel, &pending);
            let mut f = flow();
            // A newer sign-in replaced this one: its outcome isn't this one's to tell.
            if !cancel.load(Ordering::SeqCst) {
                f.progress = match result {
                    Ok(info) => Progress::Done(info),
                    Err(e) => Progress::Failed(e),
                };
                f.cancel = None;
            }
        });
        if let Err(e) = spawned {
            let why = format!("the system refused a thread to wait for the sign-in on ({e})");
            let mut f = flow();
            f.progress = Progress::Failed(why.clone());
            f.cancel = None;
            return Err(why);
        }
        Ok(url)
    }

    /// Binds the callback server. A sign-in just cancelled lets go of the port when its thread
    /// next looks (within a few seconds): until then, try again.
    pub(crate) fn bind(port: u16) -> Result<TcpListener, String> {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            match TcpListener::bind(("127.0.0.1", port)) {
                Ok(l) => return Ok(l),
                Err(e) if e.kind() == std::io::ErrorKind::AddrInUse && Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(50))
                }
                Err(e) => {
                    return Err(format!(
                        "can't start the sign-in's callback server on 127.0.0.1:{port}: {e} (another program may be using the port)"
                    ));
                }
            }
        }
    }

    struct Pending {
        portal: String,
        client_id: String,
        redirect: String,
        verifier: String,
        state: String,
    }

    fn serve(listener: TcpListener, cancel: &AtomicBool, p: &Pending) -> Result<Info, String> {
        let callback = Callback { path: super::CALLBACK, state: &p.state, who: "the portal" };
        serve_callback(
            listener,
            cancel,
            &callback,
            |code| finish(p, code, cancel),
            |info| {
                let who = if info.username.is_empty() { String::new() } else { format!(" as {}", info.username) };
                format!("RustGIS is signed in to {}{who}. You can close this tab.", info.portal)
            },
        )
    }

    /// What a sign-in's callback server waits for: the browser coming back to `path` with
    /// `state`. `who` names the server that signs in, in its refusals ("the portal said …").
    pub(crate) struct Callback<'a> {
        pub path: &'a str,
        pub state: &'a str,
        pub who: &'a str,
    }

    /// Waits on `listener` for the browser to come back with a code, gives the code to `finish`,
    /// and answers the browser with `done`'s text or the error. A request for another path, or
    /// with another state, is refused and waited past. Shared by the ArcGIS and Earth Engine
    /// sign-ins.
    pub(crate) fn serve_callback<T>(
        listener: TcpListener,
        cancel: &AtomicBool,
        cb: &Callback,
        finish: impl FnOnce(&str) -> Result<T, String>,
        done: impl FnOnce(&T) -> String,
    ) -> Result<T, String> {
        let deadline = Instant::now() + SIGN_IN_TIMEOUT;
        loop {
            if cancel.load(Ordering::SeqCst) {
                return Err("the sign-in was cancelled".into());
            }
            if Instant::now() >= deadline {
                return Err("the sign-in timed out: the browser didn't come back within five minutes".into());
            }
            let mut stream = match listener.accept() {
                Ok((s, _)) => s,
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted | std::io::ErrorKind::ConnectionAborted
                    ) =>
                {
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                }
                Err(e) => return Err(format!("the sign-in's callback server failed: {e}")),
            };
            let _ = stream.set_nonblocking(false);
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
            let Some(target) = request_target(&mut stream) else {
                respond(&mut stream, 400, "Bad request");
                continue;
            };
            let (path, query) = target.split_once('?').unwrap_or((target.as_str(), ""));
            if path != cb.path {
                respond(&mut stream, 404, "Not found");
                continue;
            }
            let params = super::query_params(query);
            let get = |k: &str| params.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str()).unwrap_or("");
            if params.iter().filter(|(k, _)| k == "state").count() != 1 || get("state") != cb.state {
                respond(&mut stream, 400, "State mismatch");
                continue;
            }
            if !get("error").is_empty() {
                let why = if get("error") == "access_denied" {
                    "the sign-in was declined".to_string()
                } else {
                    format!("{} said {}", cb.who, get("error"))
                };
                respond(&mut stream, 200, &page("Sign-in failed", &why));
                return Err(why);
            }
            let code = get("code");
            if code.is_empty() {
                respond(&mut stream, 400, "Missing authorization code");
                continue;
            }
            // Release the callback port before token exchange or revocation waits on the network.
            drop(listener);
            let result = finish(code);
            match &result {
                Ok(signed) => respond(&mut stream, 200, &page("Signed in", &done(signed))),
                Err(e) => respond(&mut stream, 200, &page("Sign-in failed", e)),
            }
            return result;
        }
    }

    /// Exchanges the code, finds what the token covers and keeps the session.
    fn finish(p: &Pending, code: &str, cancel: &AtomicBool) -> Result<Info, String> {
        let body = post_form(&super::endpoint(&p.portal, "token"), &super::exchange_body(&p.client_id, code, &p.redirect, &p.verifier))?;
        let grant = super::parse_grant(&body, super::now_secs())?;
        let scopes = discover(&p.portal, &grant.access_token);
        if cancel.load(Ordering::SeqCst) {
            let revocation = Revocation {
                endpoint: super::endpoint(&p.portal, "revokeToken"),
                body: match &grant.refresh_token {
                    Some(r) => super::revoke_body(&p.client_id, r, true),
                    None => super::revoke_body(&p.client_id, &grant.access_token, false),
                },
            };
            // On the sign-in's own thread already: wait for the portal's answer, so a grant
            // RustGIS has discarded isn't left live without a word.
            let _in_flight = InFlightRevocation::enter();
            if let Some(why) = unconfirmed_revocation(post_revocation(&revocation.endpoint, &revocation.body)) {
                push_revocation_notice(&mut flow(), RevocationFailure { failed: 1, why });
                return Err(
                    "the sign-in was cancelled, but the portal didn't confirm revoking its token: it may stay valid there until it expires"
                        .into(),
                );
            }
            return Err("the sign-in was cancelled".into());
        }
        super::sign_in(&p.portal, &p.client_id, grant, scopes);
        // Another account's reads go, late answers included, and what was refused before is asked for again.
        crate::cache::sign_out();
        super::signed_in(&p.portal).ok_or_else(|| "the sign-in wasn't kept".into())
    }

    /// What a portal's token covers: its organization's id (ArcGIS Online) or its federated
    /// servers (ArcGIS Enterprise). What can't be read leaves the portal's own host.
    fn discover(portal: &str, token: &str) -> Vec<super::Scope> {
        let answer = get_json(&super::discovery_url(portal), token).ok();
        super::discovered_scopes(portal, answer.as_deref())
    }

    /// Like [`authorization`](super::authorization), renewing the access token first when it is
    /// about to expire. A refused renewal ends the session; an unreachable portal keeps it.
    pub fn authorization_fresh(url: &str) -> Option<String> {
        authorization_fresh_using(url, crate::cache::current_still(), post_form_claimed)
    }

    fn renewing() -> &'static Mutex<()> {
        static RENEWING: Mutex<()> = Mutex::new(());
        &RENEWING
    }

    /// The same owned predicate crosses the renewal lock and reaches the actual sender.
    fn authorization_fresh_using(
        url: &str,
        still: Option<crate::cache::Still>,
        post: impl FnOnce(&str, &str, &Option<crate::cache::Still>) -> Result<Vec<u8>, String>,
    ) -> Option<String> {
        crate::cache::check_still(&still).ok()?;
        if super::renewal_due(url).is_some() {
            // One renewal at a time: the others wait for it, then find the token fresh.
            let _one = renewing().lock().unwrap_or_else(|e| e.into_inner());
            crate::cache::check_still(&still).ok()?;
            if let Some(r) = super::renewal_due(url) {
                crate::cache::check_still(&still).ok()?;
                let answer = post(&r.endpoint, &r.body, &still);
                crate::cache::check_still(&still).ok()?;
                super::renewal_done(&r, answer.as_deref().map_err(String::clone));
            }
        }
        super::authorization(url)
    }

    /// Why a portal's answer to a revocation doesn't confirm it, if it doesn't. ArcGIS confirms a
    /// revocation with HTTP 2xx and `{"success": true}`; any transport error, non-2xx status,
    /// OAuth error, or non-JSON answer leaves the token unconfirmed.
    fn unconfirmed_revocation(answer: Result<(u16, Vec<u8>), Unconfirmed>) -> Option<Unconfirmed> {
        let (status, body) = match answer {
            Ok(answer) => answer,
            Err(e) => return Some(e),
        };
        let json = serde_json::from_slice::<serde_json::Value>(&body);
        if let Ok(v) = &json
            && let Some(err) = v.get("error")
        {
            let detail = v
                .get("error_description")
                .and_then(serde_json::Value::as_str)
                .or_else(|| err.get("error_description").and_then(serde_json::Value::as_str))
                .or_else(|| err.get("message").and_then(serde_json::Value::as_str))
                .or_else(|| err.get("error").and_then(serde_json::Value::as_str))
                .or_else(|| err.as_str())
                .unwrap_or("error");
            return Some(Unconfirmed::Refused(detail.chars().take(300).collect()));
        }
        if !(200..300).contains(&status) {
            return Some(Unconfirmed::Status(status));
        }
        match json {
            Ok(v) if v.get("success").and_then(serde_json::Value::as_bool) == Some(true) => None,
            Ok(_) => Some(Unconfirmed::Unsaid),
            Err(_) => Some(Unconfirmed::NotJson),
        }
    }

    fn unrevoked_message(failed: usize, why: &Unconfirmed) -> String {
        if failed == 1 {
            format!(
                "the sign-in was forgotten here, but the portal didn't confirm revoking its token ({why}): it may stay valid on the portal until it expires"
            )
        } else {
            format!(
                "the sign-ins were forgotten here, but {failed} portal token(s) weren't confirmed revoked ({why}): they may stay valid on the portal until they expire"
            )
        }
    }

    /// Sends every revocation in `revocations` through `post` and summarizes whether all were
    /// confirmed, returning structured failure details when any were not.
    fn run_revocations(
        revocations: &[Revocation],
        mut post: impl FnMut(&str, &str) -> Result<(u16, Vec<u8>), Unconfirmed>,
    ) -> (Revoked, Option<RevocationFailure>) {
        let mut failed = 0usize;
        let mut first_why = None;
        for r in revocations {
            if let Some(why) = unconfirmed_revocation(post(&r.endpoint, &r.body)) {
                failed += 1;
                if first_why.is_none() {
                    first_why = Some(why);
                }
            }
        }
        match first_why {
            None => (Revoked::Done, None),
            Some(why) => {
                let msg = unrevoked_message(failed, &why);
                (Revoked::Failed(msg), Some(RevocationFailure { failed, why }))
            }
        }
    }

    /// Only a 2xx answer that says `{"success": true}` confirms a revocation.
    #[cfg(test)]
    #[test]
    fn a_revocation_is_confirmed_only_by_success() {
        assert_eq!(unconfirmed_revocation(Ok((200, br#"{"success": true}"#.to_vec()))), None);
        assert!(unconfirmed_revocation(Ok((200, br#"{"success": false}"#.to_vec()))).is_some());
        assert!(unconfirmed_revocation(Ok((400, br#"{"success": true}"#.to_vec()))).is_some());
        assert!(
            unconfirmed_revocation(Ok((200, br#"{"error": {"code": 400, "error": "invalid_request"}}"#.to_vec())))
                .is_some_and(|e| e.to_string().contains("invalid_request"))
        );
        assert!(
            unconfirmed_revocation(Ok((400, br#"{"error": "invalid_request", "error_description": "Token already expired"}"#.to_vec())))
                .is_some_and(|e| e.to_string().contains("Token already expired"))
        );
        assert!(unconfirmed_revocation(Ok((200, b"<html>Bad Gateway</html>".to_vec()))).is_some());
        assert_eq!(unconfirmed_revocation(Ok((503, Vec::new()))), Some(Unconfirmed::Status(503)));
        let offline = unconfirmed_revocation(Err(Unconfirmed::Unreachable("offline".into())));
        assert_eq!(offline.map(|e| e.to_string()).as_deref(), Some("couldn't reach the portal: offline"));
    }

    /// A form's errors name the server it went to: the portal, or Google for Earth Engine.
    #[cfg(test)]
    #[test]
    fn form_errors_name_their_server() {
        let blocked = "http://169.254.169.254/";
        assert!(post_form(blocked, "").unwrap_err().starts_with("couldn't reach the portal: "));
        assert!(post_form_to("Google", blocked, "").unwrap_err().starts_with("couldn't reach Google: "));
    }

    #[cfg(test)]
    #[test]
    fn agent_disables_proxy() {
        assert!(agent(true).config().proxy().is_none(), "forms agent must not use an ambient proxy");
        assert!(agent(false).config().proxy().is_none(), "reads agent must not use an ambient proxy");
        let err = agent(true).get("http://169.254.169.254/").call().unwrap_err();
        assert!(matches!(err, ureq::Error::Io(ref io) if io.kind() == std::io::ErrorKind::PermissionDenied), "{err:?}");
    }

    /// Sends revocations off the caller's thread and records their outcome in [`revoked`] (and
    /// [`take_revocation_notices`] on failure), alongside `not_revoked` static tokens forgotten
    /// locally in the same sign-out. When the system refuses a thread, they come back unsent, for
    /// the caller to report immediately.
    pub fn revoke_all(revocations: Vec<Revocation>, not_revoked: usize) -> Result<(), Vec<Revocation>> {
        revoke_all_with(
            |send| std::thread::Builder::new().name("rustgis-portal-revoke".into()).spawn(send).map(drop),
            post_revocation,
            revocations,
            not_revoked,
        )
    }

    /// [`revoke_all`], its thread started by `spawn` and requests sent through `post`, so tests
    /// can exercise refused threads and portal replies without network I/O.
    fn revoke_all_with(
        spawn: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<()>,
        post: impl FnMut(&str, &str) -> Result<(u16, Vec<u8>), Unconfirmed> + Send + 'static,
        revocations: Vec<Revocation>,
        not_revoked: usize,
    ) -> Result<(), Vec<Revocation>> {
        if revocations.is_empty() {
            return Ok(());
        }
        let generation = {
            let mut f = flow();
            f.revoked = Some(Revoked::Sending);
            f.not_revoked = not_revoked;
            f.revocations = f.revocations.wrapping_add(1);
            f.in_flight_revocations = f.in_flight_revocations.saturating_add(1);
            f.revocations
        };
        let unsent = revocations.clone();
        let started = spawn(Box::new(move || {
            let _in_flight = InFlightRevocation;
            let (outcome, failure) = run_revocations(&revocations, post);
            let mut f = flow();
            if f.revocations == generation {
                f.revoked = Some(outcome);
            }
            if let Some(failure) = failure {
                push_revocation_notice(&mut f, failure);
            }
        }));
        if started.is_err() {
            let msg = unrevoked_message(unsent.len(), &Unconfirmed::NoThread);
            let mut f = flow();
            // Kept for the status; the caller says it now.
            f.unconfirmed.push(RevocationFailure { failed: unsent.len(), why: Unconfirmed::NoThread });
            f.in_flight_revocations = f.in_flight_revocations.saturating_sub(1);
            if f.revocations == generation {
                f.revoked = Some(Revoked::Failed(msg));
            }
            return Err(unsent);
        }
        Ok(())
    }

    /// Revocations a thread is refused for come back unsent, and portal replies decide whether
    /// revocation succeeded or failed. Multiple failed sign-outs preserve every unread notice.
    #[cfg(test)]
    #[test]
    fn revocations_refused_a_thread_come_back_unsent() {
        let r = || Revocation { endpoint: "https://portal.example/sharing/rest/oauth2/revokeToken".into(), body: "token=t".into() };
        let refuse = |_| Err(std::io::Error::other("no threads left"));
        let ok_post = |_: &str, _: &str| Ok((200, br#"{"success": true}"#.to_vec()));
        let err_post = |_: &str, _: &str| Err(Unconfirmed::Unreachable("offline".into()));
        assert!(revoke_all_with(refuse, ok_post, vec![r(), r()], 0).is_err_and(|unsent| unsent == vec![r(), r()]));
        assert!(!revoking());
        {
            let _guard = InFlightRevocation::enter();
            assert!(revoking());
        }
        assert!(!revoking());
        assert!(
            revoke_all_with(
                |job| {
                    job();
                    Ok(())
                },
                ok_post,
                vec![r()],
                0
            )
            .is_ok()
        );
        assert!(!revoking());
        assert!(revoke_all_with(refuse, ok_post, Vec::new(), 0).is_ok());
        assert_eq!(run_revocations(&[r(), r()], ok_post), (Revoked::Done, None));
        assert!(matches!(
            run_revocations(&[r(), r()], err_post),
            (Revoked::Failed(msg), Some(RevocationFailure { failed: 2, .. }))
                if msg.contains("2 portal token(s)") && msg.contains("offline")
        ));
        let mut calls = 0;
        let partial = run_revocations(&[r(), r()], |_, _| {
            calls += 1;
            if calls == 1 {
                Ok((200, br#"{"success": true}"#.to_vec()))
            } else {
                Ok((200, br#"{"error": {"error_description": "Invalid token"}}"#.to_vec()))
            }
        });
        assert!(matches!(
            partial,
            (Revoked::Failed(msg), Some(RevocationFailure { failed: 1, ref why }))
                if msg.contains("Invalid token") && msg.contains("forgotten here") && *why == Unconfirmed::Refused("Invalid token".into())
        ));
        // Consecutive failed revocations preserve every unread notice until drained.
        let _ = take_revocation_notices();
        let run_inline = |job: Box<dyn FnOnce() + Send>| {
            job();
            Ok(())
        };
        assert!(revoke_all_with(run_inline, |_, _| Err(Unconfirmed::Unreachable("first".into())), vec![r()], 0).is_ok());
        assert!(revoke_all_with(run_inline, |_, _| Err(Unconfirmed::Unreachable("second".into())), vec![r()], 1).is_ok());
        let notices = take_revocation_notices();
        let first = RevocationFailure { failed: 1, why: Unconfirmed::Unreachable("first".into()) };
        let second = RevocationFailure { failed: 1, why: Unconfirmed::Unreachable("second".into()) };
        assert_eq!(notices, RevocationFailures { failures: vec![first.clone(), second.clone()], left_out: 0 });
        assert_eq!(take_revocation_notices(), RevocationFailures::default());
        // Said, and superseded by a sign-out that was confirmed: still kept, with the one no thread was given for.
        assert!(revoke_all_with(run_inline, ok_post, vec![r()], 0).is_ok());
        let kept = unconfirmed_revocations();
        assert!(kept.failures.contains(&first) && kept.failures.contains(&second), "{kept:?}");
        assert!(kept.failures.contains(&RevocationFailure { failed: 2, why: Unconfirmed::NoThread }), "{kept:?}");
    }

    /// Past the bound the earliest go, and the tokens they were for are counted.
    #[cfg(test)]
    #[test]
    fn revocation_failures_past_the_bound_are_counted() {
        let mut all = RevocationFailures::default();
        for status in 0..super::MAX_SESSIONS as u16 {
            all.push(RevocationFailure { failed: 2, why: Unconfirmed::Status(status) });
        }
        assert_eq!((all.failures.len(), all.left_out), (super::MAX_SESSIONS, 0));
        for _ in 0..3 {
            all.push(RevocationFailure { failed: 1, why: Unconfirmed::Unsaid });
        }
        assert_eq!((all.failures.len(), all.left_out), (super::MAX_SESSIONS, 6));
        assert_eq!(all.failures[0].why, Unconfirmed::Status(3));
    }

    #[cfg(test)]
    #[test]
    fn sign_in_agents_use_no_proxy() {
        assert!(agent(true).config().proxy().is_none());
        assert!(agent(false).config().proxy().is_none());
    }

    /// The request line's target of an HTTP request.
    fn request_target(stream: &mut TcpStream) -> Option<String> {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 2048];
        // A client trickling bytes doesn't hold the server past a few seconds.
        let until = Instant::now() + Duration::from_secs(5);
        while !buf.windows(2).any(|w| w == b"\r\n") {
            if Instant::now() >= until {
                return None;
            }
            let n = stream.read(&mut chunk).ok()?;
            if n == 0 || buf.len() > 16 << 10 {
                return None;
            }
            buf.extend_from_slice(chunk.get(..n)?);
        }
        let line = std::str::from_utf8(&buf).ok()?.lines().next()?;
        let mut parts = line.split(' ');
        (parts.next()? == "GET").then_some(())?;
        parts.next().map(str::to_string)
    }

    fn respond(stream: &mut TcpStream, status: u16, body: &str) {
        let reason = match status {
            200 => "OK",
            400 => "Bad Request",
            _ => "Not Found",
        };
        let kind = if body.starts_with("<!doctype") { "text/html" } else { "text/plain" };
        let _ = write!(
            stream,
            "HTTP/1.1 {status} {reason}\r\nContent-Type: {kind}; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.flush();
    }

    fn escape(s: &str) -> String {
        s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
    }

    fn page(title: &str, text: &str) -> String {
        format!(
            "<!doctype html><html><head><meta charset=\"utf-8\"><title>RustGIS: {t}</title></head><body style=\"font-family:sans-serif;max-width:32em;margin:4em auto\"><h1>{t}</h1><p>{m}</p></body></html>",
            t = escape(title),
            m = escape(text)
        )
    }

    #[expect(clippy::disallowed_methods, reason = "a thread the system refuses fails the test, as it should")]
    #[cfg(test)]
    mod renewal_tests {
        use super::*;

        /// Revocation during synchronous request preparation is checked at the actual sender.
        #[test]
        fn permission_transport_renewal_rechecks_immediately_before_post() {
            use std::sync::{
                Arc,
                atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
                mpsc::channel,
            };
            let live = Arc::new(AtomicBool::new(true));
            let flag = live.clone();
            let still: crate::cache::Still = Arc::new(move || flag.load(SeqCst));
            let sends = Arc::new(AtomicUsize::new(0));
            let posted = sends.clone();
            let (entered, entry) = channel();
            let (release, released) = channel();
            let worker = std::thread::spawn(move || {
                send_form(
                    &Some(still),
                    || {
                        entered.send(()).unwrap();
                        released.recv().unwrap();
                    },
                    |()| {
                        posted.fetch_add(1, SeqCst);
                        Ok::<_, String>(())
                    },
                )
            });
            entry.recv_timeout(Duration::from_secs(10)).unwrap();
            live.store(false, SeqCst);
            release.send(()).unwrap();
            assert!(worker.join().unwrap().unwrap_err().contains("cancelled"));
            assert_eq!(sends.load(SeqCst), 0);
        }

        /// Renewal is permitted while current, but a rotated credential needs fresh consent.
        #[test]
        fn permission_transport_renewal_rotation_invalidates_old_identity_only() {
            use crate::{arcgis_auth as auth, cache};
            let portal = "https://rotation.example.org/portal";
            let url = format!("{portal}/sharing/rest/content/items/a");
            let due = || {
                auth::sign_in(
                    portal,
                    "client",
                    auth::Grant {
                        access_token: "synthetic-old".into(),
                        refresh_token: Some("synthetic-refresh".into()),
                        expires_at: auth::now_secs() + 20,
                        username: "test".into(),
                    },
                    auth::scopes_for(portal, None, &[]),
                )
            };
            let answer = br#"{"access_token":"synthetic-new","refresh_token":"synthetic-rotated","expires_in":3600}"#;
            due();
            let identity = auth::account_identity_for(&url).unwrap();
            let still: cache::Still = std::sync::Arc::new(move || identity.is_current());
            let token = authorization_fresh_using(&url, Some(still.clone()), |_, _, owned| {
                assert!(std::sync::Arc::ptr_eq(owned.as_ref().unwrap(), &still));
                cache::check_still(owned).unwrap();
                Ok(answer.to_vec())
            });
            assert_eq!(token.as_deref(), Some("Bearer synthetic-new"));
            assert!(cache::check_still(&Some(still)).is_err(), "the final GET must refuse old identity");
            let fresh = auth::account_identity_for(&url).unwrap();
            let fresh: cache::Still = std::sync::Arc::new(move || fresh.is_current());
            assert!(cache::check_still(&Some(fresh.clone())).is_ok());
            assert!(authorization_fresh_using(&url, Some(fresh), |_, _, _| panic!("already renewed")).is_some());
            // Ordinary unclaimed User requests retain renewal behavior.
            due();
            assert_eq!(
                authorization_fresh_using(&url, None, |_, _, owned| {
                    assert!(owned.is_none());
                    Ok(answer.to_vec())
                })
                .as_deref(),
                Some("Bearer synthetic-new")
            );
            auth::sign_out(Some(portal));
        }

        /// A real renewal waits behind preparation; revocation prevents its POST and the GET.
        #[test]
        fn permission_transport_renewal_rechecks_after_waiting_for_preparation() {
            use std::sync::{
                Arc,
                atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
                mpsc::channel,
            };
            let portal = "https://held-renewal.example.org/portal";
            let url = format!("{portal}/sharing/rest/content/items/a");
            super::super::sign_in(
                portal,
                "client",
                super::super::Grant {
                    access_token: "synthetic-old".into(),
                    refresh_token: Some("synthetic-refresh".into()),
                    expires_at: super::super::now_secs() + 20,
                    username: "test".into(),
                },
                super::super::scopes_for(portal, None, &[]),
            );
            let one = renewing().lock().unwrap();
            let live = Arc::new(AtomicBool::new(true));
            let sends = Arc::new(AtomicUsize::new(0));
            let (entered, entry) = channel();
            let flag = live.clone();
            let first = AtomicBool::new(true);
            let still: crate::cache::Still = Arc::new(move || {
                let allowed = flag.load(SeqCst);
                if first.swap(false, SeqCst) {
                    entered.send(()).unwrap();
                }
                allowed
            });
            let posted = sends.clone();
            let worker = std::thread::spawn(move || {
                crate::cache::with_still(still, || {
                    let auth = authorization_fresh_using(&url, crate::cache::current_still(), |_, _, _| {
                        posted.fetch_add(1, SeqCst);
                        Ok(br#"{"access_token":"synthetic-new","expires_in":3600}"#.to_vec())
                    });
                    assert!(auth.is_none());
                    // The native GET's actual-send check still rejects the same initiating claim.
                    if crate::cache::check_still(&crate::cache::current_still()).is_ok() {
                        posted.fetch_add(1, SeqCst);
                    }
                })
            });
            entry.recv_timeout(Duration::from_secs(10)).unwrap();
            live.store(false, SeqCst);
            drop(one);
            worker.join().unwrap();
            assert_eq!(sends.load(SeqCst), 0);
            super::super::sign_out(Some(portal));
        }
    }
}

#[cfg(test)]
mod tests;
