//! The browser adapters' owned handoff, preparation and synchronous final-send boundary.
//! No synchronous diagnostic or request context is held while a future is suspended.

use rustgis_ui_egui::rustgis_engine::{data::diagnostics::Capture, render::rustgis_tiles::cache};
use std::future::Future;

/// Captures context at adapter invocation, before `spawn_local` can defer its first poll.
/// Completion re-enters it only synchronously, so callbacks can start follow-on requests.
pub(crate) fn handoff<T, F: Future<Output = Result<T, String>>>(
    work: impl FnOnce(Capture, Option<cache::Still>) -> F,
    done: impl FnOnce(Result<T, String>),
) -> impl Future<Output = ()> {
    let capture = Capture::current();
    let still = cache::current_still();
    async move {
        let result = match cache::check_still(&still) {
            Ok(()) => work(capture.clone(), still.clone()).await,
            Err(e) => Err(e),
        };
        let _diagnostics = capture.enter();
        cache::with_optional_still(still, || done(result));
    }
}

/// The actual adapters prepare lazily, including renewal awaits, then invoke their real fetch
/// synchronously after the final check. The sender must initiate I/O without another handoff.
pub(crate) async fn prepare_and_send<T, R, F: Future<Output = Result<T, String>>>(
    still: &Option<cache::Still>,
    prepare: impl FnOnce() -> F,
    send: impl FnOnce(T) -> R,
) -> Result<R, String> {
    cache::check_still(still)?;
    let prepared = prepare().await?;
    cache::check_still(still)?;
    Ok(send(prepared))
}

/// What `take` finds, looking again after each `wait` while there is `time_left`, and once more after
/// the last: it may have landed during it. `None` when it never does. The time is asked for, not
/// counted in waits: a browser makes the timers of a hidden tab wait far longer than asked.
pub(crate) async fn landed_within<T, F: Future<Output = Result<(), String>>>(
    take: impl Fn() -> Option<T>,
    time_left: impl Fn() -> bool,
    wait: impl Fn() -> F,
) -> Result<Option<T>, String> {
    while time_left() {
        if let Some(landed) = take() {
            return Ok(Some(landed));
        }
        wait().await?;
    }
    Ok(take())
}

/// Formats a fetch failure without exposing the authenticated request's credentials. The
/// address is sanitized on its own first, so a secret query doesn't take the reason with it.
pub(crate) fn fetch_error(url: &str, error: String, authenticated: bool) -> String {
    // The engine's form keeps a leading code first (a browser timer's, #4972) before the address.
    use rustgis_ui_egui::rustgis_engine::{render::rustgis_tiles::logins, sources::message_with_address};
    if authenticated && cache::http_status(&error).is_none() { logins::scrub_error(&message_with_address(url, &error)) } else { error }
}

/// Whether an explicitly anonymous public OSM tile GET may send only the app's origin as its
/// referrer. The caller passes the browser-normalized request URL and keeps the existing
/// no-referrer/cookie guard for every other credential state.
pub(crate) fn public_osm_tile_origin(url: &str, anonymous: bool, protected: bool) -> bool {
    if !anonymous || protected {
        return false;
    }
    let Some(path) = url.strip_prefix("https://tile.openstreetmap.org/") else {
        return false;
    };
    let mut parts = path.split('/');
    let Some(zoom) = parts.next() else { return false };
    let Some(x) = parts.next() else { return false };
    let Some(y) = parts.next().and_then(|y| y.strip_suffix(".png")) else { return false };
    parts.next().is_none() && [zoom, x, y].iter().all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

/// Checks the browser's normalized destination under the caller's inherited ceiling.
/// Normalization may reveal a local host; its original spelling cannot narrow an explicit
/// local choice or widen a public document's permission. The normalizer performs no I/O.
pub(crate) fn destination(
    url: &str,
    ceiling: rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::address::Reach,
    normalize: impl FnOnce(&str) -> Result<String, String>,
) -> Result<String, String> {
    let normalized = normalize(url)?;
    rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::address::check_reach(&normalized, ceiling)?;
    Ok(normalized)
}

/// Returns the Copernicus Data Space authorization header only when the request is neither
/// bare (signed S3 or explicitly anonymous) nor already carrying a service login.
pub(crate) fn copernicus_authorization(bare: bool, has_login: bool, url: &str) -> Option<String> {
    if bare || has_login { None } else { rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::copernicus::authorization(url) }
}

/// Returns the Earthdata Login token's header for an Earthdata data host, under the same rules
/// as Copernicus's: none for a bare request (signed S3, explicitly anonymous, a plugin's
/// `host.fetch`) or one already carrying a service login (#3884).
pub(crate) fn earthdata_authorization(bare: bool, has_login: bool, url: &str) -> Option<String> {
    if bare || has_login { None } else { rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::earthdata::authorization(url) }
}

/// What a browser's refusal of `url` says when it is a NASA file server that refuses every web
/// page, in the interface's language: where to read the file instead (#3884).
pub(crate) fn page_refused(url: &str) -> Option<String> {
    let host = rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::earthdata::refusing_pages(url)?;
    Some(rustgis_ui_egui::i18n::fmt(
        "NASA's data server {host} doesn't accept requests from web pages: read these files in the desktop app or the command line",
        &[("host", &host)],
    ))
}

/// A request's redirect mode from the credentials it carries: the Earthdata token's own
/// (`earthdata`), any other (`others`), and its address. Only Harmony, the one Earthdata host that
/// answers web pages, has its redirect followed ([`redirects`]); a request with the token to any
/// other host refuses redirects as any credential does. A followed redirect's hops are made by the
/// browser without the token (Fetch drops `Authorization` on a hop to another origin), and only
/// the address it lands on is checked (#3884).
pub(crate) fn redirects_for(earthdata: bool, others: bool, url: &str) -> Redirects {
    let pages = rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::earthdata::answers_pages(url);
    redirects(earthdata || others, earthdata && !others && pages)
}

/// Whether a `status` answer from `answered` is Earthdata Login asking for the token, or refusing
/// it: a 401 from an Earthdata data host to a request the token goes with (`carries`: neither bare
/// nor carrying a connection's login), with a token kept or not. A bare request (a plugin's
/// `host.fetch`) or one with a login never takes the token here, so its 401 stays the server's.
/// The desktop differs: it blames the token for a 401 to any request that isn't anonymous
/// (`!prepared.anonymous` in `cache.rs`), one with a login (it sends the token alongside) or
/// signed for S3 included; the web app sends the token with neither (#3884).
pub(crate) fn earthdata_refused(status: u16, carries: bool, answered: &str) -> bool {
    status == 401 && carries && rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::earthdata::is_data_host(answered)
}

/// Why a ranged answer isn't read as the range asked for, as on the desktop: a `206` whose
/// `Content-Range` names other octets than the range (#4126) or the last bytes (#4590) asked for
/// ([`cache::other_part`]).
/// Cross-origin, the page reads that header only when the server's CORS rules expose it; unread,
/// the answer is taken as it was before.
pub(crate) fn other_octets_refused(
    url: &str,
    range: Option<(u64, u64)>,
    tail: Option<u64>,
    status: u16,
    content_range: Option<&str>,
) -> Option<String> {
    use rustgis_ui_egui::rustgis_engine::data::diagnostics::message_with_address;
    let why = cache::other_part(range, tail, content_range).filter(|_| status == 206)?;
    Some(message_with_address(url, &why))
}

/// How a request treats a redirect, given whether it carries credentials and whether the Earthdata
/// token is the only one it carries.
/// - Anonymous: `manual`. Fetch hides the redirect's `Location`, so the opaque answer is refused
///   rather than followed unchecked.
/// - The Earthdata token alone, to Harmony ([`redirects_for`]): `follow` (#3884). Harmony answers a synchronous request with a
///   `303` to its result, a presigned address on another host. Fetch drops `Authorization` on a
///   hop to another origin, the request sends no cookies or referrer, and the final address is
///   checked against the request's reach before its bytes are used.
/// - Any other credential (a login, a signature, an ArcGIS or Copernicus token): `error`, so it
///   never leaves its server.
fn redirects(authenticated: bool, earthdata_only: bool) -> Redirects {
    match (authenticated, earthdata_only) {
        (_, true) => Redirects::Follow,
        (true, false) => Redirects::Refuse,
        (false, false) => Redirects::Manual,
    }
}

/// A request's redirect mode ([`redirects`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Redirects {
    Manual,
    Follow,
    Refuse,
}

/// Formats a disallowed AI provider URL error with any address credentials redacted.
pub(crate) fn disallowed_assistant_url_error(url: &str) -> String {
    rustgis_ui_egui::rustgis_engine::data::diagnostics::message_with_address(
        url,
        "only HTTPS addresses, or plain HTTP on this computer or network, are allowed",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::{Cell, RefCell},
        pin::Pin,
        rc::Rc,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering::SeqCst},
        },
        task::{Context, Poll, Waker},
    };

    /// The canonical public OSM tile request may send only the page origin, with cookies omitted.
    #[test]
    fn official_osm_tiles_get_only_the_page_origin() {
        let official = "https://tile.openstreetmap.org/2/1/1.png";
        assert!(public_osm_tile_origin(official, true, false));
        for url in [
            "http://tile.openstreetmap.org/2/1/1.png",
            "https://a.tile.openstreetmap.org/2/1/1.png",
            "https://tile.openstreetmap.org.evil.invalid/2/1/1.png",
            "https://user@tile.openstreetmap.org/2/1/1.png",
            "https://tile.openstreetmap.org:444/2/1/1.png",
            "https://tile.openstreetmap.org/2/1/1.png?token=secret",
            "https://tile.openstreetmap.org/2/1/1.png#fragment",
            "https://tile.openstreetmap.org/policy",
        ] {
            assert!(!public_osm_tile_origin(url, true, false), "{url}");
        }
        assert!(!public_osm_tile_origin(official, false, false), "non-anonymous requests keep their existing policy");
        assert!(!public_osm_tile_origin(official, true, true), "signed or authenticated requests never use the OSM exception");
        assert_eq!(redirects_for(false, false, official), Redirects::Manual, "tile redirects remain hidden and unfollowed");
    }

    /// The browser parser's output is checked at the same preparation boundary used by GET,
    /// HEAD and POST: an explicit local choice survives normalization, but public input does not.
    #[test]
    fn normalized_destinations_keep_the_request_ceiling() {
        use rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::address::Reach;
        for ceiling in [Reach::Local, Reach::Public] {
            for (spelling, normalized, permitted) in [
                ("http://local%68ost:3000/style.json", "http://localhost:3000/style.json", ceiling == Reach::Local),
                ("http://%31%36%39.254.169.254/tile", "http://169.254.169.254/tile", false),
                ("https://public.example/tile", "https://public.example/tile", true),
            ] {
                let result = destination(spelling, ceiling, |_| Ok(normalized.into()));
                assert_eq!(result.is_ok(), permitted, "{spelling} under {ceiling:?}");
                if permitted {
                    assert_eq!(result.unwrap(), normalized);
                }
            }
        }
    }

    /// Status-only authenticated failures retain their machine-readable routine gap/backoff signal.
    #[test]
    fn authenticated_fetch_errors_preserve_http_statuses() {
        for authenticated in [false, true] {
            for error in ["HTTP 404", "HTTP 410", "HTTP 429 (retry after 30 s)"] {
                assert_eq!(fetch_error("https://status.example/tile", error.into(), authenticated), error);
            }
        }
        let error = fetch_error("https://status.example/tile?token=synthetic", "couldn't reach it".into(), true);
        assert!(!error.contains("synthetic"));
        assert!(cache::http_status(&error).is_none());
    }

    /// A browser timer's leading timeout code survives both `fetch_error` and `Failure::new` even
    /// when an active login credential overlaps the code text (such as `network`), while the
    /// credential in the address and reason is still redacted.
    #[test]
    fn authenticated_timeout_code_survives_overlapping_credential_scrub() {
        use rustgis_ui_egui::rustgis_engine::{
            data::error::ErrorCode,
            render::rustgis_tiles::{
                failure::Failure,
                logins::{self, Method},
            },
        };
        let url = "https://network.example/network/tile?token=secret";
        let binding =
            logins::activate("https://network.example", "9150099/overlap", Method::Header("X-Key".into()), "network", false).unwrap();
        struct Deactivate(String);
        impl Drop for Deactivate {
            fn drop(&mut self) {
                let _ = logins::deactivate(&self.0);
            }
        }
        let _guard = Deactivate(binding);
        let raw = ErrorCode::NetworkTimeout.message("nothing came in 30 seconds (network stalled)");
        let formatted = fetch_error(url, raw, true);
        let failure = Failure::new(url, formatted.clone());
        drop(_guard);

        assert_eq!(ErrorCode::from_message(&formatted), Some(ErrorCode::NetworkTimeout), "{formatted}");
        assert_eq!(ErrorCode::from_message(&failure.message), Some(ErrorCode::NetworkTimeout), "{}", failure.message);
        assert_eq!(ErrorCode::from_message(&failure.coded_message()), Some(ErrorCode::NetworkTimeout), "{}", failure.coded_message());
        for text in [&formatted, &failure.message] {
            let parsed = rustgis_data::error::Fail::from_legacy(text.as_str());
            let detail = parsed.body();
            assert!(!detail.contains("network"), "credential leaked in {text}");
            assert!(!detail.contains("secret"), "query secret leaked in {text}");
            assert!(detail.contains("[redacted]"), "credential not redacted in {text}");
        }
    }

    #[test]
    fn copernicus_authorization_omits_bare_and_login_requests() {
        use rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::copernicus;
        copernicus::logout();
        let sent = copernicus::sending();
        let body = br#"{"access_token":"synthetic-web-tok","expires_in":1800,"refresh_token":"ref"}"#;
        copernicus::login_answer(&sent, "user@example.invalid", 200, body).unwrap();
        let data = "https://download.dataspace.copernicus.eu/odata/v1/Products(abc)/$value";
        assert_eq!(copernicus_authorization(false, false, data).as_deref(), Some("Bearer synthetic-web-tok"));
        assert_eq!(copernicus_authorization(true, false, data), None);
        assert_eq!(copernicus_authorization(false, true, data), None);
        copernicus::logout();
    }

    /// The Earthdata token goes to its data hosts, not with another login, nor on a bare request,
    /// and only a request whose one credential it is follows a redirect (#3884).
    #[test]
    fn earthdata_authorization_goes_to_data_hosts_and_follows_redirects_alone() {
        use rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::earthdata;
        let _ = earthdata::logout();
        earthdata::set_token(Some("synthetic-earthdata-web")).unwrap();
        let harmony = "https://harmony.earthdata.nasa.gov/C1-ASF/ogc-api-coverages/1.0.0/collections/v/coverage/rangeset";
        let daac = "https://data.lpdaac.earthdatacloud.nasa.gov/lp-prod-protected/a.tif";
        for url in [harmony, daac] {
            assert_eq!(earthdata_authorization(false, false, url).as_deref(), Some("Bearer synthetic-earthdata-web"), "{url}");
            assert_eq!(earthdata_authorization(true, false, url), None, "a bare request: {url}");
            assert_eq!(earthdata_authorization(false, true, url), None, "with a login: {url}");
        }
        for url in [
            "https://urs.earthdata.nasa.gov/oauth/authorize",
            "https://cmr.earthdata.nasa.gov/search/granules.json",
            "https://example.org/a.tif",
            "http://harmony.earthdata.nasa.gov/x",
        ] {
            assert_eq!(earthdata_authorization(false, false, url), None, "{url}");
        }
        let _ = earthdata::logout();
        assert_eq!(earthdata_authorization(false, false, harmony), None, "no token kept");
        assert_eq!(redirects(true, true), Redirects::Follow);
        assert_eq!(redirects(true, false), Redirects::Refuse);
        assert_eq!(redirects(false, false), Redirects::Manual);
    }

    /// A DAAC file server's refusal says which server, and where to read the file (#3884).
    #[test]
    fn a_daac_refusal_names_its_server_and_harmony_gives_none() {
        assert_eq!(
            page_refused("https://data.ornldaac.earthdata.nasa.gov/protected/gedi/a.h5").as_deref(),
            Some(
                "NASA's data server data.ornldaac.earthdata.nasa.gov doesn't accept requests from web pages: read these files in the desktop app or the command line"
            )
        );
        assert_eq!(page_refused("https://harmony.earthdata.nasa.gov/C1-ASF/ogc-api-coverages/1.0.0/x"), None);
        assert_eq!(page_refused("https://example.org/a.tif"), None);
    }

    /// The redirect mode of a request by what it carries and where it goes (#3884).
    #[test]
    fn only_harmony_with_the_token_alone_has_its_redirect_followed() {
        let harmony = "https://harmony.earthdata.nasa.gov/C1-ASF/ogc-api-coverages/1.0.0/collections/v/coverage/rangeset";
        let daac = "https://data.lpdaac.earthdatacloud.nasa.gov/lp-prod-protected/a.tif";
        let other = "https://data.ornldaac.earthdata.nasa.gov/protected/a.h5";
        assert_eq!(redirects_for(true, false, harmony), Redirects::Follow);
        // Another data host with the token: refused, never followed unchecked.
        assert_eq!(redirects_for(true, false, daac), Redirects::Refuse);
        assert_eq!(redirects_for(true, false, other), Redirects::Refuse);
        // Any other credential, with the token or alone, at Harmony or elsewhere.
        assert_eq!(redirects_for(true, true, harmony), Redirects::Refuse);
        assert_eq!(redirects_for(false, true, harmony), Redirects::Refuse);
        assert_eq!(redirects_for(false, true, daac), Redirects::Refuse);
        // No credential (a bare request, or no token kept): manual, as before.
        assert_eq!(redirects_for(false, false, harmony), Redirects::Manual);
        assert_eq!(redirects_for(false, false, "https://example.org/a.tif"), Redirects::Manual);
    }

    /// A 401 speaks of the token only for a request the token goes with (#3884).
    #[test]
    fn a_401_speaks_of_the_token_only_where_it_goes() {
        let harmony = "https://harmony.earthdata.nasa.gov/C1-ASF/ogc-api-coverages/1.0.0/x";
        let bucket = "https://harmony-prod-staging.s3.us-west-2.amazonaws.com/public/a.tif";
        assert!(earthdata_refused(401, true, harmony));
        // A bare request (a plugin's `host.fetch`) or one with a login never takes the token.
        assert!(!earthdata_refused(401, false, harmony));
        // The presigned hop isn't NASA's: its 401 stays generic.
        assert!(!earthdata_refused(401, true, bucket));
        assert!(!earthdata_refused(403, true, harmony));
    }

    #[test]
    fn disallowed_assistant_url_error_redacts_secrets() {
        let err = disallowed_assistant_url_error("http://example.org/v1/models?key=super-secret-key");
        assert!(!err.contains("super-secret-key"), "{err}");
        assert!(err.contains("only HTTPS addresses"), "{err}");
    }

    /// The clock is the number of waits done. What lands is taken at the next look, also when it
    /// lands during the last wait; what never does is given up on after them all.
    #[test]
    fn what_lands_during_the_last_wait_is_still_taken() {
        let run = |lands_at: i32, each: i32| {
            let clock = Cell::new(0);
            let take = || (clock.get() >= lands_at).then_some("setup");
            let wait = || {
                clock.set(clock.get() + each);
                std::future::ready(Ok(()))
            };
            let Poll::Ready(landed) = poll(std::pin::pin!(landed_within(take, || clock.get() < 3, wait))) else {
                panic!("it never waits here")
            };
            (landed.unwrap(), clock.get())
        };
        assert_eq!(run(0, 1), (Some("setup"), 0), "here already: no wait");
        assert_eq!(run(2, 1), (Some("setup"), 2));
        assert_eq!(run(3, 1), (Some("setup"), 3), "during the last wait");
        assert_eq!(run(4, 1), (None, 3), "too late");
        assert_eq!(run(90, 60), (None, 60), "a hidden tab's timer: one long wait, not three");
        let failed = poll(std::pin::pin!(landed_within(|| None::<()>, || true, || std::future::ready(Err("no window".to_string())))));
        assert_eq!(failed, Poll::Ready(Err("no window".into())));
    }

    fn poll<F: Future + ?Sized>(f: Pin<&mut F>) -> Poll<F::Output> {
        f.poll(&mut Context::from_waker(Waker::noop()))
    }

    struct Held(Rc<Cell<bool>>);
    impl Future for Held {
        type Output = Result<(), String>;
        fn poll(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Self::Output> {
            if self.0.get() { Poll::Ready(Ok(())) } else { Poll::Pending }
        }
    }

    fn live() -> (Arc<AtomicBool>, cache::Still) {
        let live = Arc::new(AtomicBool::new(true));
        let flag = live.clone();
        (live, Arc::new(move || flag.load(SeqCst)))
    }

    /// The installed GET/HEAD/POST handoff captures before scheduling, not on first poll.
    #[test]
    fn permission_transport_handoff_refuses_before_first_poll() {
        let (live, still) = live();
        let prepared = Cell::new(false);
        let finished = Cell::new(false);
        let mut f = std::pin::pin!(cache::with_still(still, || {
            handoff(
                |_, _| async {
                    prepared.set(true);
                    Ok(())
                },
                |r| {
                    assert!(r.unwrap_err().contains("cancelled"));
                    finished.set(true);
                },
            )
        }));
        assert!(cache::current_still().is_none());
        live.store(false, SeqCst);
        assert!(poll(f.as_mut()).is_ready());
        assert!(!prepared.get() && finished.get());
        assert!(cache::current_still().is_none());
    }

    /// The same production preparation/send function backs GET, HEAD, POST and renewal fetch.
    /// Unchanged account identity sends; replacement behind the same public URL stops a held send.
    #[test]
    fn permission_transport_preparation_await_refuses_final_send() {
        use rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::arcgis_auth as auth;
        let url = "https://browser-identity.example.org/server/rest/services/A/MapServer";
        auth::add_token(url, "synthetic-first").unwrap();
        let identity = auth::account_identity_for(url).unwrap();
        let still: cache::Still = Arc::new(move || identity.is_current());
        let released = Rc::new(Cell::new(false));
        let sends = Cell::new(0);
        let finished = Cell::new(false);
        let owned = Some(still.clone());
        let mut clean = Box::pin(prepare_and_send(&owned, || async { Ok(()) }, |()| sends.set(sends.get() + 1)));
        assert!(matches!(poll(clean.as_mut()), Poll::Ready(Ok(()))));
        drop(clean);
        assert_eq!(sends.get(), 1);
        let mut f = std::pin::pin!(cache::with_still(still, || {
            handoff(
                |_, still| {
                    let (released, sends) = (&released, &sends);
                    async move {
                        prepare_and_send(
                            &still,
                            || async {
                                assert!(cache::current_still().is_none());
                                Held(released.clone()).await
                            },
                            |()| sends.set(sends.get() + 1),
                        )
                        .await
                    }
                },
                |r| {
                    assert!(r.unwrap_err().contains("cancelled"));
                    finished.set(true);
                },
            )
        }));
        assert!(poll(f.as_mut()).is_pending());
        assert!(cache::current_still().is_none(), "no context crosses the await");
        auth::add_token(url, "synthetic-replacement").unwrap();
        released.set(true);
        assert!(poll(f.as_mut()).is_ready());
        assert_eq!(sends.get(), 1, "only the unchanged identity sent");
        assert!(finished.get());
        assert!(cache::current_still().is_none());
        auth::sign_out(Some("https://browser-identity.example.org/server"));
    }

    /// A new service account binding cannot cross a browser preparation await under old consent.
    #[test]
    fn permission_transport_service_binding_refuses_after_preparation() {
        use rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::logins::{self, Method};
        let url = "https://browser-service-identity.example";
        let binding = logins::activate(url, "9150003/connection", Method::Header("X-Key".into()), "synthetic-browser", false).unwrap();
        let identity = logins::account_identity(9_150_003).unwrap();
        let still = Some(Arc::new(move || identity.is_current()) as cache::Still);
        let released = Rc::new(Cell::new(false));
        let sends = Cell::new(0);
        let mut held = std::pin::pin!(prepare_and_send(&still, || Held(released.clone()), |()| sends.set(sends.get() + 1)));
        assert!(poll(held.as_mut()).is_pending());
        let other = logins::activate(url, "91500030/connection", Method::Header("X-Key".into()), "synthetic-other", false).unwrap();
        assert!(cache::check_still(&still).is_ok(), "another session preserves consent");
        assert!(logins::deactivate(&binding));
        let replacement = logins::activate(url, "9150003/connection", Method::Header("X-Key".into()), "synthetic-browser", false).unwrap();
        released.set(true);
        assert!(matches!(poll(held.as_mut()), Poll::Ready(Err(_))));
        assert_eq!(sends.get(), 0);
        assert!(cache::current_still().is_none(), "no context crosses the await");
        assert!(logins::deactivate(&replacement));
        assert!(logins::deactivate(&other));
    }

    /// A callback's follow-on adapter owns the same predicate after the callback returns.
    #[test]
    fn permission_transport_callback_follow_on_keeps_owned_context() {
        let (live, still) = live();
        let expected = still.clone();
        let sends = Rc::new(Cell::new(0));
        let finished = Rc::new(Cell::new(false));
        type Pending = Pin<Box<dyn Future<Output = ()>>>;
        let follow_on: RefCell<Option<Pending>> = RefCell::new(None);
        let mut f = std::pin::pin!(cache::with_still(still, || {
            handoff(
                |_, still| async move { prepare_and_send(&still, || async { Ok(()) }, |()| {}).await },
                |r| {
                    r.unwrap();
                    assert!(Arc::ptr_eq(&cache::current_still().unwrap(), &expected));
                    let (sent, done) = (sends.clone(), finished.clone());
                    *follow_on.borrow_mut() = Some(Box::pin(handoff(
                        move |_, still| async move { prepare_and_send(&still, || async { Ok(()) }, |()| sent.set(sent.get() + 1)).await },
                        move |r| {
                            assert!(r.unwrap_err().contains("cancelled"));
                            done.set(true);
                        },
                    )));
                },
            )
        }));
        assert!(poll(f.as_mut()).is_ready());
        assert!(cache::current_still().is_none());
        live.store(false, SeqCst);
        assert!(poll(follow_on.borrow_mut().as_mut().unwrap().as_mut()).is_ready());
        assert_eq!(sends.get(), 0);
        assert!(finished.get());
        assert!(cache::current_still().is_none());
    }

    /// A 206 for other octets than the range asked for is refused, as on the desktop (#4126): it
    /// starts elsewhere, runs past the range, or stops short while the file goes on. The same
    /// octets, fewer at the file's end, a whole answer (200), no range asked for, or a
    /// `Content-Range` the page can't read go on as before.
    #[test]
    fn a_partial_answer_for_other_octets_is_refused() {
        let url = "https://example.com/a.tif";
        for (header, said) in [
            ("bytes 10-19/100", "the server answered octets 10-19, not the 0-9 asked for"),
            ("bytes 0-19/100", "the server answered octets 0-19, not the 0-9 asked for"),
            ("bytes 0-5/100", "the server answered octets 0-5, not the 0-9 asked for"),
        ] {
            assert_eq!(
                other_octets_refused(url, Some((0, 9)), None, 206, Some(header)).as_deref(),
                Some(format!("https://example.com/a.tif: {said}").as_str()),
                "{header}"
            );
        }
        let unchanged = [
            (Some((0, 9)), 206, Some("bytes 0-9/100")),
            (Some((0, 9)), 206, Some("bytes 0-5/6")),
            (Some((0, 9)), 206, None),
            (Some((0, 9)), 206, Some("bytes */100")),
            (Some((0, 9)), 200, Some("bytes 10-19/100")),
            (None, 206, Some("bytes 10-19/100")),
        ];
        for (range, status, header) in unchanged {
            assert_eq!(other_octets_refused(url, range, None, status, header), None, "{range:?} {status} {header:?}");
        }
        // The last bytes asked for (#4590): the file's first ones are refused, its last ones aren't.
        assert_eq!(
            other_octets_refused(url, None, Some(10), 206, Some("bytes 0-9/100")).as_deref(),
            Some("https://example.com/a.tif: the server answered octets 0-9, not the last 10 asked for")
        );
        for (status, header) in [(206, Some("bytes 90-99/100")), (206, Some("bytes 0-5/6")), (206, None), (200, Some("bytes 0-9/100"))] {
            assert_eq!(other_octets_refused(url, None, Some(10), status, header), None, "{status} {header:?}");
        }
    }
}
