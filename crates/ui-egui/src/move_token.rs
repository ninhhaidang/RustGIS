//! A choice on the three layer address forms, never a second copy of the pasted credential.
//! Nothing happens on paste, opening a connection, or picking a row: only on Add or Connect.

use crate::{RustGisApp, connectionui, i18n};
use rustgis_engine::cmd::connections::token_offer;
use serde_json::{Value, json};

#[derive(Default)]
pub(crate) struct Choice {
    pub enabled: bool,
    target: Option<(String, u64, u64)>,
    remember: bool,
    insecure: bool,
}

pub(crate) fn address_id(app: &RustGisApp) -> egui::Id {
    box_id(app.dialogs.open)
}

fn box_id(form: Option<&'static str>) -> egui::Id {
    egui::Id::unique(("layer_address", form))
}

/// egui keeps what was typed into a box for Undo by the box's id, the same each time a form opens.
/// Forgotten for the Address box, which may have held a token, once its form is closed, however
/// that came about, and before one opened anew is drawn (#6240). One that stays open, as after an
/// add refused, keeps it.
pub(crate) fn forget_closed(app: &mut RustGisApp, ctx: &egui::Context) {
    let opened = app.dialogs.opened;
    let form = app.dialogs.open.filter(|form| matches!(*form, "addUrl" | "addTiles" | "addService")).map(|form| (form, opened));
    let shown = std::mem::replace(&mut app.ui.address_form, form);
    if shown != form {
        for (form, _) in [shown, form].into_iter().flatten() {
            forget_undo(ctx, box_id(Some(form)));
        }
    }
}

fn forget_undo(ctx: &egui::Context, editor: egui::Id) {
    if let Some(mut state) = egui::text_edit::TextEditState::load(ctx, editor) {
        state.clear_undoer();
        state.store(ctx, editor);
    }
}

pub(crate) fn address_box(app: &mut RustGisApp) -> egui::TextEdit<'_> {
    let id = address_id(app);
    egui::TextEdit::singleline(&mut app.dialogs.text).id(id)
}

/// Editing the address withdraws every consent, even for a different key at the same origin.
pub(crate) fn offer(app: &mut RustGisApp, ui: &mut egui::Ui) {
    let s = &app.session;
    let choice = &mut app.dialogs.move_token;
    let Some(offer) = s.connections.connections.first().and_then(|_| token_offer(app.dialogs.text.trim())) else {
        *choice = Choice::default();
        return;
    };
    let eligible = || s.connections.connections.iter().filter(|c| offer.matches(s, c));
    if !choice.enabled && eligible().next().is_none() {
        return;
    }
    ui.separator();
    if ui.checkbox(&mut choice.enabled, tl!("Move token to a saved connection")).changed() {
        *choice = Choice { enabled: choice.enabled, ..Choice::default() };
    }
    if !choice.enabled {
        ui.weak(tl!("Leave this off to keep the token in the address for this session only."));
        return;
    }
    let current = choice.target.as_ref().and_then(|(id, generation, project)| {
        eligible().find(|c| c.id == *id && *generation == s.connections.generation && *project == s.opened)
    });
    let mut picked = None;
    ui.horizontal(|ui| {
        let label = ui.label(tl!("Connection"));
        egui::ComboBox::from_id_salt("move_token")
            .width(280.0)
            .selected_text(current.map_or_else(|| tl!("Choose a connection…").to_string(), |c| c.name.clone()))
            .show_ui(ui, |ui| {
                for c in eligible() {
                    if ui.selectable_label(current == Some(c), &c.name).on_hover_text(&c.address).clicked() {
                        picked = Some(c.id.clone());
                    }
                }
            })
            .response
            .labelled_by(label.id);
    });
    if let Some(id) = picked {
        choice.target = Some((id, s.connections.generation, s.opened));
        choice.remember = false;
        choice.insecure = false;
    }
    let Some(current) = current else { return };
    ui.label(i18n::fmt(
        "This sends {name} to {origin} for this connection. Layers there without a chosen connection may also use this login instead of a token in their address.",
        &[("name", &offer.name), ("origin", &offer.origin)],
    ));
    if offer.arcgis(current) {
        ui.weak(tl!("This connection will use an ArcGIS token."));
    }
    if s.database_logins.has_store() {
        ui.checkbox(&mut choice.remember, tl!("Remember on this computer"));
    } else {
        choice.remember = false;
        ui.weak(tl!("The login lasts for this session only."));
    }
    if offer.origin.starts_with("http://") {
        ui.checkbox(&mut choice.insecure, tl!("Send the login over unencrypted http://"));
    }
}

/// Called after local field validation and before any add, probe or download. The connection
/// command validates the input again. On a refusal the original address remains editable; on
/// success even a retry after a failed download has only the clean address and connection id.
pub(crate) fn prepare(app: &mut RustGisApp, ctx: &egui::Context, params: &mut Value) -> Result<(), String> {
    let choice = &app.dialogs.move_token;
    if !choice.enabled {
        // Retry after a successful move and failed add: keep that explicit choice, even
        // if another login at this origin has become the default in the meantime.
        if matches!(app.dialogs.open, Some("addUrl" | "addTiles"))
            && let Some(id) = &app.dialogs.connection
        {
            params["connection"] = json!(id);
        }
        return Ok(());
    }
    let error = || tl!("Choose a saved connection without a login for this address.").to_string();
    let (id, generation, project) = choice.target.as_ref().ok_or_else(error)?;
    if *generation != app.session.connections.generation || *project != app.session.opened {
        return Err(error());
    }
    let url = params["url"].as_str().ok_or_else(error)?;
    let offer = token_offer(url).ok_or_else(error)?;
    if offer.origin.starts_with("http://") && !choice.insecure {
        return Err(connectionui::translated(rustgis_engine::service_logins::INSECURE));
    }
    let id = id.clone();
    let login = json!({"id":id, "moveToken":url, "allowInsecure":choice.insecure, "remember":choice.remember && app.session.database_logins.has_store()});
    let result = app.run("connection.login", login).map_err(|e| connectionui::translated(&e))?;
    if let Some(warning) = result["warning"].as_str() {
        app.session.warn(connectionui::translated(warning));
    }
    crate::connectiontree::refresh(app, Some(&id));
    app.dialogs.move_token = Choice::default();
    app.dialogs.text.clone_from(&offer.address);
    // TextEdit remembers typed addresses even across reopenings. Once the login has
    // moved, Undo must not put it back, even if the subsequent layer add fails.
    forget_undo(ctx, address_id(app));
    app.dialogs.connection = Some(id.clone());
    params["url"] = Value::String(offer.address);
    params["connection"] = Value::String(id);
    Ok(())
}

/// The last submitted URL form lives in Dialogs until the next opening. Its other fields
/// (name, area, options and connection) are already there. Keep only the cleaned address,
/// never a bound URL or the original paste. A repeated URL is not a request identity.
pub(crate) struct Retry {
    owner: crate::dialogs::MapOwner,
    generation: u64,
    address: String,
    waiting: Waiting,
}

enum Waiting {
    Starting,
    Probe(std::sync::Weak<std::sync::Mutex<Option<Result<bool, String>>>>),
    Download(u64),
}

pub(crate) fn submit_url(app: &mut RustGisApp, params: Value) -> Result<(), String> {
    if app.dialogs.connection.is_none() {
        return app.run("ui.addUrl", params).map(|_| ());
    }
    app.dialogs.url_retry = Some(Retry {
        owner: crate::dialogs::MapOwner::of(&app.session),
        generation: app.session.connections.generation,
        address: std::mem::take(&mut app.dialogs.text),
        waiting: Waiting::Starting,
    });
    let result = app.run("ui.addUrl", params);
    if let Some(retry) = app.dialogs.url_retry.take_if(|r| result.is_err() || matches!(r.waiting, Waiting::Starting)) {
        app.dialogs.text = retry.address;
    }
    result.map(|_| ())
}

impl Retry {
    pub(crate) fn downloading(&mut self, id: u64) {
        if matches!(self.waiting, Waiting::Starting) {
            self.waiting = Waiting::Download(id);
        }
    }

    pub(crate) fn probing(&mut self, slot: &crate::Slot<Result<bool, String>>) {
        if matches!(self.waiting, Waiting::Starting) {
            self.waiting = Waiting::Probe(std::sync::Arc::downgrade(slot));
        }
    }

    /// The probe may now start a transfer of its own. Only follow this probe's continuation.
    pub(crate) fn resume(&mut self, slot: &crate::Slot<Result<bool, String>>) {
        if let Waiting::Probe(probe) = &self.waiting
            && probe.as_ptr() == std::sync::Arc::as_ptr(slot)
        {
            self.waiting = Waiting::Starting;
        }
    }
}

/// A failure may reopen only the form that submitted this exact download or probe. Opening
/// another dialog drops the retry, even if the new one has since been closed.
pub(crate) fn finished(app: &mut RustGisApp, download: Option<u64>, error: Option<&str>) {
    let Some(retry) = &app.dialogs.url_retry else { return };
    match (&retry.waiting, download) {
        (Waiting::Starting, None) => {}
        (Waiting::Download(id), Some(done)) if *id == done => {}
        _ => return,
    }
    if let Some(retry) = app.dialogs.url_retry.take()
        && let Some(error) = error
        && app.dialogs.open.is_none()
        && retry.owner.in_view(&app.session)
        && retry.generation == app.session.connections.generation
    {
        app.dialogs.open = Some("addUrl");
        app.dialogs.opened = app.dialogs.opened.wrapping_add(1);
        app.dialogs.ask_focus = true;
        app.dialogs.text = retry.address;
        app.dialogs.error = Some(i18n::shaped(&connectionui::translated(rustgis_engine::Session::redacted(error).as_str())));
    }
}
