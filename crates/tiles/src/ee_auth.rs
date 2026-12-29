//! Signing in to Google Earth Engine (#3368), so its REST API can be read with the user's own
//! Earth Engine access.
//!
//! The sign-in is OAuth 2.0 authorization code with PKCE (S256) in the system browser, as
//! [`arcgis_auth`](crate::arcgis_auth) does for ArcGIS, against Google's endpoints: the user
//! signs in on Google's own page, so RustGIS never sees a password. It uses the user's own OAuth
//! client, a Desktop app client of their Google Cloud project, as an ArcGIS Enterprise portal
//! registers its own app: a Desktop client's loopback redirect ([`redirect_uri`],
//! `http://127.0.0.1:7291/` by default) needs no registration. The one scope asked for is
//! [`SCOPE`], read-only: RustGIS doesn't write assets, and a wider scope would only widen what a
//! leaked token can do.
//!
//! One session is kept at a time: the Cloud project Earth Engine requests name, and its tokens.
//! It lives in memory for the session: never in a project, a connection or the settings. The
//! access token is renewed with the refresh token before it expires, and a sign-out revokes the
//! refresh token at Google.
//!
//! The requests and answers are built and read here (sans I/O); the callback server, the renewal
//! and the revocation are desktop only, as is signing in with a service account's key
//! (`service`), for scripts and the command line without a browser.

use std::path::PathBuf;
use std::sync::Mutex;

use serde_json::Value;

use crate::arcgis_auth::{Grant, Revocation, form, valid_token};

/// Google's sign-in page.
pub const AUTHORIZE: &str = "https://accounts.google.com/o/oauth2/v2/auth";
/// Google's token endpoint: the code exchange and the renewals.
pub const TOKEN: &str = "https://oauth2.googleapis.com/token";
/// Google's revocation endpoint.
pub const REVOKE: &str = "https://oauth2.googleapis.com/revoke";
/// Read-only access to Earth Engine: maps, pixels and features, never writes.
pub const SCOPE: &str = "https://www.googleapis.com/auth/earthengine.readonly";
/// The callback server's port, unless another is given (ArcGIS's is 7290).
pub const PORT: u16 = 7291;
/// The callback's path.
pub const CALLBACK: &str = "/";
/// An access token is renewed this long before it expires (seconds).
const REFRESH_MARGIN: i64 = 60;
/// After Google couldn't be reached for a renewal, how long until it is tried again (seconds).
const RETRY_RENEWAL: i64 = 30;
/// An access token's lifetime when Google's answer doesn't give one (seconds).
const DEFAULT_LIFETIME: i64 = 3600;

/// The redirect address of a sign-in whose callback server listens on `port`.
pub fn redirect_uri(port: u16) -> String {
    format!("http://127.0.0.1:{port}{CALLBACK}")
}

/// Whether `id` is a Google Cloud project ID: 6 to 30 lowercase letters, digits and hyphens,
/// starting with a letter and not ending with a hyphen.
pub fn valid_project(id: &str) -> bool {
    (6..=30).contains(&id.len())
        && id.starts_with(|c: char| c.is_ascii_lowercase())
        && !id.ends_with('-')
        && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Whether `secret` reads as an OAuth client secret as Google gives them (`GOCSPX-…`): letters,
/// digits, hyphens and underscores.
pub fn valid_client_secret(secret: &str) -> bool {
    !secret.is_empty() && secret.len() <= 200 && secret.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

/// Whether `id` is an OAuth client ID as Google gives them (ending in `.apps.googleusercontent.com`).
pub fn valid_client_id(id: &str) -> bool {
    id.len() <= 200
        && id
            .strip_suffix(".apps.googleusercontent.com")
            .is_some_and(|head| !head.is_empty() && head.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
}

/// Google's sign-in page for a Desktop client, asking for [`SCOPE`] only. Offline access with the
/// consent page shown each time, so Google gives a refresh token even to an account that
/// consented before (Google says installed apps always get one; asking costs nothing).
pub fn authorize_url(client_id: &str, redirect_uri: &str, challenge: &str, state: &str) -> String {
    let query = form(&[
        ("client_id", client_id),
        ("redirect_uri", redirect_uri),
        ("response_type", "code"),
        ("scope", SCOPE),
        ("access_type", "offline"),
        ("prompt", "consent"),
        ("code_challenge", challenge),
        ("code_challenge_method", "S256"),
        ("state", state),
    ]);
    format!("{AUTHORIZE}?{query}")
}

/// The form exchanging the browser's code for tokens. `client_secret` goes only when given: a
/// Desktop client's secret, which Google may ask for although it isn't kept secret on a desktop.
pub fn exchange_body(client_id: &str, client_secret: Option<&str>, code: &str, redirect_uri: &str, verifier: &str) -> String {
    let mut params = vec![("grant_type", "authorization_code"), ("client_id", client_id)];
    params.extend(client_secret.map(|c| ("client_secret", c)));
    params.extend([("code", code), ("redirect_uri", redirect_uri), ("code_verifier", verifier)]);
    form(&params)
}

/// The form renewing an access token, with the client secret when one was given.
pub fn refresh_body(client_id: &str, client_secret: Option<&str>, refresh_token: &str) -> String {
    let mut params = vec![("grant_type", "refresh_token"), ("client_id", client_id)];
    params.extend(client_secret.map(|c| ("client_secret", c)));
    params.push(("refresh_token", refresh_token));
    form(&params)
}

/// Reads the answer to the sign-in's code exchange: as [`parse_grant`], and its `scope` must list
/// [`SCOPE`]. An answer that doesn't say what it granted is refused as one without [`SCOPE`] is.
pub fn parse_sign_in_grant(body: &[u8], now: i64) -> Result<Grant, String> {
    let v: Value = serde_json::from_slice(body).map_err(|_| "Google's token answer isn't JSON".to_string())?;
    let grant = parse_grant(body, now)?;
    if v.get("scope").and_then(Value::as_str).is_none() {
        return Err(NOT_GRANTED.into());
    }
    Ok(grant)
}

/// Said when Google's grant leaves out [`SCOPE`] (the user unticked it on Google's page).
const NOT_GRANTED: &str = "Google didn't grant access to Earth Engine: sign in again and allow it on Google's page";

/// Reads Google's token answer, a renewal's as it comes. A refusal is
/// `{"error": "…", "error_description": "…"}`, often with HTTP 400. An answer whose `scope` lists
/// scopes without [`SCOPE`] is refused: no Earth Engine request would work with it. A renewal's
/// answer may leave `scope` out; the sign-in's must not ([`parse_sign_in_grant`]).
pub fn parse_grant(body: &[u8], now: i64) -> Result<Grant, String> {
    let v: Value = serde_json::from_slice(body).map_err(|_| "Google's token answer isn't JSON".to_string())?;
    if let Some(e) = v.get("error") {
        let code = e.as_str().unwrap_or("error");
        let why = match v.get("error_description").and_then(Value::as_str).filter(|d| !d.trim().is_empty()) {
            Some(d) => format!("{code} ({d})"),
            None => code.to_string(),
        };
        return Err(format!("Google refused the sign-in: {}", why.chars().take(300).collect::<String>()));
    }
    let token = v.get("access_token").and_then(Value::as_str).filter(|t| valid_token(t)).ok_or("Google gave no access token")?;
    if let Some(granted) = v.get("scope").and_then(Value::as_str)
        && !granted.split(' ').any(|s| s == SCOPE)
    {
        return Err(NOT_GRANTED.into());
    }
    let refresh = v.get("refresh_token").and_then(Value::as_str).filter(|t| valid_token(t)).map(str::to_string);
    let lifetime = v.get("expires_in").and_then(Value::as_i64).filter(|s| *s > 0).unwrap_or(DEFAULT_LIFETIME).min(366 * 86_400);
    Ok(Grant { access_token: token.to_string(), refresh_token: refresh, expires_at: now.saturating_add(lifetime), username: String::new() })
}

struct Session {
    project: String,
    client_id: String,
    /// Sent with renewals when the sign-in was given one; never shown.
    client_secret: Option<String>,
    access_token: String,
    /// Unix seconds.
    expires_at: i64,
    refresh_token: Option<String>,
    /// Unix seconds before which a renewal isn't tried again (after Google couldn't be reached).
    retry_at: i64,
    /// A renewal asked for by a refusal ([`refused`]) is under way.
    forcing: bool,
    /// The access token came from such a renewal: a refusal of it isn't renewed again.
    came_by_force: bool,
    /// A service account's sign-in: renewed with its key, read again from the file each time.
    service: Option<Service>,
    /// Why the last renewal failed while the session was kept, until one lands.
    renewal_error: Option<String>,
    /// Which sign-in this is: a renewal made for an earlier one never lands in it.
    generation: u64,
}

/// A service account's sign-in: its key file and its address. The key itself is never kept.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
struct Service {
    path: PathBuf,
    email: String,
}

/// A test's turn at the session, which the process's tests share.
#[cfg(test)]
pub(crate) fn turn() -> std::sync::MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    TURN.lock().unwrap_or_else(|e| e.into_inner())
}

fn session() -> std::sync::MutexGuard<'static, Option<Session>> {
    static S: Mutex<Option<Session>> = Mutex::new(None);
    S.lock().unwrap_or_else(|e| e.into_inner())
}

fn now_secs() -> i64 {
    web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// What may be shown about the session: never its tokens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Info {
    /// The Cloud project Earth Engine requests name.
    pub project: String,
    /// When the access token expires (Unix seconds).
    pub expires_at: i64,
    /// Whether it renews itself.
    pub renews: bool,
    /// Whether the access token has expired: no request works with it until it is renewed or
    /// the user signs in again.
    pub expired: bool,
    /// A service account's sign-in: the account's address (`None`: a user's, in the browser).
    pub account: Option<String>,
    /// Why the last renewal failed (Google not reached, a key file that can't be read), until one
    /// lands: never a token or a key.
    pub renewal_error: Option<String>,
}

impl Session {
    fn info(&self, now: i64) -> Info {
        Info {
            project: self.project.clone(),
            expires_at: self.expires_at,
            renews: self.refresh_token.is_some() || self.service.is_some(),
            expired: self.expires_at <= now,
            account: self.service.as_ref().map(|k| k.email.clone()),
            renewal_error: self.renewal_error.clone(),
        }
    }
}

/// Keeps a sign-in for `project` for the session, replacing the one kept before. The one replaced
/// isn't revoked: Google revokes an account's whole grant to a client, so revoking it could end the
/// new sign-in too. Gives what may be shown of it.
pub fn sign_in(project: &str, client_id: &str, client_secret: Option<&str>, grant: Grant) -> Info {
    keep_session(project, client_id, client_secret, None, grant)
}

fn keep_session(project: &str, client_id: &str, client_secret: Option<&str>, service: Option<Service>, grant: Grant) -> Info {
    let s = Session {
        project: project.to_string(),
        client_id: client_id.to_string(),
        client_secret: client_secret.map(str::to_string),
        access_token: grant.access_token,
        expires_at: grant.expires_at,
        refresh_token: grant.refresh_token,
        retry_at: 0,
        forcing: false,
        came_by_force: false,
        service,
        renewal_error: None,
        generation: {
            static SIGN_INS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            SIGN_INS.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1
        },
    };
    let info = s.info(now_secs());
    *session() = Some(s);
    info
}

/// The session kept, if any.
pub fn signed_in() -> Option<Info> {
    let now = now_secs();
    session().as_ref().map(|s| s.info(now))
}

/// Which sign-in a request was asked under, to hold it to: another sign-in's token (even one for the
/// same project) isn't sent for it. Its renewals are the same sign-in. No token in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignIn {
    project: String,
    /// [`Session::generation`].
    generation: u64,
}

impl SignIn {
    /// The sign-in kept now, if any.
    pub fn now() -> Option<SignIn> {
        session().as_ref().map(|s| SignIn { project: s.project.clone(), generation: s.generation })
    }

    /// The Cloud project its requests name.
    pub fn project(&self) -> &str {
        &self.project
    }

    /// Which sign-in session this is; changes whenever the user signs out or in again.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Whether it is still the one kept: not signed out, ended or replaced since.
    pub fn is_current(&self) -> bool {
        session().as_ref().is_some_and(|s| s.generation == self.generation)
    }
}

/// Whether the session kept was signed in with `client_id`.
pub fn holds_client(client_id: &str) -> bool {
    session().as_ref().is_some_and(|s| s.client_id == client_id)
}

/// The `Authorization` header's value for an Earth Engine request, while the access token hasn't
/// expired.
pub fn authorization() -> Option<String> {
    authorization_inner(|_| true)
}

/// The `Authorization` header's value for an Earth Engine request to `project`, while the current
/// session belongs to `project` and its access token hasn't expired.
pub fn authorization_for(project: &str) -> Option<String> {
    authorization_inner(|s| s.project == project)
}

/// [`authorization`], when the session kept is one `whose` takes.
fn authorization_inner(whose: impl Fn(&Session) -> bool) -> Option<String> {
    let now = now_secs();
    session().as_ref().filter(|s| whose(s) && s.expires_at > now).map(|s| format!("Bearer {}", s.access_token))
}

/// A renewal to send: the token request renewing the session.
#[derive(Clone, PartialEq, Eq)]
pub struct Renewal {
    /// The token endpoint, and the form to POST to it.
    pub endpoint: String,
    pub body: String,
    refresh: String,
    /// A service account's renewal: the key file whose signed request is the form, made when it
    /// is sent (`body` is then empty).
    key: Option<PathBuf>,
    /// The service account's address, for a service account's renewal.
    account: Option<String>,
    /// The sign-in it renews ([`Session::generation`]).
    generation: u64,
}

/// The renewal the session needs: it has a refresh token or a service account's key, its access
/// token is about to expire, and Google wasn't just found unreachable.
pub fn renewal_due() -> Option<Renewal> {
    renewal_due_for(|_| true)
}

/// [`renewal_due`], when the session kept is one `whose` takes.
fn renewal_due_for(whose: impl Fn(&Session) -> bool) -> Option<Renewal> {
    let now = now_secs();
    let guard = session();
    let s = guard.as_ref().filter(|s| whose(s))?;
    let key = s.service.as_ref().map(|k| k.path.clone());
    let refresh = match (&s.refresh_token, &key) {
        (Some(refresh), _) => refresh.clone(),
        (None, Some(_)) => String::new(),
        (None, None) => return None,
    };
    ((s.forcing || s.expires_at - now <= REFRESH_MARGIN) && now >= s.retry_at).then(|| Renewal {
        endpoint: token_endpoint(TOKEN),
        body: if key.is_some() { String::new() } else { refresh_body(&s.client_id, s.client_secret.as_deref(), &refresh) },
        refresh,
        key,
        account: s.service.as_ref().map(|k| k.email.clone()),
        generation: s.generation,
    })
}

/// Where a token request goes: `url`, Google's, or a test's Earth Engine on 127.0.0.1 (`testing`
/// feature, [`set_test_api`](crate::ee_maps::set_test_api)).
fn token_endpoint(url: &str) -> String {
    #[cfg(any(test, feature = "testing"))]
    if crate::ee_maps::api() != crate::ee_maps::API {
        return format!("{}/token", crate::ee_maps::api());
    }
    url.to_string()
}

impl Renewal {
    /// Whether `s` is the session this renewal was made for: the same sign-in, not a later one
    /// with the same key file or refresh token.
    fn renews(&self, s: &Session) -> bool {
        s.generation == self.generation
            && match &self.key {
                Some(path) => s.service.as_ref().is_some_and(|k| &k.path == path && Some(&k.email) == self.account.as_ref()),
                None => s.refresh_token.as_deref() == Some(self.refresh.as_str()),
            }
    }
}

/// Lands a renewal's answer: a new access token is kept; a refusal ends the session; Google not
/// reached (`Err`), or an answer that isn't a JSON object (a proxy's error page), keeps it and
/// holds off renewing for a while. Nothing changes for a session signed out or replaced since.
pub fn renewal_done(r: &Renewal, answer: Result<&[u8], String>) {
    let mut guard = session();
    let Some(s) = guard.as_mut().filter(|s| r.renews(s)) else { return };
    let answer = answer.and_then(|body| {
        if serde_json::from_slice::<Value>(body).is_ok_and(|v| v.is_object()) {
            Ok(body)
        } else {
            Err("Google's answer isn't JSON".to_string())
        }
    });
    match answer.map(|body| parse_grant(body, now_secs())) {
        Ok(Ok(grant)) => {
            s.access_token = grant.access_token;
            s.expires_at = grant.expires_at;
            if grant.refresh_token.is_some() {
                s.refresh_token = grant.refresh_token;
            }
            s.came_by_force = std::mem::take(&mut s.forcing);
            s.renewal_error = None;
        }
        // A service account's key can be fixed (or its access granted again) and the next renewal
        // tried: its session is kept, saying why, until the token expires.
        Ok(Err(e)) if s.service.is_some() => {
            log::warn!("{}: Google refused to renew the Earth Engine sign-in: {e}", s.project);
            s.retry_at = now_secs() + RETRY_RENEWAL;
            s.renewal_error = Some(e.chars().take(300).collect());
        }
        Ok(Err(e)) => {
            log::warn!("{}: the Earth Engine sign-in ended: {e}", s.project);
            *guard = None;
        }
        Err(e) => {
            log::warn!("{}: couldn't renew the Earth Engine sign-in: {e}", s.project);
            s.retry_at = now_secs() + RETRY_RENEWAL;
            s.renewal_error = Some(e.chars().take(300).collect());
        }
    }
}

/// Earth Engine refused the access token (`sent`, the `Authorization` value a request carried;
/// `None`: the one kept): the next request renews it, still sending it until a renewal lands
/// (Google not reached, it stays). Once: a token a refusal renewed isn't renewed again when it is
/// refused too, nor one that can't be renewed. Returns whether a renewal is due.
pub fn refused(sent: Option<&str>) -> bool {
    let mut guard = session();
    let Some(s) = guard.as_mut() else { return false };
    if (s.refresh_token.is_none() && s.service.is_none())
        || s.forcing
        || s.came_by_force
        || sent.is_some_and(|a| a != format!("Bearer {}", s.access_token))
    {
        return false;
    }
    s.forcing = true;
    true
}

/// The revocation of a grant: its refresh token, or its access token when it has none (Google
/// revokes the refresh token with its access token).
fn revocation(access_token: &str, refresh_token: Option<&str>) -> Revocation {
    Revocation { endpoint: REVOKE.to_string(), body: form(&[("token", refresh_token.unwrap_or(access_token))]) }
}

/// Forgets the session. Returns the revocation to send, or `None` when none was kept or it was a
/// service account's (see [`sign_out_client`]).
pub fn sign_out() -> Option<Revocation> {
    sign_out_client().and_then(|(_, r)| r)
}

/// [`sign_out`], with the client the session was signed in with. A service account's access token
/// isn't revoked (`None`): it stays valid at Google until it expires.
pub fn sign_out_client() -> Option<(String, Option<Revocation>)> {
    session().take().map(|s| {
        let revocation = s.service.is_none().then(|| revocation(&s.access_token, s.refresh_token.as_deref()));
        (s.client_id, revocation)
    })
}

// ---------------------------------------------------------------------------------------------
// The desktop and the command line: the callback server, renewing and revoking.

#[cfg(not(target_arch = "wasm32"))]
pub use native::*;

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    use super::Info;
    use crate::arcgis_auth::{Callback, Grant, Revocation, bind, post_form_status, post_form_to, random_token, serve_callback};

    /// The sign-in under way, or how the last one ended.
    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    pub enum Progress {
        #[default]
        Idle,
        /// Waiting for the browser to come back from Google's page, or for a service account's token.
        Pending {
            project: String,
        },
        Done(Info),
        Failed(String),
    }

    /// How the last sign-out's revocation at Google went.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum Revoked {
        Sending,
        Done,
        Failed(String),
        /// A service account's sign-out: its access token was forgotten, not revoked.
        NotRevoked,
    }

    pub(super) const CANCELLED: &str = "the sign-in was cancelled";
    /// A cancelled sign-in's token left at Google, as a session with its client is kept.
    pub(super) const HELD: &str =
        "the sign-in was cancelled; its token wasn't revoked at Google, as that could end the sign-in kept with the same client too";

    pub(super) struct Flow {
        progress: Progress,
        cancel: Option<Arc<AtomicBool>>,
        /// How many sign-ins were started: a sign-in tells its outcome only while it is the latest.
        pub(super) started: u64,
        /// Invalidates a service-account grant requested before cancellation or a newer sign-in.
        generation: u64,
        /// What cancelled sign-ins said of tokens they left valid at Google, one per client: said
        /// until a sign-out of that client is confirmed revoked (Google then revokes the account's
        /// whole grant to it).
        unrevoked: Vec<(String, String)>,
        pub(super) revoked: Option<Revoked>,
        /// Which sign-out [`revoked`] tells: a revocation still under way for an earlier one doesn't
        /// replace what a later sign-in or sign-out said.
        pub(super) revocations: u64,
    }

    pub(super) fn flow() -> std::sync::MutexGuard<'static, Flow> {
        static F: Mutex<Flow> = Mutex::new(Flow {
            progress: Progress::Idle,
            cancel: None,
            started: 0,
            generation: 0,
            unrevoked: Vec::new(),
            revoked: None,
            revocations: 0,
        });
        F.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The sign-in under way, or how the last one ended. A sign-in whose session has ended since
    /// (signed out, or its renewal refused) is idle again.
    pub fn progress() -> Progress {
        let mut f = flow();
        if matches!(f.progress, Progress::Done(_)) && super::signed_in().is_none() {
            f.progress = Progress::Idle;
        }
        f.progress.clone()
    }

    /// What cancelled sign-ins said of tokens they left valid at Google, until a sign-out of their
    /// client is confirmed revoked.
    pub fn warning() -> Option<String> {
        let f = flow();
        (!f.unrevoked.is_empty()).then(|| f.unrevoked.iter().map(|(_, text)| text.as_str()).collect::<Vec<_>>().join("; "))
    }

    /// How the last sign-out's revocation went, if one was sent.
    pub fn revoked() -> Option<Revoked> {
        flow().revoked.clone()
    }

    /// Stops sign-ins under way, including service-account grants requested off-thread.
    pub fn cancel_sign_in() {
        cancel_pending(&mut flow());
    }

    fn cancel_pending(f: &mut Flow) {
        f.generation = f.generation.wrapping_add(1);
        if let Some(c) = f.cancel.take() {
            c.store(true, Ordering::SeqCst);
        }
        if matches!(f.progress, Progress::Pending { .. }) {
            f.progress = Progress::Failed(CANCELLED.into());
        }
    }

    struct Pending {
        project: String,
        client_id: String,
        client_secret: Option<String>,
        redirect: String,
        verifier: String,
        state: String,
    }

    /// Starts signing in to Earth Engine for `project` with a Desktop OAuth client's
    /// `client_id`: binds the callback server on `port` and gives Google's sign-in page to open
    /// in the browser. The session is kept when the browser comes back ([`progress`] tells); the
    /// wait runs on its own thread.
    pub fn start_sign_in(project: &str, client_id: &str, client_secret: Option<&str>, port: u16) -> Result<String, String> {
        if !super::valid_project(project) {
            return Err("the project isn't a Google Cloud project ID".into());
        }
        if !super::valid_client_id(client_id) {
            return Err("the client ID isn't a Google OAuth client ID".into());
        }
        if client_secret.is_some_and(|c| !super::valid_client_secret(c)) {
            return Err("the client secret isn't a Google OAuth client secret".into());
        }
        cancel_sign_in();
        let redirect = super::redirect_uri(port);
        let listener = bind(port)?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let verifier = random_token()?;
        let state = random_token()?;
        let url = super::authorize_url(client_id, &redirect, &crate::arcgis_auth::pkce_challenge(&verifier), &state);
        let cancel = Arc::new(AtomicBool::new(false));
        let started = install(project, cancel.clone());
        let pending = Pending {
            project: project.to_string(),
            client_id: client_id.to_string(),
            client_secret: client_secret.map(str::to_string),
            redirect,
            verifier,
            state,
        };
        let spawned = std::thread::Builder::new().name("rustgis-ee-sign-in".into()).spawn(move || {
            let result = serve(listener, &cancel, &pending);
            tell(started, result.map(drop));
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

    /// Makes a sign-in for `project`, stopped by `cancel`, the one under way, and gives its number.
    /// The one it replaces is cancelled here too: two starts overlapping past the first one's
    /// `cancel_sign_in` would otherwise leave it running, able to keep its session after a cancel
    /// that reaches only the newer one.
    pub(super) fn install(project: &str, cancel: Arc<AtomicBool>) -> u64 {
        let mut f = flow();
        f.started += 1;
        f.generation = f.generation.wrapping_add(1);
        f.progress = Progress::Pending { project: project.to_string() };
        if let Some(replaced) = f.cancel.replace(cancel) {
            replaced.store(true, Ordering::SeqCst);
        }
        f.started
    }

    /// Tells how sign-in number `started` ended, as the progress while it is the latest (a session
    /// it kept was told as it was kept, see [`keep`]). A token a cancelled sign-in left valid is
    /// the [`warning`] whether or not it is the latest (see [`after_cancel`]).
    pub(super) fn tell(started: u64, result: Result<(), String>) {
        let mut f = flow();
        if f.started != started {
            return;
        }
        if let Err(e) = result {
            f.progress = Progress::Failed(e);
        }
        f.cancel = None;
    }

    fn serve(listener: TcpListener, cancel: &AtomicBool, p: &Pending) -> Result<Info, String> {
        let callback = Callback { path: super::CALLBACK, state: &p.state, who: "Google" };
        serve_callback(
            listener,
            cancel,
            &callback,
            |code| finish(p, code, cancel),
            |info| format!("RustGIS is signed in to Earth Engine for the project {}. You can close this tab.", info.project),
        )
    }

    /// Keeps the session unless the sign-in was cancelled, and tells it, in one step under the
    /// sign-in's lock: a cancel (and `ee.signOut`, which cancels first) lands wholly before it,
    /// and the grant comes back, or wholly after it. Never a cancelled status beside a session.
    /// What was read before is forgotten: a tile's address doesn't name the account.
    pub(super) fn keep(
        project: &str,
        client_id: &str,
        client_secret: Option<&str>,
        grant: Grant,
        cancel: &AtomicBool,
    ) -> Result<Info, Grant> {
        let mut f = flow();
        if cancel.load(Ordering::SeqCst) {
            return Err(grant);
        }
        let info = super::sign_in(project, client_id, client_secret, grant);
        crate::cache::sign_out();
        f.progress = Progress::Done(info.clone());
        f.cancel = None;
        Ok(info)
    }

    /// Exchanges the code and keeps the session; a sign-in cancelled meanwhile revokes its grant.
    fn finish(p: &Pending, code: &str, cancel: &AtomicBool) -> Result<Info, String> {
        let body = post_form_to(
            "Google",
            super::TOKEN,
            &super::exchange_body(&p.client_id, p.client_secret.as_deref(), code, &p.redirect, &p.verifier),
        )?;
        let grant = super::parse_sign_in_grant(&body, super::now_secs())?;
        let grant = match keep(&p.project, &p.client_id, p.client_secret.as_deref(), grant, cancel) {
            Ok(info) => return Ok(info),
            Err(grant) => grant,
        };
        // Sent here, on the sign-in's own thread: what Google answered is the sign-in's outcome.
        Err(after_cancel(&p.client_id, &grant, |url, body| post_form_status("Google", url, body)))
    }

    /// What a sign-in cancelled after Google gave its grant ends with: its grant revoked with
    /// `post` (a test's endpoint), or, when it can't be, why its token stays valid, which is also
    /// the [`warning`] for its client.
    pub(super) fn after_cancel(client_id: &str, grant: &Grant, post: impl FnOnce(&str, &str) -> Result<(u16, Vec<u8>), String>) -> String {
        // Google revokes an account's whole grant to a client: revoking this one could end the
        // session kept with the same client too, while RustGIS still shows it.
        let said = if super::holds_client(client_id) { HELD.to_string() } else { revoke_cancelled(grant, post) };
        // Confirmed (the plain cancel), Google has revoked the account's whole grant to the
        // client, as a sign-out's revocation does: what was said of it goes.
        let mut f = flow();
        f.unrevoked.retain(|(c, _)| c != client_id);
        if said != CANCELLED {
            f.unrevoked.push((client_id.to_string(), said.clone()));
        }
        said
    }

    /// Revokes a cancelled sign-in's grant with `post` (a test's endpoint) and gives what the
    /// sign-in ends with: the cancel, or that its token stays valid at Google.
    pub(super) fn revoke_cancelled(grant: &Grant, post: impl FnOnce(&str, &str) -> Result<(u16, Vec<u8>), String>) -> String {
        let r = super::revocation(&grant.access_token, grant.refresh_token.as_deref());
        match unconfirmed(post(&r.endpoint, &r.body)) {
            None => CANCELLED.into(),
            Some(why) => unrevoked("the sign-in was cancelled, but its token", &why),
        }
    }

    /// Tells a service account's sign-out: its token was forgotten here, not revoked at Google.
    pub fn not_revoked() {
        let mut f = flow();
        f.revoked = Some(Revoked::NotRevoked);
        f.revocations += 1;
    }

    /// Sends a sign-out's revocation off the caller's thread; [`revoked`] tells how it went. A
    /// thread refused is told at once.
    pub fn revoke(client_id: String, r: Revocation) {
        let generation = {
            let mut f = flow();
            f.revoked = Some(Revoked::Sending);
            f.revocations += 1;
            f.revocations
        };
        let spawned = std::thread::Builder::new()
            .name("rustgis-ee-revoke".into())
            .spawn(move || revoke_as(generation, &client_id, &r, |url, body| post_form_status("Google", url, body)));
        if let Err(e) = spawned {
            let mut f = flow();
            if f.revocations == generation {
                f.revoked =
                    Some(Revoked::Failed(unrevoked("the signed-out token", &format!("the system refused a thread to send it on: {e}"))));
            }
        }
    }

    /// Sends `r`, the revocation of a session signed in with `client_id`, with `post` (a test's
    /// endpoint) and tells how it went. Confirmed, Google has revoked the account's whole grant to
    /// that client: the tokens cancelled sign-ins left valid with it are no longer said.
    #[cfg(test)]
    pub(super) fn revoke_with(client_id: &str, r: &Revocation, post: impl FnOnce(&str, &str) -> Result<(u16, Vec<u8>), String>) {
        let generation = flow().revocations;
        revoke_as(generation, client_id, r, post);
    }

    /// [`revoke_with`] for sign-out number `generation`: its outcome is told only while no later
    /// sign-in or sign-out has said something else.
    pub(super) fn revoke_as(
        generation: u64,
        client_id: &str,
        r: &Revocation,
        post: impl FnOnce(&str, &str) -> Result<(u16, Vec<u8>), String>,
    ) {
        let outcome = match unconfirmed(post(&r.endpoint, &r.body)) {
            None => Revoked::Done,
            Some(why) => Revoked::Failed(unrevoked("the signed-out token", &why)),
        };
        let mut f = flow();
        if outcome == Revoked::Done {
            f.unrevoked.retain(|(c, _)| c != client_id);
        }
        if f.revocations == generation {
            f.revoked = Some(outcome);
        }
    }

    /// Why Google's answer to a revocation doesn't confirm it, if it doesn't. Google answers a
    /// revocation with HTTP 200 and no error; a refusal is `{"error": "…"}`, often with HTTP 400.
    /// Only a 2xx answer confirms it.
    fn unconfirmed(answer: Result<(u16, Vec<u8>), String>) -> Option<String> {
        let (status, body) = match answer {
            Ok(answer) => answer,
            Err(e) => return Some(e),
        };
        let json = serde_json::from_slice::<serde_json::Value>(&body);
        let refused = json.as_ref().is_ok_and(|v| v.get("error").is_some());
        if !(200..300).contains(&status) && !refused {
            return Some(format!("Google answered HTTP {status}"));
        }
        if body.iter().all(u8::is_ascii_whitespace) {
            return None;
        }
        match json {
            Ok(v) if v.get("error").is_none() => None,
            Ok(v) => {
                let code = v["error"].as_str().unwrap_or("error");
                let why = match v.get("error_description").and_then(serde_json::Value::as_str) {
                    Some(d) => format!("Google refused it: {code} ({d})"),
                    None => format!("Google refused it: {code}"),
                };
                Some(why.chars().take(300).collect())
            }
            Err(_) => Some("Google's answer isn't JSON".into()),
        }
    }

    fn unrevoked(what: &str, why: &str) -> String {
        format!("{what} wasn't revoked at Google ({why}): it stays valid there until its access is removed in your Google Account")
    }

    /// Reads the service account key file at `path` and trades a request signed with it for an
    /// access token at Google's token endpoint: the account's address and the grant. Blocking: run
    /// it off the window's thread.
    pub fn service_grant(path: &std::path::Path) -> Result<(String, Grant), String> {
        super::service::grant_using(path, |url, body| post_form_to("Google", &super::token_endpoint(url), body))
    }

    /// A service account's sign-in under way ([`begin_service_sign_in`]). Dropped before it ended
    /// (its work was cancelled while it waited, say), [`progress`] tells it was cancelled.
    pub struct ServiceSignIn {
        generation: u64,
    }

    impl Drop for ServiceSignIn {
        fn drop(&mut self) {
            let mut f = flow();
            if f.generation == self.generation && matches!(f.progress, Progress::Pending { .. }) {
                f.progress = Progress::Failed(CANCELLED.into());
            }
        }
    }

    /// Makes a service account's sign-in for `project` the one under way, before its worker reads
    /// the key: one asked for earlier is cancelled, a browser's too, as by [`start_sign_in`].
    pub fn begin_service_sign_in(project: &str) -> ServiceSignIn {
        let mut f = flow();
        cancel_pending(&mut f);
        f.started += 1;
        f.progress = Progress::Pending { project: project.to_string() };
        ServiceSignIn { generation: f.generation }
    }

    const STALE_SIGN_IN: &str = "the sign-in was cancelled or replaced. Nothing changed.";

    /// Skips file and network I/O if the request became stale while it waited for its worker.
    pub fn service_grant_if_current(path: &std::path::Path, request: &ServiceSignIn) -> Result<(String, Grant), String> {
        if flow().generation != request.generation {
            return Err(STALE_SIGN_IN.into());
        }
        service_grant(path)
    }

    /// Keeps `grant`, the service account `email`'s, with its key file at `path` for renewals, as
    /// the sign-in for `project`, replacing the one kept before: what was read before is forgotten,
    /// as in [`keep`]. A grant that failed keeps the session there was, and [`progress`] tells why,
    /// without the key file's path.
    pub fn sign_in_service(
        project: &str,
        path: &std::path::Path,
        request: &ServiceSignIn,
        grant: Result<(String, Grant), String>,
    ) -> Result<Info, String> {
        let mut f = flow();
        if f.generation != request.generation {
            return Err(STALE_SIGN_IN.into());
        }
        // Any caller may read the progress; only the one who gave the key file is told its path.
        let (email, grant) =
            grant.inspect_err(|e| f.progress = Progress::Failed(e.replace(&path.display().to_string(), "the key file")))?;
        // What an earlier sign-out's revocation said belongs to a sign-in no longer shown.
        f.revoked = None;
        f.revocations += 1;
        let service = super::Service { path: path.to_path_buf(), email };
        let info = super::keep_session(project, "", None, Some(service), grant);
        crate::cache::sign_out();
        f.progress = Progress::Done(info.clone());
        Ok(info)
    }

    /// Like [`authorization`](super::authorization), renewing the access token first when it is
    /// about to expire. A refused renewal ends the session; Google not reached keeps it.
    pub fn authorization_fresh() -> Option<String> {
        authorization_fresh_using(|url, body| post_form_to("Google", url, body))
    }

    /// Like [`authorization_for`](super::authorization_for), renewing the access token first when
    /// `project`'s session is about to expire. Returns `None` if the session no longer belongs to
    /// `project` after renewal.
    pub fn authorization_fresh_for(project: &str) -> Option<String> {
        authorization_fresh_for_using(project, |url, body| post_form_to("Google", url, body))
    }

    impl super::SignIn {
        /// The `Authorization` header's value for a request asked under this sign-in, renewed first
        /// when it is about to expire (`post` sends the token request); `None` when it has expired, was
        /// signed out or was replaced.
        pub(crate) fn authorization_fresh_using(&self, post: impl FnOnce(&str, &str) -> Result<Vec<u8>, String>) -> Option<String> {
            authorization_fresh_inner(|s| s.generation == self.generation, post)
        }
    }

    fn renewing() -> &'static Mutex<()> {
        static RENEWING: Mutex<()> = Mutex::new(());
        &RENEWING
    }

    /// [`authorization_fresh`], its token request sent by `post` (a test's token endpoint).
    pub(crate) fn authorization_fresh_using(post: impl FnOnce(&str, &str) -> Result<Vec<u8>, String>) -> Option<String> {
        authorization_fresh_inner(|_| true, post)
    }

    /// [`authorization_fresh_for`], its token request sent by `post` (a test's token endpoint).
    pub(crate) fn authorization_fresh_for_using(project: &str, post: impl FnOnce(&str, &str) -> Result<Vec<u8>, String>) -> Option<String> {
        authorization_fresh_inner(|s| s.project == project, post)
    }

    fn authorization_fresh_inner(
        whose: impl Fn(&super::Session) -> bool,
        post: impl FnOnce(&str, &str) -> Result<Vec<u8>, String>,
    ) -> Option<String> {
        if super::renewal_due_for(&whose).is_some() {
            // One renewal at a time: the others wait for it, then find the token fresh. A service
            // account's renewal reads its key file under this lock too: only a regular file of at
            // most 64 KiB is read, never a pipe that could hold the others.
            let _one = renewing().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(r) = super::renewal_due_for(&whose) {
                let answer = match &r.key {
                    // A key file that can't be read or signed with now, or that holds another
                    // account's key, is told as Google not reached: the token kept stays until it expires.
                    Some(path) => super::service::request(path, super::now_secs()).and_then(|(body, email)| {
                        if super::signed_in().and_then(|i| i.account).as_deref() != Some(email.as_str()) {
                            return Err(format!("{} now holds another service account's key: sign in again (ee.signIn)", path.display()));
                        }
                        post(&r.endpoint, &body)
                    }),
                    None => post(&r.endpoint, &r.body),
                };
                super::renewal_done(&r, answer.as_deref().map_err(String::clone));
            }
        }
        super::authorization_inner(whose)
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod service;

#[cfg(test)]
mod tests;
