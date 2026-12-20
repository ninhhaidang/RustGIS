use super::*;

// The session and the sign-in's progress are shared by the process's tests: the tests that
// change them take turns.
#[cfg(not(target_arch = "wasm32"))]
fn one_at_a_time() -> std::sync::MutexGuard<'static, ()> {
    static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    TURN.lock().unwrap_or_else(|e| e.into_inner())
}

/// The sign-in page asks Google for the read-only Earth Engine scope alone, with the PKCE
/// challenge of the verifier and the loopback redirect; the exchange sends the verifier back.
#[test]
fn the_sign_in_page_asks_for_read_only_earth_engine_with_pkce() {
    // RFC 7636's example verifier and its challenge.
    let challenge = crate::arcgis_auth::pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk");
    let url = authorize_url("123-abc.apps.googleusercontent.com", &redirect_uri(PORT), &challenge, "st&te");
    assert_eq!(
        url,
        "https://accounts.google.com/o/oauth2/v2/auth?client_id=123-abc.apps.googleusercontent.com\
         &redirect_uri=http%3A%2F%2F127.0.0.1%3A7291%2F&response_type=code\
         &scope=https%3A%2F%2Fwww.googleapis.com%2Fauth%2Fearthengine.readonly&access_type=offline&prompt=consent\
         &code_challenge=E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM&code_challenge_method=S256&state=st%26te"
    );
    assert_eq!(redirect_uri(8123), "http://127.0.0.1:8123/");
    assert_eq!(
        exchange_body("id.apps.googleusercontent.com", None, "4/c d", "http://127.0.0.1:7291/", "v"),
        "grant_type=authorization_code&client_id=id.apps.googleusercontent.com&code=4%2Fc%20d\
         &redirect_uri=http%3A%2F%2F127.0.0.1%3A7291%2F&code_verifier=v"
    );
    assert_eq!(refresh_body("id", None, "1//r"), "grant_type=refresh_token&client_id=id&refresh_token=1%2F%2Fr");
    // A client secret goes only when given.
    assert_eq!(
        exchange_body("id", Some("GOCSPX-s_1"), "c", "http://127.0.0.1:7291/", "v"),
        "grant_type=authorization_code&client_id=id&client_secret=GOCSPX-s_1&code=c\
         &redirect_uri=http%3A%2F%2F127.0.0.1%3A7291%2F&code_verifier=v"
    );
    assert_eq!(
        refresh_body("id", Some("GOCSPX-s_1"), "r"),
        "grant_type=refresh_token&client_id=id&client_secret=GOCSPX-s_1&refresh_token=r"
    );
    assert!(valid_client_secret("GOCSPX-a_b9") && !valid_client_secret("") && !valid_client_secret("a b") && !valid_client_secret("a&b"));
}

#[test]
fn project_and_client_ids() {
    for good in ["my-ee-project", "ee-ana2026", "abcdef"] {
        assert!(valid_project(good), "{good}");
    }
    for bad in ["", "short", "My-Project", "my project", "my-project-", "1project", "projects/my-project", &"a".repeat(31)] {
        assert!(!valid_project(bad), "{bad}");
    }
    // Refused before anything listens, without the value: a secret pasted there is not repeated.
    #[cfg(not(target_arch = "wasm32"))]
    for (project, client) in [("GOCSPX-pasted_3368", "1-a.apps.googleusercontent.com"), ("my-ee-project", "GOCSPX-pasted_3368")] {
        let refused = start_sign_in(project, client, None, 0).unwrap_err();
        assert!(!refused.contains("pasted_3368"), "{refused}");
    }
    #[cfg(not(target_arch = "wasm32"))]
    assert_eq!(
        start_sign_in("GOCSPX-pasted_3368", "1-a.apps.googleusercontent.com", None, 0).unwrap_err(),
        "the project isn't a Google Cloud project ID"
    );
    assert!(valid_client_id("123456-abc0def.apps.googleusercontent.com"));
    for bad in
        ["", ".apps.googleusercontent.com", "123 456.apps.googleusercontent.com", "nD2lKYqFqsaddfuD", "a&b.apps.googleusercontent.com"]
    {
        assert!(!valid_client_id(bad), "{bad}");
    }
}

#[test]
fn token_answers() {
    let g = parse_grant(
        br#"{"access_token":"ya29.a0-b_c","expires_in":3599,"refresh_token":"1//0g-r","scope":"https://www.googleapis.com/auth/earthengine.readonly","token_type":"Bearer"}"#,
        100,
    )
    .unwrap();
    assert_eq!((g.access_token.as_str(), g.refresh_token.as_deref(), g.expires_at), ("ya29.a0-b_c", Some("1//0g-r"), 3699));
    // Google refuses with a string error, often with HTTP 400.
    assert_eq!(
        parse_grant(br#"{"error":"invalid_grant","error_description":"Bad Request"}"#, 0).unwrap_err(),
        "Google refused the sign-in: invalid_grant (Bad Request)"
    );
    assert_eq!(parse_grant(br#"{"error":"invalid_client"}"#, 0).unwrap_err(), "Google refused the sign-in: invalid_client");
    // The Earth Engine box left unticked on Google's page.
    assert_eq!(
        parse_grant(br#"{"access_token":"t","scope":"openid"}"#, 0).unwrap_err(),
        "Google didn't grant access to Earth Engine: sign in again and allow it on Google's page"
    );
    assert_eq!(parse_grant(b"<html>", 0).unwrap_err(), "Google's token answer isn't JSON");
    assert_eq!(parse_grant(br#"{"access_token":"bad token\r\nX: y"}"#, 0).unwrap_err(), "Google gave no access token");
    // The sign-in's answer must say it granted Earth Engine; a renewal's may leave `scope` out.
    assert_eq!(
        parse_sign_in_grant(br#"{"access_token":"t"}"#, 0).unwrap_err(),
        "Google didn't grant access to Earth Engine: sign in again and allow it on Google's page"
    );
    assert!(
        parse_sign_in_grant(br#"{"access_token":"t","scope":"openid https://www.googleapis.com/auth/earthengine.readonly"}"#, 0).is_ok()
    );
    assert!(parse_grant(br#"{"access_token":"t"}"#, 0).is_ok());
    // No lifetime: an hour.
    assert_eq!(parse_grant(br#"{"access_token":"t"}"#, 0).unwrap().expires_at, 3600);
    // Its Debug form hides the tokens.
    assert!(!format!("{g:?}").contains("ya29"));
}

/// The access token is renewed at Google's token endpoint before it expires; Google not reached
/// keeps the session, a refusal ends it, and a sign-out revokes the refresh token.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn the_session_renews_and_signs_out() {
    let _turn = one_at_a_time();
    let client = "42-x.apps.googleusercontent.com";
    let grant = |token: &str, expires_at: i64| Grant {
        access_token: token.into(),
        refresh_token: Some("1//refresh".into()),
        expires_at,
        username: String::new(),
    };
    sign_in("my-ee-project", client, None, grant("old", now_secs() + 10));
    assert_eq!(signed_in().map(|i| (i.project, i.renews, i.expired)), Some(("my-ee-project".to_string(), true, false)));
    assert!(holds_client(client) && !holds_client("43-y.apps.googleusercontent.com"));
    let mut asked = Vec::new();
    let fresh = authorization_fresh_using(|endpoint, body| {
        asked.push((endpoint.to_string(), body.to_string()));
        Ok(br#"{"access_token":"new","expires_in":3599,"scope":"https://www.googleapis.com/auth/earthengine.readonly","token_type":"Bearer"}"#.to_vec())
    });
    assert_eq!(fresh.as_deref(), Some("Bearer new"));
    assert_eq!(
        asked,
        vec![(
            "https://oauth2.googleapis.com/token".to_string(),
            "grant_type=refresh_token&client_id=42-x.apps.googleusercontent.com&refresh_token=1%2F%2Frefresh".to_string()
        )]
    );
    // Fresh: no request.
    assert_eq!(authorization_fresh_using(|_, _| panic!("a fresh token isn't renewed")).as_deref(), Some("Bearer new"));
    // Google not reached: kept, and not tried again at once. A client secret given goes along.
    sign_in("my-ee-project", client, Some("GOCSPX-s_1"), grant("old", now_secs() + 10));
    let mut sent = String::new();
    let unreached = authorization_fresh_using(|_, body| {
        sent = body.to_string();
        Err("Google answered HTTP 503".into())
    });
    assert_eq!(unreached.as_deref(), Some("Bearer old"));
    assert_eq!(
        sent,
        "grant_type=refresh_token&client_id=42-x.apps.googleusercontent.com&client_secret=GOCSPX-s_1&refresh_token=1%2F%2Frefresh"
    );
    assert!(renewal_due().is_none());
    // Refused: the session ends.
    sign_in("my-ee-project", client, None, grant("old", now_secs() + 10));
    let refused = authorization_fresh_using(|_, _| {
        Ok(br#"{"error":"invalid_grant","error_description":"Token has been expired or revoked."}"#.to_vec())
    });
    assert!(refused.is_none() && signed_in().is_none());
    // Expired, with nothing to renew it: said.
    sign_in("my-ee-project", client, None, Grant { refresh_token: None, ..grant("old", now_secs() - 1) });
    assert_eq!(signed_in().map(|i| (i.renews, i.expired)), Some((false, true)));
    assert!(authorization().is_none());
    // A sign-out forgets the session and revokes its refresh token.
    sign_in("my-ee-project", client, None, grant("old", now_secs() + 3600));
    let r = sign_out().unwrap();
    assert_eq!((r.endpoint.as_str(), r.body.as_str()), ("https://oauth2.googleapis.com/revoke", "token=1%2F%2Frefresh"));
    assert!(signed_in().is_none() && authorization().is_none() && sign_out().is_none());
    // A sign-in kept tells it at once; when its session ends (signed out, or its renewal
    // refused), its progress is idle again rather than signed in beside no session.
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let info = keep("my-ee-project", client, None, grant("kept", now_secs() + 3600), &cancel).unwrap();
    assert_eq!(progress(), Progress::Done(info));
    let _ = sign_out();
    assert_eq!(progress(), Progress::Idle);
    keep("my-ee-project", client, None, grant("kept", now_secs() + 10), &cancel).unwrap();
    assert!(authorization_fresh_using(|_, _| Ok(br#"{"error":"invalid_grant"}"#.to_vec())).is_none());
    assert_eq!(progress(), Progress::Idle);
    // Cancelled before it is kept: nothing is kept, and the grant comes back to be revoked.
    cancel.store(true, std::sync::atomic::Ordering::SeqCst);
    let back = keep("my-ee-project", client, None, grant("cancelled", now_secs() + 3600), &cancel).unwrap_err();
    assert_eq!(back.access_token, "cancelled");
    assert!(signed_in().is_none() && progress() == Progress::Idle);
}

/// A cancelled sign-in's outcome is its progress; a token it left valid at Google is said until
/// a sign-out of its client is confirmed revoked; a sign-out's revocation tells how it went at the
/// token endpoint.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn cancels_and_sign_outs_tell_how_they_ended() {
    let _turn = one_at_a_time();
    let (x, y, z) = ("42-x.apps.googleusercontent.com", "43-y.apps.googleusercontent.com", "44-z.apps.googleusercontent.com");
    let held = "the sign-in was cancelled; its token wasn't revoked at Google, as that could end the sign-in kept with the same client too";
    let started = {
        let mut f = flow();
        f.started += 1;
        f.started
    };
    tell(started, Err(held.into()));
    assert_eq!(progress(), Progress::Failed(held.to_string()));
    // A sign-out's revocation.
    let r = Revocation { endpoint: REVOKE.into(), body: "token=1%2F%2Fr".into() };
    revoke_with(z, &r, |url, body| {
        assert_eq!((url, body), ("https://oauth2.googleapis.com/revoke", "token=1%2F%2Fr"));
        Err("couldn't reach Google: offline".into())
    });
    let unrevoked = |why: &str| {
        Some(Revoked::Failed(format!(
            "the signed-out token wasn't revoked at Google ({why}): it stays valid there until its access is removed in your Google Account"
        )))
    };
    assert_eq!(revoked(), unrevoked("couldn't reach Google: offline"));
    revoke_with(z, &r, |_, _| Ok((400, br#"{"error":"invalid_token","error_description":"Token expired or revoked"}"#.to_vec())));
    assert_eq!(revoked(), unrevoked("Google refused it: invalid_token (Token expired or revoked)"));
    revoke_with(z, &r, |_, _| Ok((200, b"<html>".to_vec())));
    assert_eq!(revoked(), unrevoked("Google's answer isn't JSON"));
    for done in [&b""[..], b"{}"] {
        revoke_with(z, &r, |_, _| Ok((200, done.to_vec())));
        assert_eq!(revoked(), Some(Revoked::Done));
    }
    // A cancelled sign-in's revocation: what Google answered is its outcome, and a token left
    // valid is the warning.
    let unreached = "the sign-in was cancelled, but its token wasn't revoked at Google (couldn't reach Google: offline): it stays valid there until its access is removed in your Google Account";
    let grant = Grant { access_token: "a".into(), refresh_token: Some("1//r".into()), expires_at: 0, username: String::new() };
    let said = after_cancel(x, &grant, |url, body| {
        assert_eq!((url, body), ("https://oauth2.googleapis.com/revoke", "token=1%2F%2Fr"));
        Err("couldn't reach Google: offline".into())
    });
    assert_eq!((said.as_str(), warning().as_deref()), (unreached, Some(unreached)));
    assert_eq!(after_cancel(y, &grant, |_, _| Ok((200, Vec::new()))), "the sign-in was cancelled");
    assert_eq!(warning().as_deref(), Some(unreached));
    // Still said when a new sign-in starts...
    start_sign_in("my-ee-project", x, None, 0).unwrap();
    assert_eq!(warning().as_deref(), Some(unreached));
    cancel_sign_in();
    // (its thread, cancelled, tells nothing once a newer sign-in is counted)
    flow().started += 1;
    // ...and when a session with another client is kept.
    let cancel = std::sync::atomic::AtomicBool::new(false);
    keep("my-ee-project", y, None, grant.clone(), &cancel).unwrap();
    assert_eq!(warning().as_deref(), Some(unreached));
    // A token left valid beside the session with its client: said for that client too.
    assert_eq!(after_cancel(y, &grant, |_, _| panic!("a token beside its client's session isn't revoked")), held);
    assert_eq!(warning(), Some(format!("{unreached}; {held}")));
    let _ = sign_out();
    // Cleared by a confirmed sign-out of its client only.
    revoke_with(y, &r, |_, _| Ok((200, Vec::new())));
    assert_eq!(warning().as_deref(), Some(unreached));
    revoke_with(x, &r, |_, _| Err("couldn't reach Google: offline".into()));
    assert_eq!(warning().as_deref(), Some(unreached));
    // Only a 2xx answer confirms a revocation: an empty 400 doesn't.
    revoke_with(x, &r, |_, _| Ok((400, Vec::new())));
    assert_eq!(revoked(), unrevoked("Google answered HTTP 400"));
    assert_eq!(warning().as_deref(), Some(unreached));
    assert_eq!(
        after_cancel(x, &grant, |_, _| Ok((400, Vec::new()))).replace("Google answered HTTP 400", "couldn't reach Google: offline"),
        unreached
    );
    revoke_with(x, &r, |_, _| Ok((200, b"{}".to_vec())));
    assert_eq!(warning(), None);
    // A cancelled sign-in's revocation Google confirms clears what was said of its client too.
    after_cancel(x, &grant, |_, _| Err("couldn't reach Google: offline".into()));
    assert_eq!(warning().as_deref(), Some(unreached));
    assert_eq!(after_cancel(x, &grant, |_, _| Ok((200, Vec::new()))), "the sign-in was cancelled");
    assert_eq!(warning(), None);
}

/// A sign-in started over one still running cancels it: the earlier one can't keep its session
/// after a cancel that reaches only the newer one.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_sign_in_started_over_another_cancels_it() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let _turn = one_at_a_time();
    let (first, second) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    install("my-ee-project", first.clone());
    install("my-ee-project", second.clone());
    assert!(first.load(Ordering::SeqCst) && !second.load(Ordering::SeqCst));
    let grant = Grant { access_token: "a".into(), refresh_token: None, expires_at: i64::MAX, username: String::new() };
    assert!(keep("my-ee-project", "42-x.apps.googleusercontent.com", None, grant, &first).is_err());
    assert!(signed_in().is_none());
    cancel_sign_in();
    assert!(second.load(Ordering::SeqCst));
}
