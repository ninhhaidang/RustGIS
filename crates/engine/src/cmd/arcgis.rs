//! Signing in to ArcGIS Online or an ArcGIS Enterprise portal, so its secured services can be
//! read, and tokens given for an ArcGIS Server. Sessions are kept in memory for the session only,
//! never in the project (see `rustgis_tiles::arcgis_auth`).

use serde_json::{Value, json};

use super::{f, ps};
use crate::render::rustgis_tiles::arcgis_auth::{self, Info};
use crate::{CmdResult, CommandSpec as C, Session};

/// Declares sign-in changes as reserved account operations, independently of their network reach.
pub fn commands() -> Vec<C> {
    vec![
        C::new("arcgis.signIn", "Sign In to ArcGIS", "Home › Add › Service", sign_in).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Network).with(crate::policy::Effect::Reserved)).view().params(
            r#"{"portal"?: "the portal's address: an ArcGIS Online organization's (https://myorg.maps.arcgis.com) or an ArcGIS Enterprise portal's (https://gis.example.org/portal); ArcGIS Online when blank", "clientId"?: "the client id of an OAuth app registered on the portal (Developer credentials) whose redirect URLs list http://127.0.0.1:7290/arcgis/callback; RustGIS's own app when absent on ArcGIS Online (required for ArcGIS Enterprise)", "port"?: "the callback server's port (7290; the redirect URL registered must name it)"} → the sign-in page to open in the browser; the session is kept when the browser comes back (arcgis.status tells). Desktop and command line only"#,
        ),
        C::new("arcgis.token", "Use ArcGIS Token", "Home › Add › Service", token).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Network).with(crate::policy::Effect::Reserved)).view().params(
            r#"{"url": "an ArcGIS REST address on https:// (a service's, …/rest/services, or a portal's …/sharing/rest)", "token": "an ArcGIS token for it"} — kept for the session only, never in the project; sent to that ArcGIS Server's (or portal's) requests only. A service address given to service.layers or service.add with ?token=… does the same"#,
        ),
        C::new("arcgis.signOut", "Sign Out of ArcGIS", "Home › Add › Service", sign_out).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Network).with(crate::policy::Effect::Reserved))
            .view()
            .params(r#"{"portal"?: "a signed-in portal's address, or a server a token was given for (arcgis.status lists them); every one when absent"}"#),
        C::new("arcgis.cancelSignIn", "Cancel ArcGIS Sign-In", "Home › Add › Service", |_s, _p| {
            #[cfg(not(target_arch = "wasm32"))]
            arcgis_auth::cancel_sign_in();
            Ok(status())
        }).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Reserved))
        .view(),
        C::new("arcgis.status", "ArcGIS Sign-In Status", "Home › Add › Service", |_s, _p| Ok(status())).roles(&[]).effects(crate::policy::Effects::NONE).view(),
    ]
}

fn info_json(i: &Info) -> Value {
    json!({
        "portal": i.portal,
        "username": i.username,
        "expires": i.expires_at.map(crate::render::rustgis_tiles::earthdata::date_of),
        "renews": i.renews,
        "kind": if i.token { "token" } else { "signIn" },
    })
}

/// What `arcgis.signOut` says of a static token's sign-out.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
const NOT_REVOKED: &str = "the ArcGIS token was forgotten here, not revoked at the portal: it stays valid there until it expires";

/// The sessions kept, the sign-in under way or how the last one ended, and how the last sign-out's
/// portal revocation went.
pub fn status() -> Value {
    let sessions: Vec<Value> = arcgis_auth::list().iter().map(info_json).collect();
    let out = json!({
        "sessions": sessions,
        "redirectUri": arcgis_auth::redirect_uri(arcgis_auth::PORT),
        "signIn": progress(),
        "signOut": revocation(),
    });
    #[cfg(not(target_arch = "wasm32"))]
    let out = {
        let mut out = out;
        if let Some(unconfirmed) = unconfirmed_json(&arcgis_auth::unconfirmed_revocations()) {
            out["unconfirmed"] = unconfirmed;
        }
        out
    };
    out
}

/// The tokens portals didn't confirm revoking since the app started, which a later sign-in or
/// sign-out doesn't take off `signOut`'s one line: why, and how many tokens each is for.
#[cfg(not(target_arch = "wasm32"))]
fn unconfirmed_json(all: &arcgis_auth::RevocationFailures) -> Option<Value> {
    if all.failures.is_empty() {
        return None;
    }
    let failures: Vec<Value> = all.failures.iter().map(|f| json!({"tokens": f.failed, "error": f.why.to_string()})).collect();
    let mut out = json!({"failures": failures, "note": "these tokens may stay valid on the portal until they expire"});
    if all.left_out > 0 {
        out["earlierTokensLeftOut"] = json!(all.left_out);
    }
    Some(out)
}

/// How the last sign-out's revocation at the portal went; null when none was sent.
#[cfg(not(target_arch = "wasm32"))]
fn revocation() -> Value {
    revocation_json(arcgis_auth::revocation_status())
}

#[cfg(not(target_arch = "wasm32"))]
fn revocation_json(status: Option<(arcgis_auth::Revoked, usize)>) -> Value {
    use arcgis_auth::Revoked;
    let Some((state, not_revoked)) = status else {
        return Value::Null;
    };
    let mut out = match state {
        Revoked::Sending => json!({"state": "revoking"}),
        Revoked::Done => json!({"state": "revoked"}),
        Revoked::Failed(e) => json!({"state": "failed", "error": e}),
        Revoked::NotRevoked => return json!({"state": "notRevoked", "notRevoked": not_revoked, "note": NOT_REVOKED}),
    };
    if not_revoked > 0 {
        out["notRevoked"] = json!(not_revoked);
        out["note"] = json!(NOT_REVOKED);
    }
    out
}

/// The browser forgets sessions locally without revoking tokens at the portal; cleared by a new
/// browser sign-in or token.
#[cfg(target_arch = "wasm32")]
fn revocation() -> Value {
    let count = arcgis_auth::wasm_not_revoked();
    if count > 0 { json!({"state": "notRevoked", "notRevoked": count, "note": NOT_REVOKED}) } else { Value::Null }
}

#[cfg(not(target_arch = "wasm32"))]
fn progress() -> Value {
    use arcgis_auth::Progress;
    match arcgis_auth::progress() {
        Progress::Idle => json!({"state": "idle"}),
        Progress::Pending { portal } => json!({"state": "pending", "portal": portal}),
        Progress::Done(i) => json!({"state": "signedIn", "portal": i.portal, "username": i.username}),
        Progress::Failed(e) => json!({"state": "failed", "error": e}),
    }
}

/// The browser doesn't sign in itself (see `start`).
#[cfg(target_arch = "wasm32")]
fn progress() -> Value {
    json!({"state": "idle"})
}

fn sign_in(_s: &mut Session, p: &Value) -> CmdResult {
    let portal = arcgis_auth::portal_base(ps(p, "portal").unwrap_or(""))?;
    // RustGIS's own app on ArcGIS Online when none is given; an Enterprise portal registers one.
    let client_id = arcgis_auth::client_id_for(&portal, ps(p, "clientId").unwrap_or("")).ok_or(
        "clientId is required for an ArcGIS Enterprise portal: the client id of an OAuth app registered on it (Content › New item › Developer credentials)",
    )?;
    let port = callback_port(p, arcgis_auth::PORT)?;
    start(&portal, &client_id, port)
}

/// A sign-in's `port` for its callback server: `default` when absent or null; anything but a
/// whole number from 1024 to 65535 (`false`, a word) is refused rather than taken for the default.
/// Shared with `ee.signIn`.
pub(super) fn callback_port(p: &Value, default: u16) -> Result<u16, String> {
    match (p.get("port").filter(|v| !v.is_null()), f(p, "port")) {
        (None, _) => Ok(default),
        (Some(_), Some(n)) if (1024.0..=65535.0).contains(&n) && n.fract() == 0.0 => Ok(n as u16),
        (Some(_), _) => Err("port is a whole number from 1024 to 65535".into()),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn start(portal: &str, client_id: &str, port: u16) -> CmdResult {
    let url = arcgis_auth::start_sign_in(portal, client_id, port)?;
    Ok(json!({"url": url, "portal": portal, "redirectUri": arcgis_auth::redirect_uri(port), "state": "pending"}))
}

#[cfg(target_arch = "wasm32")]
fn start(_portal: &str, _client_id: &str, _port: u16) -> CmdResult {
    Err("signing in to ArcGIS needs the desktop app; in the browser, give a token (arcgis.token, or the service's address with ?token=…)"
        .into())
}

fn token(_s: &mut Session, p: &Value) -> CmdResult {
    let url = ps(p, "url").map(str::trim).filter(|u| !u.is_empty()).ok_or("url is required (an ArcGIS REST address)")?;
    let token = ps(p, "token").map(str::trim).filter(|t| !t.is_empty()).ok_or("token is required")?;
    let root = arcgis_auth::add_token(url, token)?;
    crate::render::rustgis_tiles::cache::sign_out();
    Ok(json!({"server": root, "sessions": status()["sessions"]}))
}

/// Says how many sign-out revocations went unsent, the system having refused a thread to send
/// them on: the portal accepts those tokens until they expire.
#[cfg(not(target_arch = "wasm32"))]
fn say_unrevoked(s: &mut Session, sent: Result<(), Vec<arcgis_auth::Revocation>>) {
    if let Err(unsent) = sent {
        s.notify(
            format!(
                "{} sign-in token(s) weren't revoked at the portal: the system refused a thread to send them on. The portal accepts them until they expire.",
                unsent.len()
            ),
            true,
        );
    }
}

fn sign_out(s: &mut Session, p: &Value) -> CmdResult {
    // Only an absent (or blank) portal means every session: junk is refused, not taken for it.
    if p.get("portal").is_some_and(|v| !v.is_null() && !v.is_string()) {
        return Err("portal is a signed-in portal's address (arcgis.status lists them)".into());
    }
    let portal = match ps(p, "portal").map(str::trim).filter(|s| !s.is_empty()) {
        // A portal's address in any of its forms, or a server root as arcgis.status lists it.
        Some(given) => {
            let base = arcgis_auth::portal_base(given).unwrap_or_else(|_| given.to_string());
            let known = arcgis_auth::list();
            let pick = [base.as_str(), given.trim_end_matches('/')].into_iter().find(|c| known.iter().any(|i| i.portal == *c));
            Some(pick.ok_or_else(|| format!("{given}: not signed in (arcgis.status lists the sessions)"))?.to_string())
        }
        None => None,
    };
    let (revocations, gone) = arcgis_auth::sign_out(portal.as_deref());
    // Tiles and documents read with the token are cached by address: they go with it.
    if gone > 0 {
        crate::render::rustgis_tiles::cache::sign_out();
    }
    #[cfg(not(target_arch = "wasm32"))]
    if gone > 0 {
        let not_revoked = gone.saturating_sub(revocations.len());
        if revocations.is_empty() {
            arcgis_auth::not_revoked(not_revoked);
        } else {
            say_unrevoked(s, arcgis_auth::revoke_all(revocations, not_revoked));
        }
    }
    #[cfg(target_arch = "wasm32")]
    if gone > 0 {
        arcgis_auth::record_wasm_sign_out(gone);
        if !revocations.is_empty() {
            s.notify(NOT_REVOKED, false);
        }
    }
    let mut out = json!({"signedOut": gone, "sessions": status()["sessions"]});
    if gone > 0 {
        out["signOut"] = revocation();
    }
    Ok(out)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    /// Revocations a refused thread left unsent are said once, with their count; sent ones aren't.
    #[test]
    fn unsent_revocations_are_said_and_sent_ones_are_not() {
        let mut s = Session::new(crate::Project::default());
        let r = || arcgis_auth::Revocation {
            endpoint: "https://portal.example/sharing/rest/oauth2/revokeToken".into(),
            body: "token=t".into(),
        };
        let mark = s.notice_mark();
        say_unrevoked(&mut s, Err(vec![r(), r()]));
        let said = s.notices_since(mark);
        assert!(said.len() == 1 && said.iter().all(|n| n.error && n.text.starts_with("2 sign-in token(s) weren't revoked")), "{said:?}");
        let mark = s.notice_mark();
        say_unrevoked(&mut s, Ok(()));
        assert!(s.notices_since(mark).is_empty());
    }

    /// Static token sign-out reports local sign-out with `notRevoked`; OAuth sign-out starts
    /// remote revocation; mixed sign-out keeps both the OAuth revocation state and the unrevoked
    /// static token note. Signing out changes the account of the whole process, which cancels a save
    /// running beside it, so this runs in an instance of its own.
    #[test]
    fn sign_out_distinguishes_local_forget_from_portal_revocation() {
        if crate::tests::isolate_process_test("cmd::arcgis::tests::sign_out_distinguishes_local_forget_from_portal_revocation") {
            return;
        }
        let mut s = Session::new(crate::Project::default());
        let server = "https://signout-token-test.invalid/server/rest/services/A/MapServer";
        let root = arcgis_auth::add_token(server, "synthetic-signout-token").unwrap();
        let out = s.run("arcgis.signOut", &json!({"portal": root})).unwrap();
        assert_eq!(out["signedOut"], 1);
        assert_eq!(out["signOut"]["state"], "notRevoked");
        assert_eq!(out["signOut"]["notRevoked"], 1);
        assert!(out["signOut"]["note"].as_str().is_some_and(|n| n.contains("forgotten here")));

        let portal = "https://127.0.0.1:1/portal";
        let grant = || arcgis_auth::Grant {
            access_token: "synthetic-access".into(),
            refresh_token: Some("synthetic-refresh".into()),
            expires_at: i64::MAX,
            username: "ana".into(),
        };
        arcgis_auth::sign_in(portal, "client123", grant(), arcgis_auth::scopes_for(portal, None, &[]));
        let out = s.run("arcgis.signOut", &json!({"portal": portal})).unwrap();
        assert_eq!(out["signedOut"], 1);
        assert!(matches!(out["signOut"]["state"].as_str(), Some("revoking" | "failed")), "expected revoking or failed: {out}");

        // Mixed sign-out and pure static-token formatting: check deterministic JSON shapes without
        // polling process-wide status across parallel engine tests.
        let pure_static = revocation_json(Some((arcgis_auth::Revoked::NotRevoked, 2)));
        assert_eq!(pure_static["state"], "notRevoked");
        assert_eq!(pure_static["notRevoked"], 2);
        let mixed_revoking = revocation_json(Some((arcgis_auth::Revoked::Sending, 1)));
        assert_eq!(mixed_revoking["state"], "revoking");
        assert_eq!(mixed_revoking["notRevoked"], 1);
        assert!(mixed_revoking["note"].as_str().is_some_and(|n| n.contains("forgotten here")));
        let mixed_failed = revocation_json(Some((arcgis_auth::Revoked::Failed("portal offline".into()), 2)));
        assert_eq!(mixed_failed["state"], "failed");
        assert_eq!(mixed_failed["error"], "portal offline");
        assert_eq!(mixed_failed["notRevoked"], 2);
        assert!(mixed_failed["note"].as_str().is_some_and(|n| n.contains("forgotten here")));
        // What earlier sign-outs left unconfirmed, with those past the bound counted.
        use arcgis_auth::{RevocationFailure, RevocationFailures, Unconfirmed};
        assert_eq!(unconfirmed_json(&RevocationFailures::default()), None);
        let failures = vec![RevocationFailure { failed: 2, why: Unconfirmed::Status(503) }];
        let shown = unconfirmed_json(&RevocationFailures { failures: failures.clone(), left_out: 0 }).unwrap();
        assert_eq!(shown["failures"], json!([{"tokens": 2, "error": "the portal answered HTTP 503"}]));
        assert!(shown.get("earlierTokensLeftOut").is_none());
        assert_eq!(unconfirmed_json(&RevocationFailures { failures, left_out: 5 }).unwrap()["earlierTokensLeftOut"], 5);
        // Drain notices so other tests see a clean state.
        let _ = arcgis_auth::take_revocation_notices();
    }
}
