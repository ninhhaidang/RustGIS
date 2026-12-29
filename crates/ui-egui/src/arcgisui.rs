//! Sign in to ArcGIS, in Add From Service: an ArcGIS Online organization or an ArcGIS Enterprise
//! portal, through its own sign-in page in the browser (`arcgis.signIn`), so its secured services
//! can be added. Who is signed in, and Sign out (`arcgis.signOut`). The portal's address and the
//! OAuth client id are remembered; tokens never are (see `rustgis_tiles::arcgis_auth`).

use crate::RustGisApp;
use crate::theme::Tokens;
use rustgis_engine::render::rustgis_tiles::arcgis_auth;
use serde_json::json;

const PORTAL_PREF: &str = "arcgis_portal";
const CLIENT_PREF: &str = "arcgis_client_id";

#[derive(Default)]
pub struct State {
    pub portal: String,
    pub client_id: String,
    /// The remembered portal and client id were read.
    loaded: bool,
    pub error: Option<String>,
    /// Failure warning from an asynchronous sign-out revocation, kept separate from sign-in errors.
    pub revocation_error: Option<String>,
    /// The browser's sign-in under way: who signed in, or why not.
    #[cfg_attr(not(target_arch = "wasm32"), expect(dead_code, reason = "only the browser signs in through a popup"))]
    pending: Option<crate::Slot<Result<String, String>>>,
}

/// Whether Add From Service shows the sign-in: the ArcGIS REST type, an ArcGIS-looking address,
/// or a session kept.
pub fn wanted(app: &RustGisApp) -> bool {
    let address = app.dialogs.text.to_ascii_lowercase();
    // A service known as ArcGIS by its answer (behind a proxy's address), or one refused for a token.
    let answered = app.ui.service.as_ref().is_some_and(|c| {
        c.listing.as_ref().and_then(|v| v.get("kind")).and_then(serde_json::Value::as_str).is_some_and(|k| k.starts_with("ArcGIS"))
            || c.error.as_deref().is_some_and(|e| e.contains("Token Required") || e.contains("ArcGIS token"))
    });
    app.dialogs.mode == "arcgis"
        || address.contains("/rest/services")
        || address.contains("arcgis")
        || answered
        || !arcgis_auth::list().is_empty()
}

/// The sign-in's controls, folded under a header.
pub fn section(app: &mut RustGisApp, ui: &mut egui::Ui) {
    if !app.ui.arcgis.loaded {
        app.ui.arcgis.loaded = true;
        if let Some(load) = &app.services.load_pref {
            app.ui.arcgis.portal = load(PORTAL_PREF).unwrap_or_default();
            app.ui.arcgis.client_id = load(CLIENT_PREF).unwrap_or_default();
        }
    }
    let t = Tokens::get(ui.ctx());
    let sessions = arcgis_auth::list();
    egui::CollapsingHeader::new(tl!("Sign in to ArcGIS")).id_salt("arcgis_sign_in").default_open(!sessions.is_empty()).show(ui, |ui| {
        let mut sign_out = None;
        for s in &sessions {
            ui.horizontal(|ui| {
                let text = match (s.token, s.username.is_empty()) {
                    (true, _) => crate::i18n::fmt("A token for {server}", &[("server", &s.portal)]),
                    (false, true) => crate::i18n::fmt("Signed in to {portal}", &[("portal", &s.portal)]),
                    (false, false) => crate::i18n::fmt("Signed in to {portal} as {user}", &[("portal", &s.portal), ("user", &s.username)]),
                };
                ui.label(text);
                if ui.button(tl!("Sign out")).clicked() {
                    sign_out = Some(s.portal.clone());
                }
            });
        }
        if let Some(portal) = sign_out {
            app.ui.arcgis.revocation_error = None;
            if let Err(e) = app.run("arcgis.signOut", json!({"portal": portal})) {
                app.ui.arcgis.error = Some(e);
            }
        }
        form(app, ui, &t);
        if let Some(e) = &app.ui.arcgis.error {
            crate::diagnosticlog::error_line(ui, e, |text| text.color(t.red));
        }
        if let Some(e) = &app.ui.arcgis.revocation_error {
            ui.push_id("revocation_failed", |ui| crate::diagnosticlog::error_line(ui, e, |text| text.color(t.red)));
        }
    });
}

/// The portal and client id fields, with what to register.
fn fields(app: &mut RustGisApp, ui: &mut egui::Ui) {
    prefill(&mut app.ui.arcgis);
    let redirect = if cfg!(target_arch = "wasm32") {
        format!("…/{}", arcgis_auth::WEB_CALLBACK)
    } else {
        arcgis_auth::redirect_uri(arcgis_auth::PORT)
    };
    ui.label(
        egui::RichText::new(crate::i18n::fmt(
            "For ArcGIS Online, the client ID is RustGIS's own app. For an ArcGIS Enterprise portal, register an OAuth app on it (Content › New item › Developer credentials) whose redirect URL is {redirect}, and give its client ID.",
            &[("redirect", &redirect)],
        ))
        .weak(),
    );
    egui::Grid::new("arcgis_sign_in_form").num_columns(2).spacing(egui::vec2(10.0, 8.0)).show(ui, |ui| {
        let label = ui.label(tl!("Portal"));
        ui.add(egui::TextEdit::singleline(&mut app.ui.arcgis.portal).hint_text("https://myorg.maps.arcgis.com").desired_width(320.0))
            .labelled_by(label.id)
            .on_hover_text(tl!("An ArcGIS Online organization's or an ArcGIS Enterprise portal's address; ArcGIS Online when blank"));
        ui.end_row();
        let label = ui.label(tl!("Client ID"));
        ui.add(egui::TextEdit::singleline(&mut app.ui.arcgis.client_id).hint_text(tl!("The portal's OAuth app")).desired_width(320.0))
            .labelled_by(label.id);
        ui.end_row();
    });
}

/// Shows RustGIS's own client id for an ArcGIS Online portal (blank, or an organization's
/// address) when none is given, and takes it away for an Enterprise portal, which registers its own.
/// A client id the user types is kept.
fn prefill(s: &mut State) {
    let online = arcgis_auth::portal_base(&s.portal).is_ok_and(|p| arcgis_auth::is_online(&p));
    let id = s.client_id.trim();
    if online && id.is_empty() {
        s.client_id = arcgis_auth::DEFAULT_CLIENT_ID.to_string();
    } else if !online && id == arcgis_auth::DEFAULT_CLIENT_ID {
        s.client_id.clear();
    }
}

fn remember(app: &RustGisApp, portal: &str, client_id: &str) {
    if let Some(save) = &app.services.save_pref {
        save(PORTAL_PREF, portal);
        save(CLIENT_PREF, client_id);
    }
}

/// The browser: the sign-in runs in a pop-up window (`Services::arcgis_sign_in`).
#[cfg(target_arch = "wasm32")]
fn form(app: &mut RustGisApp, ui: &mut egui::Ui, t: &Tokens) {
    fields(app, ui);
    let done = app.ui.arcgis.pending.as_ref().and_then(|slot| slot.lock().unwrap_or_else(|e| e.into_inner()).take());
    if let Some(result) = done {
        app.ui.arcgis.pending = None;
        app.ui.arcgis.error = result.err();
    }
    if app.ui.arcgis.pending.is_some() {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(tl!("Finish signing in in the pop-up window…"));
        });
        return;
    }
    if crate::widgets::dialog_button(ui, tl!("Sign in"), Some(t.accent), egui::vec2(96.0, 28.0)).clicked() {
        let (portal, client_id) = (app.ui.arcgis.portal.trim().to_string(), app.ui.arcgis.client_id.trim().to_string());
        app.ui.arcgis.error = None;
        if let Some(sign_in) = &app.services.arcgis_sign_in {
            let slot = crate::Slot::default();
            sign_in(portal.clone(), client_id.clone(), slot.clone());
            app.ui.arcgis.pending = Some(slot);
            remember(app, &portal, &client_id);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn form(app: &mut RustGisApp, ui: &mut egui::Ui, t: &Tokens) {
    use arcgis_auth::Progress;
    fields(app, ui);
    match arcgis_auth::progress() {
        Progress::Pending { .. } => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(tl!("Finish signing in in the browser…"));
                if ui.button(tl!("Cancel")).clicked() {
                    let _ = app.run("arcgis.cancelSignIn", json!({}));
                }
            });
            // The browser comes back on another thread: look again soon.
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
        }
        progress => {
            if let Progress::Failed(e) = &progress {
                ui.push_id("sign_in_failed", |ui| crate::diagnosticlog::error_line(ui, failure_text(e), |text| text.color(t.red)));
            }
            if crate::widgets::dialog_button(ui, tl!("Sign in"), Some(t.accent), egui::vec2(96.0, 28.0)).clicked() {
                start(app);
            }
        }
    }
}

/// Why the last sign-in failed, as the dialog says it: Cancel and the five-minute limit in the
/// interface language, anything else as `arcgis_auth` gives it. `arcgis.status` keeps the English.
#[cfg(not(target_arch = "wasm32"))]
fn failure_text(error: &str) -> &str {
    match error {
        "the sign-in was cancelled" => tl!("Sign-in cancelled."),
        "the sign-in timed out: the browser didn't come back within five minutes" => {
            tl!("the sign-in timed out: finish it within five minutes")
        }
        _ => error,
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn start(app: &mut RustGisApp) {
    app.ui.arcgis.error = None;
    let (portal, client_id) = (app.ui.arcgis.portal.trim().to_string(), app.ui.arcgis.client_id.trim().to_string());
    match app.run("arcgis.signIn", json!({"portal": portal, "clientId": client_id})) {
        Ok(v) => {
            remember(app, &portal, &client_id);
            app.ui.open_url = v.get("url").and_then(serde_json::Value::as_str).map(str::to_string);
        }
        Err(e) => app.ui.arcgis.error = Some(e),
    }
}

/// Why the portal didn't confirm a revocation, in the interface's language around the portal's or
/// the system's own words.
#[cfg(not(target_arch = "wasm32"))]
fn unconfirmed_text(why: &arcgis_auth::Unconfirmed) -> String {
    use arcgis_auth::Unconfirmed as U;
    match why {
        U::Refused(detail) => crate::i18n::fmt("the portal refused it: {why}", &[("why", detail)]),
        U::Status(status) => crate::i18n::fmt("the portal answered HTTP {status}", &[("status", &status.to_string())]),
        U::Unsaid => tl!("the portal didn't confirm revoking the token").to_string(),
        U::NotJson => tl!("the portal's answer isn't JSON").to_string(),
        U::Unreachable(e) => crate::i18n::fmt("couldn't reach the portal: {why}", &[("why", e)]),
        U::Unread(e) => e.clone(),
        U::NoThread => tl!("the system refused a thread to send them on").to_string(),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn format_revocation_failure(failure: &arcgis_auth::RevocationFailure) -> String {
    let why = unconfirmed_text(&failure.why);
    if failure.failed == 1 {
        crate::i18n::fmt(
            "The sign-in was forgotten here, but the portal didn't confirm revoking its token ({why}): it may stay valid on the portal until it expires.",
            &[("why", why.as_str())],
        )
    } else {
        let count = failure.failed.to_string();
        crate::i18n::fmt(
            "The sign-ins were forgotten here, but {count} portal token(s) weren't confirmed revoked ({why}): they may stay valid on the portal until they expire.",
            &[("count", count.as_str()), ("why", why.as_str())],
        )
    }
}

/// Surfaces any completed background sign-out revocation failures as notices and in the dialog,
/// and wakes the UI while a revocation request is still in flight.
pub fn poll_revocation(app: &mut RustGisApp, ctx: &egui::Context) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        // Check in-flight revocations before draining notices so a completion racing with this
        // poll (or an earlier revocation superseded by NotRevoked) still wakes the UI.
        if arcgis_auth::revoking() {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
        let arcgis_auth::RevocationFailures { failures, left_out } = arcgis_auth::take_revocation_notices();
        if !failures.is_empty() {
            let mut combined = Vec::with_capacity(failures.len());
            if left_out > 0 {
                let count = left_out.to_string();
                let msg = crate::i18n::fmt("{count} earlier portal token(s) weren't confirmed revoked either.", &[("count", &count)]);
                app.session.notify(msg.clone(), true);
                combined.push(msg);
            }
            for failure in &failures {
                let msg = format_revocation_failure(failure);
                app.session.notify(msg.clone(), true);
                combined.push(msg);
            }
            app.ui.arcgis.revocation_error = Some(combined.join(" "));
        }
    }
    #[cfg(target_arch = "wasm32")]
    let _ = (app, ctx);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arcgis_online_shows_the_default_client_id() {
        let mut s = State::default();
        prefill(&mut s);
        assert_eq!(s.client_id, arcgis_auth::DEFAULT_CLIENT_ID);
        s.portal = "https://myorg.maps.arcgis.com".into();
        prefill(&mut s);
        assert_eq!(s.client_id, arcgis_auth::DEFAULT_CLIENT_ID);
        // An Enterprise portal registers its own.
        s.portal = "https://gis.example.org/portal".into();
        prefill(&mut s);
        assert!(s.client_id.is_empty());
        // One typed is kept, whichever the portal.
        s.client_id = "mine".into();
        s.portal.clear();
        prefill(&mut s);
        assert_eq!(s.client_id, "mine");
    }

    /// The window words each reason itself; in English it says what the status does.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn every_reason_a_revocation_is_unconfirmed_is_worded_as_the_status_says_it() {
        use arcgis_auth::Unconfirmed as U;
        crate::i18n::set_current(crate::i18n::Lang::EN);
        for why in [
            U::Refused("Invalid token".into()),
            U::Status(503),
            U::Unsaid,
            U::NotJson,
            U::Unreachable("offline".into()),
            U::Unread("the answer is too large".into()),
            U::NoThread,
        ] {
            assert_eq!(unconfirmed_text(&why), why.to_string());
            let said = format_revocation_failure(&arcgis_auth::RevocationFailure { failed: 1, why: why.clone() });
            assert!(said.contains(&format!("({why})")), "{said}");
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_cancelled_or_timed_out_sign_in_is_said_in_every_language() {
        use crate::i18n::{self, Lang};
        // The real flow's words after Cancel; the timeout's take five minutes, so they are given.
        arcgis_auth::start_sign_in("", "", 0).unwrap();
        arcgis_auth::cancel_sign_in();
        let arcgis_auth::Progress::Failed(cancelled) = arcgis_auth::progress() else { panic!("not cancelled") };
        let timed_out = "the sign-in timed out: the browser didn't come back within five minutes";
        for lang in Lang::all().filter(|l| l.code() != "en") {
            i18n::set_current(lang);
            for (error, key) in
                [(cancelled.as_str(), "Sign-in cancelled."), (timed_out, "the sign-in timed out: finish it within five minutes")]
            {
                assert_eq!(failure_text(error), i18n::tr(lang, key));
                assert_ne!(failure_text(error), key, "{} has no translation of {key:?}", lang.code());
            }
            assert_eq!(failure_text("the sign-in was declined"), "the sign-in was declined");
        }
        i18n::set_current(Lang::EN);
        assert_eq!(failure_text(&cancelled), "Sign-in cancelled.");
    }
}
