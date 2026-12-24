use super::*;
use crate::arcgis_auth::Grant;
use crate::ee_auth::SignIn;

fn asset(id: &str) -> Image {
    Image::Asset(id.to_string())
}

fn now() -> i64 {
    web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).unwrap().as_secs() as i64
}

fn sign_in(token: &str, refresh: Option<&str>) {
    let grant =
        Grant { access_token: token.into(), refresh_token: refresh.map(str::to_string), expires_at: now() + 3600, username: String::new() };
    crate::ee_auth::sign_in("my-ee-project", "42-x.apps.googleusercontent.com", None, grant);
}

/// The map request loads the asset as an image and draws it with the bands, range and palette
/// given; with none, it names only the image and the tiles' format.
#[test]
fn the_map_request_loads_the_asset_and_draws_it() {
    let _turn = crate::ee_auth::turn();
    let look = Look { bands: vec!["elevation".into()], range: Some((0.0, 4000.0)), palette: vec!["0000ff".into(), "ff0000".into()] };
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&map_request(&asset("USGS/SRTMGL1_003"), &look)).unwrap(),
        serde_json::json!({
            "expression": {"result": "0", "values": {"0": {"functionInvocationValue": {
                "functionName": "Image.load", "arguments": {"id": {"constantValue": "USGS/SRTMGL1_003"}}}}}},
            "fileFormat": "PNG",
            "bandIds": ["elevation"],
            "visualizationOptions": {"ranges": [{"min": 0.0, "max": 4000.0}], "paletteColors": ["0000ff", "ff0000"]}
        })
    );
    let plain = map_request(&asset("projects/mapbiomas-public/assets/x_v1"), &Look::default());
    let plain: serde_json::Value = serde_json::from_str(&plain).unwrap();
    assert_eq!(plain.as_object().unwrap().keys().collect::<Vec<_>>(), ["expression", "fileFormat"]);
    assert_eq!(with_expression("{}", &serde_json::json!({})), r#"{"expression":{}}"#);
    assert_eq!(maps_url("my-ee-project"), "https://earthengine.googleapis.com/v1/projects/my-ee-project/maps?fields=name");
    assert_eq!(
        tiles_url("projects/my-ee-project/maps/abc-1"),
        "https://earthengine.googleapis.com/v1/projects/my-ee-project/maps/abc-1/tiles/{z}/{x}/{y}"
    );
}

/// Only a map of the project asked for is taken from the answer.
#[test]
fn the_answer_names_the_project_map() {
    assert_eq!(map_name(br#"{"name":"projects/p-1/maps/0a_B-9"}"#, "p-1").as_deref(), Ok("projects/p-1/maps/0a_B-9"));
    for bad in [&br#"{"name":"projects/other/maps/m"}"#[..], br#"{"name":"projects/p-1/maps/../x"}"#, br#"{}"#] {
        assert_eq!(map_name(bad, "p-1"), Err("Earth Engine's answer names no map".to_string()));
    }
    assert_eq!(map_name(b"<html>", "p-1"), Err("Earth Engine's answer isn't JSON".to_string()));
    assert_eq!(
        refusal(403, br#"{"error":{"code":403,"message":"Permission denied.","status":"PERMISSION_DENIED"}}"#),
        "Earth Engine answered HTTP 403: Permission denied."
    );
    assert_eq!(refusal(500, b"oops"), "Earth Engine answered HTTP 500");
}

#[test]
fn asset_ids_and_palette_colours() {
    for ok in ["USGS/SRTMGL1_003", "projects/mapbiomas-public/assets/colombia/collection1/x_v1", "a.b-c_d"] {
        assert!(valid_asset(ok), "{ok}");
    }
    for bad in ["", "a b", "/a", "a/", "a//b", "a/../b", "a?b", "a\tb"] {
        assert!(!valid_asset(bad), "{bad}");
    }
    assert_eq!(palette_colour("#FF0000").as_deref(), Some("ff0000"));
    assert_eq!(palette_colour("0f0").as_deref(), Some("0f0"));
    for bad in ["red", "#ff00", "ff00000", "", "#", "gg0000"] {
        assert_eq!(palette_colour(bad), None, "{bad}");
    }
}

/// The map is asked for in the session's project with its bearer token; refused (HTTP 401), the
/// token is renewed once and the request sent again; refused again, it is said.
#[test]
fn a_map_is_made_with_the_session_and_a_refusal_renews_once() {
    let _turn = crate::ee_auth::turn();
    let _ = crate::ee_auth::sign_out();
    let look = Look::default();
    let never = &mut |_: &str, _: &str| -> Result<Vec<u8>, String> { panic!("no renewal") };
    assert_eq!(SignIn::now(), None);

    sign_in("old", Some("1//r"));
    let mut sent = Vec::new();
    let made = create_map_using(
        &SignIn::now().unwrap(),
        &asset("A/b"),
        &look,
        &mut |url, auth, body| {
            sent.push((url.to_string(), auth.to_string(), body.to_string()));
            Ok(if sent.len() == 1 { (401, Vec::new()) } else { (200, br#"{"name":"projects/my-ee-project/maps/m1"}"#.to_vec()) })
        },
        &mut |_, _| Ok(br#"{"access_token":"new","expires_in":3599}"#.to_vec()),
    );
    assert_eq!(made.as_deref(), Ok("projects/my-ee-project/maps/m1"));
    let auths: Vec<_> = sent.iter().map(|(_, a, _)| a.as_str()).collect();
    assert_eq!(auths, ["Bearer old", "Bearer new"]);
    assert_eq!(sent[0].0, "https://earthengine.googleapis.com/v1/projects/my-ee-project/maps?fields=name");
    assert_eq!(sent[0].2, map_request(&asset("A/b"), &look));

    // Refused again after the renewal: said, with one renewal only.
    sign_in("old", Some("1//r"));
    let (mut posts, mut renewals) = (0, 0);
    let refused = create_map_using(
        &SignIn::now().unwrap(),
        &asset("A/b"),
        &look,
        &mut |_, _, _| {
            posts += 1;
            Ok((401, Vec::new()))
        },
        &mut |_, _| {
            renewals += 1;
            Ok(br#"{"access_token":"new","expires_in":3599}"#.to_vec())
        },
    );
    assert_eq!((refused, posts, renewals), (Err(REFUSED.to_string()), 2, 1));
    // The token a refusal renewed isn't renewed again when a tile is refused.
    assert!(!crate::ee_auth::refused(None));

    // Nothing to renew it with: said at once.
    sign_in("old", None);
    let mut posts = 0;
    let refused = create_map_using(
        &SignIn::now().unwrap(),
        &asset("A/b"),
        &look,
        &mut |_, _, _| {
            posts += 1;
            Ok((401, Vec::new()))
        },
        never,
    );
    assert_eq!((refused, posts), (Err(REFUSED.to_string()), 1));
    let _ = crate::ee_auth::sign_out();
}

/// Reads one request (head and body) from `stream`.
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
            if buf.len() >= end + 4 + length {
                return text;
            }
        }
        if n == 0 {
            return String::from_utf8_lossy(&buf).to_string();
        }
    }
}

/// Answers each connection with the next of `answers`, sending each request to the receiver.
pub(crate) fn serve(answers: Vec<Vec<u8>>) -> (String, std::sync::mpsc::Receiver<String>) {
    use std::io::Write;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (sent, received) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .spawn(move || {
            for answer in answers {
                let Ok((mut stream, _)) = listener.accept() else { return };
                let _ = sent.send(read_request(&mut stream));
                let _ = stream.write_all(&answer);
            }
        })
        .unwrap();
    (format!("http://{addr}"), received)
}

fn answer(status: &str, body: &[u8]) -> Vec<u8> {
    let mut a = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).into_bytes();
    a.extend_from_slice(body);
    a
}

/// A tile of the session project's map carries its bearer token, and no other address does; a
/// refused tile says what to do and has the token renewed with the next request.
#[test]
fn tiles_carry_the_token_and_a_refusal_is_said() {
    let _cache = crate::cache::turn();
    let _turn = crate::ee_auth::turn();
    let (base, asked) = serve(vec![
        answer("200 OK", b"png"),
        answer("200 OK", b"other"),
        answer("401 Unauthorized", b""),
        answer("401 Unauthorized", b""),
        answer("404 Not Found", b""),
    ]);
    set_test_api(Some(&base));
    sign_in("tile-token", Some("1//r"));
    let tile = format!("{base}/v1/projects/my-ee-project/maps/m1/tiles/3/1/2");
    let got = crate::cache::download_blocking(&tile);
    let first = asked.recv().unwrap();
    let other = crate::cache::download_blocking(&format!("{base}/v1/projects/someone-else/maps/m1/tiles/3/1/2"));
    let second = asked.recv().unwrap();
    let refused = crate::cache::download_blocking(&tile);
    let third = asked.recv().unwrap();
    let due = crate::ee_auth::renewal_due().is_some();
    // A saved layer reopened without a sign-in: refused, and said the same way.
    let _ = crate::ee_auth::sign_out();
    let unsigned = crate::cache::download_blocking(&tile);
    let fourth = asked.recv().unwrap();
    // A map Earth Engine no longer has: said, not taken as a routine missing tile.
    let gone = crate::cache::download_blocking(&tile);
    let _ = asked.recv().unwrap();
    set_test_api(None);
    assert_eq!(got.as_deref(), Ok(&b"png"[..]));
    assert!(first.to_ascii_lowercase().contains("authorization: bearer tile-token"), "{first}");
    assert_eq!(other.as_deref(), Ok(&b"other"[..]));
    assert!(!second.to_ascii_lowercase().contains("authorization"), "{second}");
    assert!(third.to_ascii_lowercase().contains("authorization: bearer tile-token"), "{third}");
    assert_eq!(refused, Err(TILE_REFUSED.to_string()));
    assert!(due, "a refused tile's token is renewed with the next request");
    assert!(!fourth.to_ascii_lowercase().contains("authorization"), "{fourth}");
    assert_eq!(unsigned, Err(TILE_REFUSED.to_string()));
    assert_eq!(gone, Err(MAP_GONE.to_string()));
    assert!(!crate::cache::routine_tile_failure(MAP_GONE) && !crate::cache::routine_tile_failure(TILE_REFUSED));
}

/// A computation that fails as its tiles are drawn says Earth Engine's reason, unless that repeats
/// the token the tile's request carried in any spelling, and keeps the wait the server asked for.
#[test]
fn a_tile_whose_computation_fails_says_why() {
    let _cache = crate::cache::turn();
    let _turn = crate::ee_auth::turn();
    let said = |m: &str| format!(r#"{{"error":{{"code":400,"message":"{m}"}}}}"#);
    let busy = said("Too many concurrent aggregations.");
    let busy =
        format!("HTTP/1.1 429 Too Many Requests\r\nRetry-After: 7\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{busy}", busy.len());
    let (base, asked) = serve(vec![
        answer("400 Bad Request", said("User memory limit exceeded.").as_bytes()),
        answer("400 Bad Request", said("Bearer tile-\\u0074oken is no good").as_bytes()),
        answer("400 Bad Request", said("tile%2Dtoken is no good").as_bytes()),
        answer("400 Bad Request", said("tile\\u00252Dtoken is no good").as_bytes()),
        busy.into_bytes(),
        answer("500 Internal Server Error", b"<html>tile-token</html>"),
    ]);
    set_test_api(Some(&base));
    sign_in("tile-token", None);
    let tile = format!("{base}/v1/projects/my-ee-project/maps/m1/tiles/3/1/2");
    let got: Vec<_> = (0..6).map(|_| crate::cache::download_blocking(&tile).unwrap_err()).collect();
    let _ = crate::ee_auth::sign_out();
    set_test_api(None);
    assert!(asked.recv().unwrap().to_ascii_lowercase().contains("authorization: bearer tile-token"));
    assert_eq!(
        got,
        [
            "Earth Engine answered HTTP 400: User memory limit exceeded.",
            "Earth Engine answered HTTP 400",
            "Earth Engine answered HTTP 400",
            "Earth Engine answered HTTP 400",
            "Earth Engine answered HTTP 429: Too many concurrent aggregations. (retry after 7 s)",
            "Earth Engine answered HTTP 500",
        ]
    );
}

/// A request past Earth Engine's limit, all it has counted and not the expression alone, isn't
/// sent; one at the limit is.
#[test]
fn a_request_past_the_limit_isnt_sent() {
    let _turn = crate::ee_auth::turn();
    let image = |padding: usize| {
        Image::from_expression(&serde_json::json!({"result": "0", "values": {"0": {"constantValue": "x".repeat(padding)}}})).unwrap()
    };
    let room = MAX_REQUEST - map_request(&image(0), &Look::default()).len();
    sign_in("t", None);
    let mut posts = 0;
    let mut made = |padding: usize| {
        let mut post = |_: &str, _: &str, body: &str| {
            posts += 1;
            assert_eq!(body.len(), MAX_REQUEST);
            Ok((200, br#"{"name":"projects/my-ee-project/maps/m"}"#.to_vec()))
        };
        create_map_using(&SignIn::now().unwrap(), &image(padding), &Look::default(), &mut post, &mut |_, _| panic!("no renewal"))
    };
    let (at, past) = (made(room), made(room + 1));
    let _ = crate::ee_auth::sign_out();
    assert_eq!(at.as_deref(), Ok("projects/my-ee-project/maps/m"));
    let said = "the request with the expression is 10000001 bytes of JSON, and Earth Engine takes at most 10000000: keep large geometries in an asset";
    assert_eq!(past, Err(said.to_string()));
    assert_eq!(posts, 1);
}

/// Only an exact map tile address of Earth Engine is one: the token goes nowhere else.
#[test]
fn only_exact_map_tile_addresses_are_earth_engine_tiles() {
    let tile = "https://earthengine.googleapis.com/v1/projects/my-ee-project/maps/a_B-9/tiles/3/1/2";
    assert_eq!(map_tile_project(tile), Some("my-ee-project"));
    for bad in [
        "https://earthengine.googleapis.com/v1/projects/my-ee-project2/maps/a/tiles/3/1/2x",
        "https://earthengine.googleapis.com/v1/projects/my-ee-project/mapsX/a/tiles/3/1/2",
        "https://earthengine.googleapis.com.evil/v1/projects/my-ee-project/maps/a/tiles/3/1/2",
        "https://earthengine.googleapis.com/v1/projects/my-ee-project/maps/%2e%2e/tiles/3/1/2",
        "https://earthengine.googleapis.com/v1/projects/my-ee-project/maps/a/b/tiles/3/1/2",
        "https://earthengine.googleapis.com/v1/projects/my-ee-project/maps/a/tiles/3/1/2/extra",
        "https://earthengine.googleapis.com/v1/projects/my-ee-project/maps/a/tiles/3/1/2?x=1",
        "https://earthengine.googleapis.com/v1/projects/My Project/maps/a/tiles/3/1/2",
        "https://example.com/v1/projects/my-ee-project/maps/a/tiles/3/1/2",
    ] {
        assert_eq!(map_tile_project(bad), None, "{bad}");
    }
    // Another project's map is a map, whose tiles get no token.
    let _turn = crate::ee_auth::turn();
    sign_in("t", None);
    let theirs = "https://earthengine.googleapis.com/v1/projects/my-ee-project2/maps/a/tiles/3/1/2";
    let (mine, other) = (authorization_for(tile), authorization_for(theirs));
    let _ = crate::ee_auth::sign_out();
    assert_eq!((mine.as_deref(), other), (Some("Bearer t"), None));
}

/// A refusal's renewal that can't reach Google keeps the token: tiles still carry it, and the
/// sign-in isn't said to have expired.
#[test]
fn a_forced_renewal_google_doesnt_answer_keeps_the_token() {
    let _turn = crate::ee_auth::turn();
    sign_in("kept", Some("1//r"));
    assert!(crate::ee_auth::refused(Some("Bearer kept")));
    let mut asked = 0;
    let fresh = crate::ee_auth::authorization_fresh_using(|_, _| {
        asked += 1;
        Err("couldn't reach Google".into())
    });
    let info = crate::ee_auth::signed_in().unwrap();
    let _ = crate::ee_auth::sign_out();
    assert_eq!((fresh.as_deref(), asked, info.expired), (Some("Bearer kept"), 1, false));
}

/// Cancelling during a 401 map request stops before renewing the token or sending a second POST.
#[test]
fn cancelled_during_map_request_skips_renewal_and_retry() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let _turn = crate::ee_auth::turn();
    sign_in("old", Some("1//r"));
    let cancel = Arc::new(AtomicBool::new(false));
    let _probe = rustgis_data::progress::also_stop_when(cancel.clone());
    let (mut posts, mut renewals) = (0, 0);
    let cancelled = create_map_using(
        &SignIn::now().unwrap(),
        &asset("A/b"),
        &Look::default(),
        &mut |_, _, _| {
            posts += 1;
            cancel.store(true, Ordering::Relaxed);
            Ok((401, Vec::new()))
        },
        &mut |_, _| {
            renewals += 1;
            Ok(br#"{"access_token":"new","expires_in":3599}"#.to_vec())
        },
    );
    let _ = crate::ee_auth::sign_out();
    assert!(cancelled.is_err(), "{cancelled:?}");
    assert_eq!((posts, renewals), (1, 0));
}

/// If a sign-in for another project replaces the session while a renewal is in flight, the new
/// project's token is never returned or sent for the old project's request.
#[test]
fn project_change_during_renewal_never_sends_new_token_to_old_project() {
    let _turn = crate::ee_auth::turn();
    // Another sign-in to the same project isn't the one a request was asked under either: it isn't
    // used, nor renewed for it.
    sign_in("first", None);
    let first = SignIn::now().unwrap();
    let unsent = &mut |_: &str, _: &str, _: &str| -> Result<(u16, Vec<u8>), String> { panic!("nothing is sent") };
    let due = Grant { access_token: "due".into(), refresh_token: Some("1//r".into()), expires_at: now() + 30, username: String::new() };
    crate::ee_auth::sign_in("my-ee-project", "42-x.apps.googleusercontent.com", None, due);
    let replaced = create_map_using(&first, &asset("A/b"), &Look::default(), unsent, &mut |_, _| panic!("no renewal"));
    assert_eq!(replaced, Err(SIGN_IN_CHANGED.to_string()));
    // Session for project A that is due for renewal.
    let expiring =
        Grant { access_token: "token-a".into(), refresh_token: Some("1//ra".into()), expires_at: now() + 30, username: String::new() };
    crate::ee_auth::sign_in("project-a", "42-x.apps.googleusercontent.com", None, expiring);
    let mut posts = 0;
    let err = create_map_using(
        &SignIn::now().unwrap(),
        &asset("A/b"),
        &Look::default(),
        &mut |_, _, _| {
            posts += 1;
            Ok((200, br#"{"name":"projects/project-a/maps/m1"}"#.to_vec()))
        },
        &mut |_, _| {
            // While project A's renewal runs, the user signs in to project B.
            let other = Grant {
                access_token: "token-b".into(),
                refresh_token: Some("1//rb".into()),
                expires_at: now() + 3600,
                username: String::new(),
            };
            crate::ee_auth::sign_in("project-b", "42-x.apps.googleusercontent.com", None, other);
            Ok(br#"{"access_token":"renewed-a","expires_in":3599}"#.to_vec())
        },
    );
    let still_b = crate::ee_auth::authorization_for("project-b");
    let not_a = crate::ee_auth::authorization_for("project-a");
    let _ = crate::ee_auth::sign_out();
    assert_eq!((err, posts, still_b.as_deref(), not_a), (Err(SIGN_IN_CHANGED.to_string()), 0, Some("Bearer token-b"), None));
}
