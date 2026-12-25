use super::*;

// The session and the sign-in's progress are shared by the process's tests: the tests that
// change them take turns, with those of `ee_maps` ([`turn`]). A sign-in empties the cache, so
// they take its turn too, first as `ee_maps` does.
#[cfg(not(target_arch = "wasm32"))]
fn one_at_a_time() -> (crate::cache::Turn, std::sync::MutexGuard<'static, ()>) {
    (crate::cache::turn(), turn())
}

/// Reads `url` into the cache, as a tile read with the session kept would be.
#[cfg(not(target_arch = "wasm32"))]
fn cached(url: &str) {
    crate::cache::set_fetcher(|_, done| done(Ok(b"{}".to_vec())));
    let _ = crate::cache::get(url, crate::cache::Want::Json);
    assert!(crate::cache::peek(url).is_some(), "{url} wasn't read");
}

/// A sign-in forgets what was read before it, which may be another account's: in the browser
/// and with a key file. A renewal of the same sign-in keeps it.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_sign_in_forgets_what_was_read_and_a_renewal_keeps_it() {
    let _turn = one_at_a_time();
    let url = "https://ee-sign-in.test/tile.json";
    let grant = |expires_at| Grant { access_token: "a".into(), refresh_token: Some("1//r".into()), expires_at, username: String::new() };
    let client = "42-x.apps.googleusercontent.com";
    let cancel = std::sync::atomic::AtomicBool::new(false);
    cached(url);
    keep("my-ee-project", client, None, grant(now_secs() + 10), &cancel).unwrap();
    let after_browser = crate::cache::peek(url).is_some();
    cached(url);
    let fresh = authorization_fresh_using(|_, _| Ok(br#"{"access_token":"b","expires_in":3599}"#.to_vec()));
    let after_renewal = crate::cache::peek(url).is_some();
    sign_in_service("my-ee-project", std::path::Path::new("k.json"), SA.into(), grant(i64::MAX));
    let after_key = crate::cache::peek(url).is_some();
    let _ = sign_out();
    assert_eq!(fresh.as_deref(), Some("Bearer b"));
    assert!(!after_browser, "a browser sign-in kept what was read before it");
    assert!(after_renewal, "a renewal forgot what its own sign-in read");
    assert!(!after_key, "a key file's sign-in kept what was read before it");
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

/// An RSA key made for these tests (PKCS #8), once per run: no real key is ever used.
#[cfg(not(target_arch = "wasm32"))]
fn test_der() -> &'static [u8] {
    use aws_lc_rs::encoding::AsDer;
    static DER: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    DER.get_or_init(|| {
        let pair = aws_lc_rs::rsa::KeyPair::generate(aws_lc_rs::rsa::KeySize::Rsa2048).unwrap();
        AsDer::<aws_lc_rs::encoding::Pkcs8V1Der>::as_der(&pair).unwrap().as_ref().to_vec()
    })
}

/// The test key's base64, as a key file's PEM holds it.
#[cfg(not(target_arch = "wasm32"))]
fn test_b64() -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(test_der())
}

/// A service account key file's text, as Google Cloud gives them, with the test key and `token_uri`.
#[cfg(not(target_arch = "wasm32"))]
fn key_file(token_uri: &str) -> String {
    let b64 = test_b64();
    let lines: Vec<&str> = b64.as_bytes().chunks(64).map(|c| std::str::from_utf8(c).unwrap()).collect();
    let pem = format!("-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n", lines.join("\n"));
    serde_json::json!({
        "type": "service_account",
        "project_id": "my-ee-project",
        "private_key_id": "0123456789abcdef",
        "private_key": pem,
        "client_email": SA,
        "client_id": "1234567890",
        "token_uri": token_uri,
    })
    .to_string()
}

#[cfg(not(target_arch = "wasm32"))]
const SA: &str = "ee-reader@my-ee-project.iam.gserviceaccount.com";

/// Writes `text` as a key file of its own in the temporary folder.
#[cfg(not(target_arch = "wasm32"))]
fn written(name: &str, text: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("rustgis-ee-{}-{name}.json", std::process::id()));
    std::fs::write(&path, text).unwrap();
    path
}

/// The header and claims of a signed request, checked against the test key's public half.
#[cfg(not(target_arch = "wasm32"))]
fn verified(jwt: &str) -> (Value, Value) {
    use base64::Engine;
    let b64 = |t: &str| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(t).unwrap();
    let (signed, signature) = jwt.rsplit_once('.').unwrap();
    let (header, claims) = signed.split_once('.').unwrap();
    let pair = ring::signature::RsaKeyPair::from_pkcs8(test_der()).unwrap();
    let public = ring::signature::UnparsedPublicKey::new(&ring::signature::RSA_PKCS1_2048_8192_SHA256, pair.public().as_ref());
    public.verify(signed.as_bytes(), &b64(signature)).unwrap();
    (serde_json::from_slice(&b64(header)).unwrap(), serde_json::from_slice(&b64(claims)).unwrap())
}

/// A service account's request is a JWT signed with its key (RS256) asking for read-only Earth
/// Engine for an hour, addressed to Google's token endpoint.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_service_account_s_request_is_signed_for_read_only_earth_engine() {
    let key = service::parse_key(key_file(TOKEN).as_bytes(), "k.json").unwrap();
    assert_eq!(key.email, SA);
    let jwt = service::assertion(&key, 1_700_000_000).unwrap();
    let (header, claims) = verified(&jwt);
    assert_eq!(header, serde_json::json!({"alg": "RS256", "typ": "JWT"}));
    assert_eq!(claims, serde_json::json!({"iss": SA, "scope": SCOPE, "aud": TOKEN, "iat": 1_699_999_990, "exp": 1_700_003_590}));
    assert_eq!(service::token_body("a.b.c"), "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion=a.b.c");
}

/// A key file that isn't a service account's is refused with what is wrong, naming the file and
/// the field, never repeating what it holds.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_key_file_is_refused_with_what_is_wrong_never_its_text() {
    let good: Value = serde_json::from_str(&key_file(TOKEN)).unwrap();
    let with = |k: &str, v: Value| {
        let mut f = good.clone();
        f[k] = v;
        f.to_string()
    };
    let without = |k: &str| {
        let mut f = good.clone();
        f.as_object_mut().unwrap().remove(k);
        f.to_string()
    };
    let not = "k.json isn't a service account key: ";
    let other_host = format!("{not}its token_uri isn't Google's token endpoint (https://oauth2.googleapis.com/token)");
    let random = "-----BEGIN PRIVATE KEY-----\nAAECAwQFBgcICQ==\n-----END PRIVATE KEY-----";
    for (text, said) in [
        ("{\"type\": ".to_string(), format!("{not}it isn't JSON")),
        ("[1]".to_string(), format!("{not}it isn't a JSON object")),
        (with("type", "authorized_user".into()), format!("{not}its type isn't service_account")),
        (without("client_email"), format!("{not}it has no client_email")),
        (with("client_email", " ".into()), format!("{not}it has no client_email")),
        (with("client_email", "a b@x.example".into()), format!("{not}its client_email isn't an account's address")),
        (without("token_uri"), format!("{not}it has no token_uri")),
        (with("token_uri", "https://evil.example/token".into()), other_host.clone()),
        (with("token_uri", "https://oauth2.googleapis.com/token.evil.example".into()), other_host.clone()),
        (with("token_uri", "http://oauth2.googleapis.com/token".into()), other_host),
        (without("private_key"), format!("{not}it has no private_key")),
        (with("private_key", 7.into()), format!("{not}it has no private_key")),
        (with("private_key", "MIIEvQ".into()), format!("{not}its private_key isn't a PEM private key")),
        (
            with("private_key", "-----BEGIN PRIVATE KEY-----\n%%%\n-----END PRIVATE KEY-----".into()),
            format!("{not}its private_key isn't a PEM private key"),
        ),
        (with("private_key", random.into()), format!("{not}its private_key isn't an RSA key")),
    ] {
        let err = service::parse_key(text.as_bytes(), "k.json").err().unwrap();
        assert_eq!(err, said, "{text}");
        assert!(!err.contains("PRIVATE KEY") && !err.contains(&test_b64()[..40]) && !err.contains("AAECAwQF"), "{err}");
    }
}

/// A key whose token_uri isn't Google's sends nothing; one that can't be read says so with its path.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_key_for_another_token_endpoint_sends_nothing() {
    let path = written("elsewhere", &key_file("https://token.evil.example/token"));
    let sent = std::cell::Cell::new(false);
    let got = service::grant_using(&path, |_, _| {
        sent.set(true);
        Ok(b"{\"access_token\": \"t\"}".to_vec())
    });
    std::fs::remove_file(&path).unwrap();
    let err = got.err().unwrap();
    assert!(!sent.get());
    assert_eq!(
        err,
        format!(
            "{} isn't a service account key: its token_uri isn't Google's token endpoint (https://oauth2.googleapis.com/token)",
            path.display()
        )
    );
    let missing = std::env::temp_dir().join("rustgis-ee-no-such-key.json");
    let err = service::grant_using(&missing, |_, _| panic!("nothing is sent")).err().unwrap();
    assert!(err.starts_with(&format!("couldn't read the service account key {}: ", missing.display())), "{err}");
}

/// A service account's sign-in trades its signed request for a token, renews the same way when
/// Earth Engine refuses the token (the key read again), says whose it is, and is forgotten by a
/// sign-out, which revokes nothing.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_service_account_s_sign_in_renews_with_its_key_and_a_sign_out_forgets_it() {
    let _turn = one_at_a_time();
    let _ = sign_out();
    let path = written("renews", &key_file(TOKEN));
    let asked = std::cell::RefCell::new(Vec::new());
    let answer = |token: &str| format!("{{\"access_token\": \"{token}\", \"expires_in\": 3599, \"token_type\": \"Bearer\"}}").into_bytes();
    let (email, grant) = service::grant_using(&path, |url, body| {
        asked.borrow_mut().push((url.to_string(), body.to_string()));
        Ok(answer("sa-1"))
    })
    .unwrap();
    let info = sign_in_service("my-ee-project", &path, email, grant);
    assert_eq!((info.account.as_deref(), info.renews, info.expired), (Some(SA), true, false));
    assert_eq!(authorization().as_deref(), Some("Bearer sa-1"));
    assert!(refused(Some("Bearer sa-1")));
    let fresh = authorization_fresh_using(|url, body| {
        asked.borrow_mut().push((url.to_string(), body.to_string()));
        Ok(answer("sa-2"))
    });
    let kept = signed_in();
    let out = sign_out_client();
    std::fs::remove_file(&path).unwrap();
    assert_eq!(fresh.as_deref(), Some("Bearer sa-2"));
    assert_eq!(kept.and_then(|i| i.account).as_deref(), Some(SA));
    assert!(matches!(&out, Some((client, None)) if client.is_empty()));
    assert_eq!((signed_in(), authorization()), (None, None));
    let asked = asked.into_inner();
    assert_eq!(asked.len(), 2);
    for (url, body) in asked {
        assert_eq!(url, TOKEN);
        let jwt = body.strip_prefix("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion=").unwrap();
        assert_eq!(verified(jwt).1["iss"], SA);
    }
}

/// A key file that holds another account's key by the time of a renewal renews nothing: the token
/// kept stays until it expires, and no request is sent.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_renewal_with_another_account_s_key_sends_nothing() {
    let _turn = one_at_a_time();
    let _ = sign_out();
    let path = written("swapped", &key_file(TOKEN));
    let soon = now_secs() + 30;
    let grant = Grant { access_token: "sa-1".into(), refresh_token: None, expires_at: soon, username: String::new() };
    sign_in_service("my-ee-project", &path, SA.into(), grant);
    let mut other: Value = serde_json::from_str(&key_file(TOKEN)).unwrap();
    other["client_email"] = "someone-else@my-ee-project.iam.gserviceaccount.com".into();
    std::fs::write(&path, other.to_string()).unwrap();
    let sent = std::cell::Cell::new(false);
    let fresh = authorization_fresh_using(|_, _| {
        sent.set(true);
        Err("not sent".into())
    });
    let error = signed_in().and_then(|i| i.renewal_error);
    let _ = sign_out();
    std::fs::remove_file(&path).unwrap();
    assert!(!sent.get());
    assert_eq!(fresh.as_deref(), Some("Bearer sa-1"));
    let said = format!("{} now holds another service account's key: sign in again (ee.signIn)", path.display());
    assert_eq!(error, Some(said));
}

/// A service account's sign-in after a browser sign-in's sign-out no longer shows that sign-out's
/// revocation; its own sign-out says its token wasn't revoked.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_service_account_s_sign_out_says_its_own_outcome() {
    let _turn = one_at_a_time();
    let _ = sign_out();
    let r = Revocation { endpoint: REVOKE.into(), body: "token=t".into() };
    revoke_with("42-x.apps.googleusercontent.com", &r, |_, _| Ok((200, Vec::new())));
    assert_eq!(revoked(), Some(Revoked::Done));
    let grant = Grant { access_token: "sa-1".into(), refresh_token: None, expires_at: i64::MAX, username: String::new() };
    sign_in_service("my-ee-project", std::path::Path::new("k.json"), SA.into(), grant);
    let while_signed_in = revoked();
    let out = sign_out_client();
    not_revoked();
    assert_eq!(while_signed_in, None);
    assert!(matches!(&out, Some((_, None))));
    assert_eq!(revoked(), Some(Revoked::NotRevoked));
}

/// A service account's sign-in expiring within the renewal margin, its key file at `path`.
#[cfg(not(target_arch = "wasm32"))]
fn expiring(path: &std::path::Path, token: &str) {
    let grant = Grant { access_token: token.into(), refresh_token: None, expires_at: now_secs() + 30, username: String::new() };
    sign_in_service("my-ee-project", path, SA.into(), grant);
}

/// A renewal made for one sign-in never lands in a later one, even with the same key file and
/// account: the later sign-in keeps its own token.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_renewal_for_an_earlier_sign_in_doesn_t_land_in_a_later_one() {
    let _turn = one_at_a_time();
    let _ = sign_out();
    let path = std::path::Path::new("k.json");
    expiring(path, "x-1");
    let r = renewal_due().unwrap();
    expiring(path, "y-1");
    renewal_done(&r, Ok(br#"{"access_token": "x-2", "expires_in": 3599}"#));
    let auth = authorization();
    let _ = sign_out();
    assert_eq!(auth.as_deref(), Some("Bearer y-1"));
}

/// A revocation still under way for an earlier sign-out doesn't replace what a later service
/// account's sign-out said.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_late_revocation_doesn_t_replace_a_later_sign_out_s_outcome() {
    let _turn = one_at_a_time();
    let _ = sign_out();
    let earlier = {
        let mut f = flow();
        f.revoked = Some(Revoked::Sending);
        f.revocations += 1;
        f.revocations
    };
    expiring(std::path::Path::new("k.json"), "sa-1");
    let _ = sign_out_client();
    not_revoked();
    let r = Revocation { endpoint: REVOKE.into(), body: "token=t".into() };
    revoke_as(earlier, "42-x.apps.googleusercontent.com", &r, |_, _| Ok((200, Vec::new())));
    assert_eq!(revoked(), Some(Revoked::NotRevoked));
}

/// Google refusing a service account's renewal keeps its session until the token expires, saying
/// why, so a fixed key or access can renew it; a test's Earth Engine gets the renewal.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_refused_service_renewal_keeps_the_session_and_says_why() {
    let _turn = one_at_a_time();
    let _ = sign_out();
    let path = written("refused", &key_file(TOKEN));
    crate::ee_maps::set_test_api(Some("http://127.0.0.1:9"));
    expiring(&path, "sa-1");
    let endpoint = renewal_due().map(|r| r.endpoint);
    crate::ee_maps::set_test_api(None);
    let fresh =
        authorization_fresh_using(|_, _| Ok(br#"{"error": "invalid_grant", "error_description": "Invalid JWT Signature."}"#.to_vec()));
    let kept = signed_in();
    let _ = sign_out();
    std::fs::remove_file(&path).unwrap();
    assert_eq!(endpoint.as_deref(), Some("http://127.0.0.1:9/token"));
    assert_eq!(fresh.as_deref(), Some("Bearer sa-1"));
    let said = "Google refused the sign-in: invalid_grant (Invalid JWT Signature.)";
    assert_eq!(kept.and_then(|i| i.renewal_error).as_deref(), Some(said));
}

/// A key path that isn't a regular file (a folder, a pipe that would block) is refused before
/// it is opened.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_key_path_that_isn_t_a_regular_file_is_refused() {
    let not = |p: &std::path::Path| format!("{} isn't a service account key: it isn't a regular file", p.display());
    let folder = std::env::temp_dir();
    assert_eq!(service::grant_using(&folder, |_, _| panic!("nothing is sent")).err(), Some(not(&folder)));
    #[cfg(unix)]
    {
        let pipe = std::env::temp_dir().join(format!("rustgis-ee-{}-pipe", std::process::id()));
        let _ = std::fs::remove_file(&pipe);
        assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
        let got = service::grant_using(&pipe, |_, _| panic!("nothing is sent")).err();
        std::fs::remove_file(&pipe).unwrap();
        assert_eq!(got, Some(not(&pipe)));
    }
}
