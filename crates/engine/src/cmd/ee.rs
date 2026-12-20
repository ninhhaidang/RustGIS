//! Signing in to Google Earth Engine (#3368) with the user's own OAuth client, as `arcgis.signIn`
//! signs in to an ArcGIS Enterprise portal. The session is kept in memory for the session only,
//! never in the project (see `rustgis_tiles::ee_auth`).

use rustgis_data::error::ErrorCode;
use serde_json::{Value, json};

use super::{ps, required_parameter};
use crate::render::rustgis_tiles::ee_auth;
use crate::{CmdResult, CommandSpec as C, Session};

/// Declares sign-in changes as reserved account operations, as the ArcGIS ones are.
pub fn commands() -> Vec<C> {
    use crate::policy::{Effect, Effects};
    let account = Effects::NONE.with(Effect::Network).with(Effect::Reserved);
    vec![
        C::new("ee.signIn", "Sign In to Earth Engine", "Command Search", sign_in).roles(&[]).effects(account).view().params(
            r#"{"project": "the ID of your Google Cloud project registered for Earth Engine (such as my-ee-project); Earth Engine requests name it", "clientId": "the client ID of a Desktop app OAuth client in that project (Google Cloud console › APIs & Services › Credentials), ending in .apps.googleusercontent.com; a Desktop client's loopback redirect needs no registration", "clientSecret"?: "that Desktop client's secret, as Google Cloud shows it beside the client ID: give it only if Google answers that the client secret is missing. Kept in memory for the session; never in the project, the history or the result", "port"?: "the callback server's port (7291)"} → Google's sign-in page to open in the browser, asking for read-only access to Earth Engine; the session is kept in memory when the browser comes back (ee.status tells), never in the project. Desktop and command line only"#,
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
    ]
}

/// The session kept (never its tokens), and the sign-in under way or how the last one ended.
pub fn status() -> Value {
    let session = ee_auth::signed_in().map(|i| {
        let mut v = json!({
            "project": i.project,
            "expires": crate::render::rustgis_tiles::earthdata::date_of(i.expires_at),
            "renews": i.renews,
            "expired": i.expired,
        });
        if i.expired {
            v["note"] = json!(EXPIRED);
        }
        v
    });
    let mut status = json!({"session": session, "signIn": progress(), "signOut": revocation()});
    if let w @ Value::String(_) = warning() {
        status["warning"] = w;
    }
    status
}

/// What `ee.status` says of a session whose access token has expired.
const EXPIRED: &str = "the access token has expired: sign in again (ee.signIn)";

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

fn sign_in(_s: &mut Session, p: &Value) -> CmdResult {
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
    let client_id = ps(p, "clientId").map(str::trim).filter(|v| !v.is_empty()).ok_or_else(|| {
        required_parameter(
            p,
            "clientId",
            "clientId is the client ID of a Desktop app OAuth client in your Google Cloud project (text, ending in .apps.googleusercontent.com)",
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

/// Cancels a sign-in under way first, so it can't keep a session after the sign-out, then forgets
/// the session and revokes it at Google off the window's thread; `ee.status` tells how that went.
fn sign_out(_s: &mut Session, _p: &Value) -> CmdResult {
    #[cfg(not(target_arch = "wasm32"))]
    ee_auth::cancel_sign_in();
    let revocation = ee_auth::sign_out_client();
    let signed_out = revocation.is_some();
    #[cfg(not(target_arch = "wasm32"))]
    if let Some((client_id, r)) = revocation {
        ee_auth::revoke(client_id, r);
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

    fn refusal(p: Value) -> String {
        Session::new(crate::Project::default()).run("ee.signIn", &p).unwrap_err()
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
        let client = "clientId is the client ID of a Desktop app OAuth client in your Google Cloud project (text, ending in .apps.googleusercontent.com)";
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
