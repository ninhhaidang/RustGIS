//! Find Place and Geocode Addresses: geocoding off the frame, one request at a time (as the
//! public servers ask), through the tile cache's downloads (a thread natively, fetch on the web).

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use egui::vec2;
use rustgis_engine::geom::{Coord, wgs84_distance_m};
use rustgis_engine::render::rustgis_tiles::{
    cache,
    geocode::{Geocoder, Kind, Place, short_address},
};
use serde_json::{Map, Value, json};
use web_time::Instant;

use crate::portalsui::AskedIn;
use crate::{RustGisApp, Slot, i18n};

type Answer = Slot<Result<Vec<u8>, String>>;

/// Searches and geocoding runs under way.
#[derive(Default)]
pub struct State {
    /// A Find Place search waiting for its answer.
    search: Option<(Geocoder, Answer)>,
    /// The places the last search found.
    pub places: Vec<Place>,
    /// The kind of geocoder that found them (its credit is shown under them).
    pub found_by: Option<Kind>,
    /// Whether a search is under way.
    pub searching: bool,
    /// The map menu's Find Address Here, waiting for its answer.
    reverse: Option<Reverse>,
    job: Option<Job>,
    /// What the app last asked the public Nominatim, which Find Address Here waits on.
    pub(crate) nominatim: Nominatim,
    /// Batch pacing survives completion and cancellation, so a restart cannot reset it.
    sent: Option<Instant>,
    /// A cancelled run's request must finish before another batch can send anything.
    cancelled: Option<Answer>,
}

/// The address at a clicked point, being looked up.
struct Reverse {
    g: Geocoder,
    at: Coord,
    /// The project it was asked in.
    opened: u64,
    /// The request's answer, once it has had its turn.
    answer: Answer,
}

/// Whether an address is being looked up.
pub(crate) fn finding_address(app: &RustGisApp) -> bool {
    app.ui.geocode.reverse.is_some()
}

/// Looks up the address at `at` with OpenStreetMap's Nominatim: asked in its turn among the app's
/// requests there, and said by [`poll`].
pub(crate) fn find_address(app: &mut RustGisApp, at: Coord) {
    match Geocoder::new(None, None).and_then(|g| g.reverse_url(at.x, at.y).map(|url| (g, url))) {
        Ok((g, url)) => {
            // One asked before and not yet sent is given up.
            app.ui.geocode.reverse = None;
            let answer = fetch(&mut app.ui.geocode.nominatim, &g, &url);
            app.ui.geocode.reverse = Some(Reverse { g, at, opened: app.session.opened, answer });
        }
        Err(e) => app.session.notify(ui_error(e), true),
    }
}

/// Says what the lookup answered.
fn poll_reverse(app: &mut RustGisApp, ctx: &egui::Context) {
    let st = &mut app.ui.geocode;
    let Some(r) = &st.reverse else { return };
    let Some(answer) = take(&r.answer) else {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
        return;
    };
    let Some(r) = st.reverse.take() else { return };
    say_address(app, &r.g, r.at, answer);
}

/// The notice for a lookup's answer.
fn say_address(app: &mut RustGisApp, g: &Geocoder, at: Coord, answer: Result<Vec<u8>, String>) {
    let coords = format!("{:.6}, {:.6}", at.y, at.x);
    match answer.and_then(|b| g.read_reverse(&b)) {
        Ok(Some(p)) => {
            let distance = format!("{:.0}", wgs84_distance_m(at, Coord::new(p.lon, p.lat)));
            let said = i18n::fmt(
                "Address at {coords}: {address} ({distance} m away)",
                &[("coords", &coords), ("address", &p.name), ("distance", &distance)],
            );
            app.session.notify(format!("{said}. {}", tl!("Search results © OpenStreetMap contributors")), false);
        }
        Ok(None) => app.session.notify(i18n::fmt("No address found at {coords}", &[("coords", &coords)]), false),
        Err(e) => app
            .session
            .notify(i18n::fmt("Couldn't find the address at {coords}: {error}", &[("coords", &coords), ("error", tl_raw!(&e))]), true),
    }
}

/// A table's addresses being geocoded.
struct Job {
    from: AskedIn,
    g: Geocoder,
    /// `layer.geocode`'s parameters, given the answers when the last lands.
    params: Value,
    queue: Vec<String>,
    next: usize,
    found: Map<String, Value>,
    waiting: Option<(String, Answer)>,
    /// Requests that failed (not "not found"), and how many in a row; the last error.
    failed: usize,
    in_a_row: usize,
    error: Option<String>,
    /// Places the answers gave without a usable position.
    skipped: usize,
    /// Additional candidates omitted when keeping one match per address.
    limited: usize,
}

/// The app's requests to OpenStreetMap's public Nominatim, whoever sends them: when the last went
/// out and how many are unanswered, whether or not anything still waits for the answer.
#[derive(Default)]
pub(crate) struct Nominatim {
    sent: Option<Instant>,
    open: Arc<AtomicUsize>,
    /// Requests asked for while it couldn't take one, in the order asked.
    queued: VecDeque<(String, Answer)>,
    /// A shorter wait for an answer than [`ANSWER_WITHIN`] (tests).
    timeout: Option<std::time::Duration>,
}

/// How long the public Nominatim may take to answer before its request is given up: the others
/// wait behind it. The browser's fetch keeps its own limit.
const ANSWER_WITHIN: std::time::Duration = std::time::Duration::from_secs(60);

impl Nominatim {
    /// Whether a request made now would go straight out, none waiting ahead of it.
    fn ready(&self) -> bool {
        self.queued.is_empty() && self.clear()
    }

    /// Whether its usage policy lets another request go out: none unanswered, and over a second
    /// since the last.
    fn clear(&self) -> bool {
        self.open.load(Ordering::Acquire) == 0 && self.sent.is_none_or(|t| t.elapsed().as_millis() >= 1100)
    }

    fn send(&mut self, url: &str, slot: Answer) {
        self.sent = Some(Instant::now());
        self.open.fetch_add(1, Ordering::AcqRel);
        let open = self.open.clone();
        cache::download_within(
            url,
            cache::MAX_DOWNLOAD,
            self.timeout.unwrap_or(ANSWER_WITHIN),
            Box::new(move |r| {
                open.fetch_sub(1, Ordering::AcqRel);
                *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
            }),
        );
    }

    /// Sends the next request waiting, once it may go.
    fn pump(&mut self) {
        // One whose asker has let go of its answer (a newer search, say) isn't sent.
        self.queued.retain(|(_, slot)| Arc::strong_count(slot) > 1);
        if self.clear()
            && let Some((url, slot)) = self.queued.pop_front()
        {
            self.send(&url, slot);
        }
    }
}

fn is_public_nominatim(g: &Geocoder) -> bool {
    g.kind == Kind::Nominatim && g.asks_light_use()
}

/// Asks `g` for `url`. The public Nominatim's requests go one at a time and a second apart: one
/// asked for too soon waits its turn, sent by [`poll`], and its answer lands in the same place.
pub(crate) fn fetch(nominatim: &mut Nominatim, g: &Geocoder, url: &str) -> Answer {
    let slot: Answer = Slot::default();
    let land = slot.clone();
    if !is_public_nominatim(g) {
        cache::download(url, Box::new(move |r| *land.lock().unwrap_or_else(|e| e.into_inner()) = Some(r)));
    } else if nominatim.ready() {
        nominatim.send(url, land);
    } else {
        nominatim.queued.push_back((url.to_string(), land));
    }
    slot
}

fn take(slot: &Answer) -> Option<Result<Vec<u8>, String>> {
    slot.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// Lands searches and moves geocoding runs along.
pub fn poll(app: &mut RustGisApp, ctx: &egui::Context) {
    // Another project opened: the point was on its predecessor's map. Dropped before the queue
    // moves, so a lookup still waiting there is never sent.
    let opened = app.session.opened;
    app.ui.geocode.reverse.take_if(|r| r.opened != opened);
    app.ui.geocode.nominatim.pump();
    if !app.ui.geocode.nominatim.queued.is_empty() {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
    poll_reverse(app, ctx);
    let st = &mut app.ui.geocode;
    if let Some((g, slot)) = &st.search {
        match take(slot) {
            Some(r) => {
                let r = r.and_then(|b| g.read(&b));
                let kind = g.kind;
                // Only Find Place shows its answer: closed meanwhile, the dialog open instead keeps
                // its own message (#5695). What the answer dropped is said either way.
                let shown = app.dialogs.open == Some("findPlace");
                st.search = None;
                st.searching = false;
                if let Ok(found) = &r
                    && found.skipped > 0
                {
                    app.session.say(rustgis_engine::data::loss::Note::loss(
                        rustgis_engine::data::loss::LossCode::DroppedFeature,
                        skipped(found.skipped),
                    ));
                }
                match r {
                    Ok(f) if f.places.is_empty() => {
                        if shown {
                            app.dialogs.error = Some(tl!("No place found").to_string());
                        }
                    }
                    Ok(mut f) => {
                        f.limit(8);
                        if f.limited > 0 {
                            app.session.notify(
                                i18n::fmt(
                                    "Search candidates not shown: {n} (limit {limit}).",
                                    &[("n", &f.limited.to_string()), ("limit", "8")],
                                ),
                                false,
                            );
                        }
                        if shown {
                            app.dialogs.error = None;
                            st.places = f.places;
                            st.found_by = Some(kind);
                        }
                    }
                    Err(e) => {
                        if shown {
                            app.dialogs.error = Some(ui_error(e));
                        }
                    }
                }
            }
            None => ctx.request_repaint_after(std::time::Duration::from_millis(100)),
        }
    }
    // Another project opened: its points have nowhere to go, so no more addresses are sent. A
    // request on the wire is waited out, as a cancelled run's.
    let opened = app.session.opened;
    if let Some(mut job) = st.job.take_if(|job| job.from.opened() != opened) {
        // An answer already in is counted; a request still on the wire is waited out.
        let mut on_the_wire = false;
        if let Some((q, slot)) = job.waiting.take() {
            match take(&slot) {
                Some(r) => read_answer(&mut job, &q, r),
                None => {
                    st.cancelled = Some(slot);
                    on_the_wire = true;
                }
            }
        }
        report_lookups(app, &job);
        // The request on the wire has no answer yet, so it counts among those not looked up.
        let unanswered = job.queue.len().saturating_sub(job.next) + usize::from(on_the_wire);
        app.session.notify(
            i18n::fmt(
                "Geocoding stopped: another project was opened, so no points were added (places found: {found}, addresses not looked up: {left})",
                &[("found", &places_found(&job).to_string()), ("left", &unanswered.to_string())],
            ),
            true,
        );
    }
    let st = &mut app.ui.geocode;
    if let Some(slot) = &st.cancelled {
        if take(slot).is_none() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        st.cancelled = None;
    }
    let Some(job) = &mut st.job else { return };
    if let Some((q, slot)) = &job.waiting {
        let Some(r) = take(slot) else {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        };
        let q = q.clone();
        read_answer(job, &q, r);
        // A server refusing several in a row (a rate limit) stops the run. The same rule as the
        // command's: three refusals before any answer, or five in a row.
        if job.in_a_row >= 5 || (job.in_a_row >= 3 && job.found.is_empty()) {
            job.failed += job.queue.len().saturating_sub(job.next);
            job.next = job.queue.len();
        }
        job.waiting = None;
    }
    if let Some(q) = job.queue.get(job.next) {
        // An address longer than the server takes isn't sent cut short: it fails.
        if let Err(e) = job.g.check_query(q) {
            job.failed += 1;
            job.error = Some(lookup_error(q, &e));
            job.next += 1;
            ctx.request_repaint();
            return;
        }
        let due = st.sent.is_none_or(|t| t.elapsed().as_millis() as u64 >= job.g.spacing_ms())
            && (!is_public_nominatim(&job.g) || st.nominatim.ready());
        if due {
            job.waiting = Some((q.clone(), fetch(&mut st.nominatim, &job.g, &job.g.url(q, 1))));
            st.sent = Some(Instant::now());
            job.next += 1;
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
        return;
    }
    // Every answer is in: the layer.
    let Some(job) = st.job.take() else { return };
    report_lookups(app, &job);
    if job.found.is_empty() {
        return;
    }
    if job.from.other_map(app) {
        app.session.notify(
            i18n::fmt(
                "Geocoding finished with another map in view, so no points were added (places found: {found})",
                &[("found", &places_found(&job).to_string())],
            ),
            true,
        );
        return;
    }
    let mut p = job.params;
    p["places"] = Value::Object(job.found);
    if app.run("layer.geocode", p).is_ok() {
        app.map.invalidate();
    }
}

/// One address's answer, taken into the run.
fn read_answer(job: &mut Job, q: &str, r: Result<Vec<u8>, String>) {
    match r.and_then(|b| job.g.read(&b)) {
        Ok(found) => {
            job.skipped += found.skipped;
            job.limited += found.limited + found.places.len().saturating_sub(1);
            let place = found.places.into_iter().next();
            job.found.insert(q.to_string(), place.map(|p| json!({"lon": p.lon, "lat": p.lat, "name": p.name})).unwrap_or(Value::Null));
            job.in_a_row = 0;
        }
        // A failed request isn't "not found".
        Err(e) => {
            job.failed += 1;
            job.in_a_row += 1;
            job.error = Some(lookup_error(q, &e));
        }
    }
}

/// The addresses a place was found for so far.
fn places_found(job: &Job) -> usize {
    job.found.values().filter(|place| !place.is_null()).count()
}

/// What a run's answers lost, said as it ends, whether or not its points are added.
fn report_lookups(app: &mut RustGisApp, job: &Job) {
    if job.skipped > 0 {
        app.session.say(rustgis_engine::data::loss::Note::loss(rustgis_engine::data::loss::LossCode::DroppedFeature, skipped(job.skipped)));
    }
    if job.limited > 0 {
        app.session.notify(
            i18n::fmt(
                "{n} additional geocoding candidates were not used; the first match was kept for each address.",
                &[("n", &job.limited.to_string())],
            ),
            false,
        );
    }
    if job.failed > 0 {
        let why = job.error.as_deref().unwrap_or_default();
        app.session.notify(
            i18n::fmt(
                "{n} addresses couldn't be looked up ({why}); run again later for them",
                &[("n", &job.failed.to_string()), ("why", why)],
            ),
            true,
        );
    }
}

/// Why an address's lookup failed, in logical order for the notice it goes in.
fn lookup_error(address: &str, error: &str) -> String {
    i18n::fmt_raw("{address}: {error}", &[("address", &short_address(address)), ("error", tl_raw!(error))])
}

/// Translate service errors at the UI boundary; the CLI retains the provider's English keys.
fn ui_error(error: String) -> String {
    tl!(error.as_str()).to_string()
}

/// Progress stays visible after the dialog closes. Cancel discards this run, including an
/// answer already in flight: its download may finish, but cannot add a layer. A restarted batch
/// waits for that download and keeps the previous request's pacing timestamp.
pub fn status(app: &mut RustGisApp, ui: &mut egui::Ui) {
    if app.ui.geocode.reverse.is_some() {
        ui.separator();
        ui.label(tl!("Searching…"));
    }
    let Some(job) = &app.ui.geocode.job else { return };
    ui.separator();
    ui.label(tl!("Geocoding…"));
    let done = job.next.saturating_sub(usize::from(job.waiting.is_some()));
    let total = job.queue.len();
    ui.add(
        egui::ProgressBar::new(done as f32 / total.max(1) as f32)
            .text(format!("{done} / {total}"))
            .desired_width(100.0)
            .desired_height(12.0),
    );
    if ui.small_button(tl!("Cancel")).clicked() {
        if let Some(job) = app.ui.geocode.job.take()
            && let Some((_, slot)) = job.waiting
        {
            app.ui.geocode.cancelled = Some(slot);
        }
        app.session.notify(tl!("Geocoding cancelled; no layer was added.").to_string(), false);
    }
}

/// What a search or a run says of the places the geocoder gave without a usable position.
fn skipped(n: usize) -> String {
    i18n::fmt(
        "{n} of the geocoder's places had no usable position (no coordinate, or an unreadable one) and were left out",
        &[("n", &n.to_string())],
    )
}

/// Find Place: a search box, then the places found; one picked is zoomed to.
pub fn find_place(app: &mut RustGisApp, ui: &mut egui::Ui) -> bool {
    let mut go = false;
    ui.horizontal(|ui| {
        let r = ui.add(egui::TextEdit::singleline(&mut app.dialogs.a).hint_text(tl!("A place or an address")).desired_width(330.0));
        // Read before the focus is taken back below: Enter gives it up.
        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        // Take the focus whenever nothing has it: on opening, and after Enter. A box in use, such as
        // the Server box, keeps it.
        if ui.memory(|m| m.focused().is_none()) {
            r.request_focus();
        }
        let idle = !app.ui.geocode.searching;
        if ui.add_enabled(idle, egui::Button::new(tl!("Search"))).clicked() || (enter && idle) {
            go = true;
        }
    });
    provider(app, ui);
    if go && !app.dialogs.a.trim().is_empty() {
        match Geocoder::new(Some(app.dialogs.mode), Some(app.dialogs.b.as_str())).and_then(|g| {
            g.check_fetch()?;
            g.check_query(&app.dialogs.a)?;
            Ok(g)
        }) {
            Ok(g) => {
                let slot = fetch(&mut app.ui.geocode.nominatim, &g, &g.url(&app.dialogs.a, 8));
                app.ui.geocode.search = Some((g, slot));
                app.ui.geocode.searching = true;
                app.ui.geocode.places.clear();
                app.dialogs.error = None;
            }
            Err(e) => app.dialogs.error = Some(ui_error(e)),
        }
    }
    if app.ui.geocode.searching {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(tl!("Searching…"));
        });
    }
    let mut picked = None;
    egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
        for (i, p) in app.ui.geocode.places.iter().enumerate() {
            if ui.add(egui::Button::new(&p.name).wrap().min_size(vec2(ui.available_width(), 0.0))).clicked() {
                picked = Some(i);
            }
        }
    });
    let attribution = egui::RichText::new(attribution(&app.ui.geocode, app.dialogs.mode)).small().weak();
    ui.label(attribution);
    if let Some(p) = picked.and_then(|i| app.ui.geocode.places.get(i)).cloned() {
        rustgis_engine::cmd::geocode::go_to_place(&mut app.session, &p);
        app.map.invalidate();
        return true;
    }
    false
}

/// The credit for the places shown: those of the geocoder that found them (another may have been
/// picked since), or of the one picked when none are shown.
fn attribution(st: &State, mode: &str) -> &'static str {
    let kind = st.found_by.filter(|_| !st.places.is_empty()).unwrap_or(match mode {
        "locatieserver" => Kind::Locatieserver,
        "census" => Kind::Census,
        "photon" => Kind::Photon,
        _ => Kind::Nominatim,
    });
    match kind {
        Kind::Locatieserver => tl!("Search results: PDOK Locatieserver (Kadaster)"),
        Kind::Census => tl!("Search results: U.S. Census Bureau (address ranges)"),
        _ => tl!("Search results © OpenStreetMap contributors"),
    }
}

/// The geocoder choice shared by both dialogs: OpenStreetMap's Nominatim, Photon, PDOK's
/// Locatieserver (the Netherlands), Census, or a server of one's own.
fn provider(app: &mut RustGisApp, ui: &mut egui::Ui) {
    if !matches!(app.dialogs.mode, "nominatim" | "photon" | "locatieserver" | "census") {
        app.dialogs.mode = "nominatim";
    }
    let census = tl!("U.S. Census (addresses)");
    let locatieserver = tl!("Locatieserver (the Netherlands)");
    egui::Grid::new("geocoder").num_columns(2).spacing(vec2(10.0, 8.0)).show(ui, |ui| {
        let input_label = ui.label(tl!("Geocoder"));
        egui::ComboBox::from_id_salt("geocoder_kind")
            .selected_text(match app.dialogs.mode {
                "photon" => "Photon",
                "locatieserver" => locatieserver,
                "census" => census,
                _ => "Nominatim",
            })
            .width(200.0)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut app.dialogs.mode, "nominatim", "Nominatim");
                ui.selectable_value(&mut app.dialogs.mode, "photon", "Photon");
                ui.selectable_value(&mut app.dialogs.mode, "locatieserver", locatieserver);
                ui.selectable_value(&mut app.dialogs.mode, "census", census);
            })
            .response
            .labelled_by(input_label.id);
        ui.end_row();
        let input_label = ui.label(tl!("Server"));
        let hint = match app.dialogs.mode {
            "locatieserver" => tl!("PDOK's public server"),
            "census" => tl!("Census Bureau's public server"),
            _ => tl!("OpenStreetMap's public server"),
        };
        ui.add(egui::TextEdit::singleline(&mut app.dialogs.b).hint_text(hint).desired_width(280.0)).labelled_by(input_label.id);
        ui.end_row();
    });
    if app.dialogs.mode == "census" {
        ui.label(tl!("Street addresses only; positions are calculated along address ranges."));
        #[cfg(target_arch = "wasm32")]
        ui.label(tl!("In the web app, give a CORS-enabled proxy server; direct Census access needs the desktop app or CLI."));
    }
}

/// Geocode Addresses: a table or layer, its address fields and the geocoder; the run goes on
/// after the dialog closes, a request at a time.
pub fn geocode(app: &mut RustGisApp, ui: &mut egui::Ui) -> bool {
    ui.label(egui::RichText::new(tl!("Turns a table's addresses into points: each row's address fields are joined with commas (such as street, city, country) and looked up. OpenStreetMap's public Nominatim and Photon take up to 100 addresses a run, one a second; Census (U.S. street addresses) takes up to 10,000, one a second; PDOK and a server of your own take more.")).weak());
    // A table is picked by its id, since names can repeat: `dialogs.flag` says the choice is a
    // table, and `dialogs.layer` then holds its id.
    let tables: Vec<(u32, String)> = app.session.project.tables.iter().map(|t| (t.id, t.name.clone())).collect();
    let layers: Vec<String> = app.session.map().layers.iter().filter(|l| !l.is_raster()).map(|l| l.name.clone()).collect();
    if app.dialogs.layer.is_empty() {
        match tables.first() {
            Some((id, _)) => (app.dialogs.layer, app.dialogs.flag) = (id.to_string(), true),
            None => app.dialogs.layer = layers.first().cloned().unwrap_or_default(),
        }
    }
    let table = if app.dialogs.flag { app.dialogs.layer.parse::<u32>().ok() } else { None };
    let shown = match table {
        Some(id) => tables.iter().find(|(i, _)| *i == id).map(|(_, n)| n.clone()).unwrap_or_default(),
        None => app.dialogs.layer.clone(),
    };
    egui::Grid::new("geocode").num_columns(2).spacing(vec2(10.0, 8.0)).show(ui, |ui| {
        let input_label = ui.label(tl!("Table or layer"));
        egui::ComboBox::from_id_salt("geocode_source")
            .selected_text(crate::i18n::shaped(&shown))
            .width(280.0)
            .show_ui(ui, |ui| {
                for (id, n) in &tables {
                    if ui.selectable_label(table == Some(*id), crate::i18n::shaped(n)).clicked() {
                        (app.dialogs.layer, app.dialogs.flag) = (id.to_string(), true);
                    }
                }
                for n in &layers {
                    if ui.selectable_label(table.is_none() && app.dialogs.layer == *n, crate::i18n::shaped(n)).clicked() {
                        (app.dialogs.layer, app.dialogs.flag) = (n.clone(), false);
                    }
                }
            })
            .response
            .labelled_by(input_label.id);
        ui.end_row();
        let input_label = ui.label(tl!("Address fields"));
        ui.add(egui::TextEdit::singleline(&mut app.dialogs.a).hint_text(tl!("street, city, country")).desired_width(280.0))
            .labelled_by(input_label.id);
        ui.end_row();
    });
    provider(app, ui);
    if app.ui.geocode.job.is_some() {
        ui.label(egui::RichText::new(tl!("Another run is under way.")).weak());
    }
    crate::dialogs::buttons(app, ui, "Geocode", |app| {
        if app.ui.geocode.job.is_some() {
            return Err(tl!("Another run is under way.").to_string());
        }
        let mut params = json!({"address": app.dialogs.a.trim(), "provider": app.dialogs.mode});
        match table {
            Some(id) => params["table"] = json!(id),
            None => params["layer"] = json!(app.dialogs.layer),
        }
        if !app.dialogs.b.trim().is_empty() {
            params["url"] = json!(app.dialogs.b.trim());
        }
        let g = Geocoder::new(Some(app.dialogs.mode), Some(app.dialogs.b.as_str())).map_err(ui_error)?;
        g.check_fetch().map_err(ui_error)?;
        let (_, queue) = rustgis_engine::cmd::geocode::addresses(&app.session, &params)?;
        if queue.is_empty() {
            return Err(tl!("The address fields are empty in every row.").to_string());
        }
        rustgis_engine::cmd::geocode::check_batch(&g, queue.len())?;
        app.session.notify(i18n::fmt("Geocoding {n} addresses…", &[("n", &queue.len().to_string())]), false);
        app.ui.geocode.job = Some(Job {
            from: AskedIn::now(app),
            g,
            params,
            queue,
            next: 0,
            found: Map::new(),
            waiting: None,
            failed: 0,
            in_a_row: 0,
            error: None,
            skipped: 0,
            limited: 0,
        });
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The requests a test's geocoder got, and the callbacks still waiting for an answer.
    #[derive(Clone, Default)]
    struct Held(std::sync::Arc<std::sync::Mutex<(Vec<String>, Vec<cache::Done>)>>);

    /// Answers what is still held, so no download stays counted as under way for later tests.
    /// Declare it after the app and the fetcher's turn, so it drops before them.
    impl Drop for Held {
        fn drop(&mut self) {
            let waiting = std::mem::take(&mut self.0.lock().unwrap_or_else(|e| e.into_inner()).1);
            for done in waiting {
                done(Err("the test ended".into()));
            }
        }
    }

    /// Holds every request instead of sending it (while [`crate::fetching::turn`] is held).
    fn hold_requests() -> Held {
        let held = Held::default();
        let got = held.0.clone();
        cache::set_fetcher(move |url, done| {
            let mut got = got.lock().unwrap();
            got.0.push(cache::split_download_limit(&url).0.to_string());
            got.1.push(done);
        });
        held
    }

    fn requests(held: &Held) -> usize {
        held.0.lock().unwrap().0.len()
    }

    #[test]
    fn another_geocoders_batch_does_not_postpone_find_address() {
        let _turn = crate::fetching::turn();
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let held = hold_requests();
        // A PDOK or own-server batch sent a moment ago.
        app.ui.geocode.sent = Some(Instant::now());
        find_address(&mut app, Coord::new(2.0, 48.0));
        poll(&mut app, &egui::Context::default());
        assert_eq!(requests(&held), 1);
    }

    #[test]
    fn find_address_waits_for_the_request_of_a_project_since_replaced() {
        let _turn = crate::fetching::turn();
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let held = hold_requests();
        let ctx = egui::Context::default();
        find_address(&mut app, Coord::new(2.0, 48.0));
        poll(&mut app, &ctx);
        app.session.opened += 1;
        poll(&mut app, &ctx);
        find_address(&mut app, Coord::new(3.0, 48.0));
        // The pacing interval is over: only the unanswered request holds the next one back.
        app.ui.geocode.nominatim.sent = Some(Instant::now() - std::time::Duration::from_secs(2));
        poll(&mut app, &ctx);
        assert_eq!(requests(&held), 1, "one request at a time");
        let first = held.0.lock().unwrap().1.remove(0);
        first(Ok(b"{}".to_vec()));
        poll(&mut app, &ctx);
        assert_eq!(requests(&held), 2);
    }

    #[test]
    fn find_address_waits_its_turn_after_find_place() {
        use egui_kittest::kittest::Queryable;
        let _turn = crate::fetching::turn();
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.dialogs.open("findPlace", &app.session).unwrap();
        app.dialogs.a = "Paris".into();
        let mut h = egui_kittest::Harness::builder().build_ui_state(
            |ui, app: &mut RustGisApp| {
                find_place(app, ui);
            },
            app,
        );
        let held = hold_requests();
        h.step();
        h.get_by_label("Search").click();
        h.step();
        assert_eq!(requests(&held), 1);
        find_address(h.state_mut(), Coord::new(2.0, 48.0));
        poll(h.state_mut(), &egui::Context::default());
        assert_eq!(requests(&held), 1, "Find Place's request is still unanswered");
    }

    #[test]
    fn a_lookup_behind_another_waits_its_turn() {
        let _turn = crate::fetching::turn();
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let held = hold_requests();
        let g = Geocoder::new(None, None).unwrap();
        find_address(&mut app, Coord::new(2.0, 48.0));
        poll(&mut app, &egui::Context::default());
        // What Find Place, the search box and Directions send through; the first is given up.
        drop(fetch(&mut app.ui.geocode.nominatim, &g, &g.url("given up", 1)));
        let _wanted = fetch(&mut app.ui.geocode.nominatim, &g, &g.url("wanted", 1));
        assert_eq!(requests(&held), 1, "one at a time");
        let done = held.0.lock().unwrap().1.remove(0);
        done(Ok(br#"{"error":"Unable to geocode"}"#.to_vec()));
        poll(&mut app, &egui::Context::default());
        assert_eq!(requests(&held), 1, "and a second apart");
        app.ui.geocode.nominatim.sent = Some(Instant::now() - std::time::Duration::from_secs(2));
        poll(&mut app, &egui::Context::default());
        assert_eq!(requests(&held), 2);
        assert!(held.0.lock().unwrap().0[1].contains("q=wanted"));
    }

    #[test]
    fn find_address_keeps_its_place_in_the_queue() {
        let _turn = crate::fetching::turn();
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let held = hold_requests();
        let g = Geocoder::new(None, None).unwrap();
        let _first = fetch(&mut app.ui.geocode.nominatim, &g, &g.url("first", 1));
        find_address(&mut app, Coord::new(2.0, 48.0));
        let _later = fetch(&mut app.ui.geocode.nominatim, &g, &g.url("later", 1));
        let next = |app: &mut RustGisApp| {
            let done = held.0.lock().unwrap().1.remove(0);
            done(Ok(b"[]".to_vec()));
            app.ui.geocode.nominatim.sent = Some(Instant::now() - std::time::Duration::from_secs(2));
            poll(app, &egui::Context::default());
            held.0.lock().unwrap().0.last().unwrap().clone()
        };
        let second = next(&mut app);
        assert!(second.contains("/reverse?"), "asked before the later search: {second}");
        // One still queued when another project opens is never sent.
        find_address(&mut app, Coord::new(3.0, 48.0));
        app.session.opened += 1;
        let third = next(&mut app);
        assert!(third.contains("q=later"), "{third}");
        let done = held.0.lock().unwrap().1.remove(0);
        done(Ok(b"[]".to_vec()));
        app.ui.geocode.nominatim.sent = Some(Instant::now() - std::time::Duration::from_secs(2));
        poll(&mut app, &egui::Context::default());
        assert_eq!(requests(&held), 3, "the replaced project's point stays here");
    }

    #[test]
    fn an_unanswered_request_is_given_up_so_the_next_can_go() {
        let _turn = crate::fetching::turn();
        // Takes the connection and never answers.
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut nominatim = Nominatim { timeout: Some(std::time::Duration::from_millis(200)), ..Nominatim::default() };
        let slot = Answer::default();
        nominatim.send(&format!("http://{}/reverse", silent.local_addr().unwrap()), slot.clone());
        cache::wait(std::time::Duration::from_secs(10));
        assert!(matches!(take(&slot), Some(Err(_))), "given up");
        nominatim.sent = None;
        assert!(nominatim.ready());
    }

    /// The actual status bar owns Cancel, even when the original dialog is closed. A late
    /// network answer cannot resume the cancelled job or install its partial output.
    #[test]
    fn cancel_geocoding_from_the_status_bar_ignores_a_late_answer() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let slot = Answer::default();
        app.ui.geocode.sent = Some(Instant::now() - std::time::Duration::from_secs(2));
        app.ui.geocode.job = Some(Job {
            from: AskedIn::now(&app),
            g: Geocoder::new(Some("census"), None).unwrap(),
            params: json!({"provider":"census", "table":"addresses", "address":"address"}),
            queue: vec!["first".into(), "second".into()],
            next: 1,
            found: Map::new(),
            waiting: Some(("first".into(), slot.clone())),
            failed: 0,
            in_a_row: 0,
            error: None,
            skipped: 0,
            limited: 0,
        });
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1480.0, 900.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.step();
        assert!(h.query_by_label("Geocoding…").is_some());
        assert!(h.query_by_label("0 / 2").is_some());
        h.get_by_label("Cancel").click();
        h.step();
        assert!(h.state().ui.geocode.job.is_none());
        assert!(h.state().ui.geocode.cancelled.is_some());
        let sent = h.state().ui.geocode.sent;
        // Restart before the cancelled download answers: even after its pacing interval,
        // a new batch must not put a second request on the wire.
        let from = AskedIn::now(h.state());
        h.state_mut().ui.geocode.job = Some(Job {
            from,
            g: Geocoder::new(Some("census"), Some("http://127.0.0.1:1")).unwrap(),
            params: json!({"provider":"census", "table":"addresses", "address":"address"}),
            queue: vec!["third".into()],
            next: 0,
            found: Map::new(),
            waiting: None,
            failed: 0,
            in_a_row: 0,
            error: None,
            skipped: 0,
            limited: 0,
        });
        h.step();
        let restart = h.state().ui.geocode.job.as_ref().unwrap();
        assert_eq!(restart.next, 0);
        assert!(restart.waiting.is_none());
        assert_eq!(h.state().ui.geocode.sent, sent, "restarting preserves the last send time");
        // Cancelling a run which has not sent anything must retain the older download.
        h.get_by_label("Cancel").click();
        h.step();
        assert!(h.state().ui.geocode.cancelled.is_some());
        *slot.lock().unwrap() = Some(Ok(br#"{"result":{"addressMatches":[{"coordinates":{"x":-77,"y":38}}]}}"#.to_vec()));
        h.step();
        assert!(h.state().ui.geocode.job.is_none());
        assert!(h.state().ui.geocode.cancelled.is_none());
        assert_eq!(h.state().ui.geocode.sent, sent);
        assert!(h.state().session.map().layers.is_empty());
        assert!(h.state().session.notices.iter().any(|n| n.text.contains("Geocoding cancelled")));
    }

    /// A geocoding run adds its points to the project and map it was started on, or says why
    /// not; another project opened stops it before its next address is sent (#5697).
    #[test]
    fn geocoding_is_not_added_to_another_project_or_map() {
        for switch in ["none", "map", "project"] {
            let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
            app.run("layer.addDataText", json!({"fileName":"addresses.csv", "text":"address\nA\nB\n"})).unwrap();
            app.run("map.new", json!({"name": "Other"})).unwrap();
            app.session.project.active_map = 0;
            let p = json!({"matchedAddress":"A", "coordinates":{"x":-77.0,"y":38.0}});
            let slot = Answer::default();
            // The last answer is in, except where the project is replaced with one still to send.
            let next = if switch == "project" { 1 } else { 2 };
            app.ui.geocode.job = Some(Job {
                from: AskedIn::now(&app),
                g: Geocoder::new(Some("census"), Some("http://127.0.0.1:1")).unwrap(),
                params: json!({"provider":"census", "table":"addresses", "address":"address"}),
                queue: vec!["A".into(), "B".into()],
                next,
                found: Map::new(),
                waiting: Some(("A".into(), slot.clone())),
                failed: if switch == "project" { 1 } else { 0 },
                in_a_row: 0,
                error: None,
                skipped: if switch == "project" { 2 } else { 0 },
                limited: if switch == "project" { 3 } else { 0 },
            });
            match switch {
                "map" => app.session.project.active_map = 1,
                "project" => {
                    app.run("project.new", Value::Null).unwrap();
                }
                _ => {}
            }
            if switch != "project" {
                *slot.lock().unwrap() = Some(Ok(serde_json::to_vec(&json!({"result":{"addressMatches":[p]}})).unwrap()));
            }
            let layers = |app: &RustGisApp| app.session.project.maps.iter().map(|m| m.layers.len()).sum::<usize>();
            let had = layers(&app);
            let mark = app.session.notice_mark();
            poll(&mut app, &egui::Context::default());
            let said: Vec<&str> = app.session.notices_since(mark).iter().map(|n| n.text.as_str()).collect();
            assert!(app.ui.geocode.job.is_none(), "{switch}: {said:?}");
            match switch {
                "none" => {
                    // B was sent and no answer is in for it, so the points leave it out.
                    assert!(said.len() == 1 && said[0].starts_with("1 of 2 rows have no answer"), "{said:?}");
                    assert_eq!(layers(&app), had + 1);
                }
                "map" => {
                    assert_eq!(said, ["Geocoding finished with another map in view, so no points were added (places found: 1)"]);
                    assert_eq!(layers(&app), had);
                }
                _ => {
                    assert_eq!(said.len(), 4, "{said:?}");
                    assert_eq!(said[0], skipped(2));
                    assert!(said[1].starts_with("3 additional geocoding candidates"), "{said:?}");
                    assert!(said[2].starts_with("1 addresses couldn't be looked up"), "{said:?}");
                    assert_eq!(
                        said[3],
                        "Geocoding stopped: another project was opened, so no points were added (places found: 0, addresses not looked up: 2)"
                    );
                    let coded = app.session.notices_since(mark).iter().filter(|n| n.loss().is_some()).count();
                    assert_eq!(coded, 1, "the skipped places carry their loss code");
                    assert_eq!(layers(&app), had);
                    assert!(app.ui.geocode.cancelled.is_some(), "the request on the wire is waited out");
                }
            }
        }
    }

    /// An answer that came in before the run was stopped is counted, not said as not looked up.
    #[test]
    fn a_stopped_geocoding_run_counts_an_answer_already_in() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let p = json!({"matchedAddress":"A", "coordinates":{"x":-77.0,"y":38.0}});
        let slot = Answer::default();
        *slot.lock().unwrap() = Some(Ok(serde_json::to_vec(&json!({"result":{"addressMatches":[p]}})).unwrap()));
        app.ui.geocode.job = Some(Job {
            from: AskedIn::now(&app),
            g: Geocoder::new(Some("census"), None).unwrap(),
            params: json!({"provider":"census", "table":"addresses", "address":"address"}),
            queue: vec!["A".into()],
            next: 1,
            found: Map::new(),
            waiting: Some(("A".into(), slot)),
            failed: 0,
            in_a_row: 0,
            error: None,
            skipped: 0,
            limited: 0,
        });
        app.run("project.new", Value::Null).unwrap();
        let mark = app.session.notice_mark();
        poll(&mut app, &egui::Context::default());
        let said: Vec<&str> = app.session.notices_since(mark).iter().map(|n| n.text.as_str()).collect();
        assert_eq!(
            said,
            ["Geocoding stopped: another project was opened, so no points were added (places found: 1, addresses not looked up: 0)"]
        );
        assert!(app.ui.geocode.cancelled.is_none(), "nothing is left to wait out");
    }

    /// Stopped by another project as a third refusal comes in: the addresses never sent are said
    /// as not looked up, not as failed.
    #[test]
    fn a_stopped_geocoding_run_does_not_count_unsent_addresses_as_failed() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let slot = Answer::default();
        *slot.lock().unwrap() = Some(Err("offline".to_string()));
        app.ui.geocode.job = Some(Job {
            from: AskedIn::now(&app),
            g: Geocoder::new(Some("census"), None).unwrap(),
            params: json!({"provider":"census", "table":"addresses", "address":"address"}),
            queue: ["A", "B", "C", "D", "E"].map(String::from).to_vec(),
            next: 3,
            found: Map::new(),
            waiting: Some(("C".into(), slot)),
            failed: 2,
            in_a_row: 2,
            error: None,
            skipped: 0,
            limited: 0,
        });
        app.run("project.new", Value::Null).unwrap();
        let mark = app.session.notice_mark();
        poll(&mut app, &egui::Context::default());
        let said: Vec<&str> = app.session.notices_since(mark).iter().map(|n| n.text.as_str()).collect();
        assert!(said[0].starts_with("3 addresses couldn't be looked up"), "{said:?}");
        assert_eq!(
            said[1],
            "Geocoding stopped: another project was opened, so no points were added (places found: 0, addresses not looked up: 2)"
        );
    }

    /// A Census search can return more candidates than requested. Report both the UI limit
    /// and the parser's safety cap; a clean one-result answer has no such notice.
    #[test]
    fn census_search_reports_candidates_withheld_by_its_limit() {
        for count in [1, 25] {
            let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
            let p = json!({"matchedAddress":"address", "coordinates":{"x":-77.0,"y":38.0}});
            let response = json!({"result":{"addressMatches":vec![p;count]}});
            let slot = Answer::default();
            *slot.lock().unwrap() = Some(Ok(serde_json::to_vec(&response).unwrap()));
            app.dialogs.open("findPlace", &app.session).unwrap();
            app.ui.geocode.search = Some((Geocoder::new(Some("census"), None).unwrap(), slot));
            poll(&mut app, &egui::Context::default());
            assert_eq!(app.ui.geocode.places.len(), count.min(8));
            if count == 1 {
                assert!(app.session.notices.is_empty());
            } else {
                assert_eq!(app.session.notices.len(), 1);
                assert_eq!(app.session.notices[0].text, "Search candidates not shown: 17 (limit 8).");
            }
        }
    }

    /// Batch runs report all alternatives omitted, including the parser cap, and keep the
    /// first candidate. A single match produces no omission notice.
    #[test]
    fn census_batch_geocoding_reports_unused_candidates() {
        for count in [1, 3, 25] {
            let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
            app.run("layer.addDataText", json!({"fileName":"addresses.csv", "text":"address\nA\n"})).unwrap();
            let p = json!({"matchedAddress":"A", "coordinates":{"x":-77.0,"y":38.0}});
            let slot = Answer::default();
            *slot.lock().unwrap() = Some(Ok(serde_json::to_vec(&json!({"result":{"addressMatches":vec![p;count]}})).unwrap()));
            app.ui.geocode.job = Some(Job {
                from: AskedIn::now(&app),
                g: Geocoder::new(Some("census"), None).unwrap(),
                params: json!({"provider":"census", "table":"addresses", "address":"address"}),
                queue: vec!["A".into()],
                next: 1,
                found: Map::new(),
                waiting: Some(("A".into(), slot)),
                failed: 0,
                in_a_row: 0,
                error: None,
                skipped: 0,
                limited: 0,
            });
            let mark = app.session.notice_mark();
            poll(&mut app, &egui::Context::default());
            assert!(app.ui.geocode.job.is_none());
            assert_eq!(app.session.map().layers.len(), 1);
            let notices = app.session.notices_since(mark);
            if count == 1 {
                assert!(notices.is_empty(), "{notices:?}");
            } else {
                assert_eq!(notices.len(), 1);
                assert_eq!(
                    notices[0].text,
                    format!("{} additional geocoding candidates were not used; the first match was kept for each address.", count - 1)
                );
            }
        }
    }

    /// The credit under the places is the geocoder's that found them, not the one picked since.
    #[test]
    fn the_credit_follows_the_places_not_the_picked_geocoder() {
        let place = Place { name: "Damrak 1".into(), lon: 4.9, lat: 52.4, bbox: None };
        let osm = tl!("Search results © OpenStreetMap contributors");
        let pdok = tl!("Search results: PDOK Locatieserver (Kadaster)");
        let mut st = State { places: vec![place], found_by: Some(Kind::Nominatim), ..State::default() };
        assert_eq!(attribution(&st, "locatieserver"), osm);
        st.found_by = Some(Kind::Locatieserver);
        assert_eq!(attribution(&st, "nominatim"), pdok);
        assert_eq!(attribution(&st, "locatieserver"), pdok);
        st.found_by = Some(Kind::Census);
        let census = tl!("Search results: U.S. Census Bureau (address ranges)");
        assert_eq!(attribution(&st, "nominatim"), census);
        // No places shown: the picked geocoder's.
        st.places.clear();
        assert_eq!(attribution(&st, "nominatim"), osm);
        assert_eq!(attribution(&st, "locatieserver"), pdok);
        assert_eq!(attribution(&st, "census"), census);
    }

    /// Enter in the place box searches, as Search does, and leaves the box ready to type in;
    /// pressed again while that search is out, it starts no other (#5940).
    #[test]
    fn enter_in_the_place_box_searches() {
        let mut h = egui_kittest::Harness::builder().with_size(vec2(600.0, 500.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                find_place(app, ui);
            },
            RustGisApp::with_sample(),
        );
        let app = h.state_mut();
        app.dialogs.open("findPlace", &app.session).unwrap();
        app.dialogs.a = "Paris".into();
        // Nothing listens here: no request leaves the machine.
        app.dialogs.b = "http://127.0.0.1:1".into();
        h.step();
        h.step();
        h.key_press(egui::Key::Enter);
        h.step();
        let first = h.state().ui.geocode.search.as_ref().map(|(_, slot)| slot.clone()).expect("Enter searched");
        assert!(h.state().ui.geocode.searching);
        h.step();
        h.event(egui::Event::Text("x".into()));
        h.step();
        assert!(h.state().dialogs.a.contains('x'), "the place box keeps the focus: {}", h.state().dialogs.a);
        h.key_press(egui::Key::Enter);
        h.step();
        let now = h.state().ui.geocode.search.as_ref().map(|(_, slot)| slot.clone()).unwrap();
        assert!(std::sync::Arc::ptr_eq(&first, &now), "a search is already out");
    }

    /// A search's places land with the kind of geocoder that found them.
    #[test]
    fn a_search_records_the_geocoder_that_found_its_places() {
        let mut app = RustGisApp::with_sample();
        let slot: Answer = Slot::default();
        *slot.lock().unwrap() = Some(Ok(br#"[{"display_name":"Damrak, Amsterdam","lat":"52.37","lon":"4.89"}]"#.to_vec()));
        app.dialogs.open("findPlace", &app.session).unwrap();
        app.ui.geocode.search = Some((Geocoder::new(Some("nominatim"), None).unwrap(), slot));
        app.dialogs.mode = "locatieserver";
        poll(&mut app, &egui::Context::default());
        assert_eq!(app.ui.geocode.places.len(), 1);
        assert_eq!(app.ui.geocode.found_by, Some(Kind::Nominatim));
        assert_eq!(attribution(&app.ui.geocode, app.dialogs.mode), tl!("Search results © OpenStreetMap contributors"));
    }

    /// A search whose Find Place was closed writes nothing into another dialog open when it lands:
    /// no "No place found", no cleared message, no places; what it dropped is still said. A Find
    /// Place open by then, even opened again, shows it (#5695).
    #[test]
    fn a_search_answers_only_in_find_place() {
        let answer = |body: &[u8]| -> Answer {
            let slot: Answer = Slot::default();
            *slot.lock().unwrap() = Some(Ok(body.to_vec()));
            slot
        };
        let none = b"[]";
        // One place without a position: a Find Place says it was dropped (DroppedFeature).
        let found = br#"[{"display_name":"Damrak, Amsterdam","lat":"52.37","lon":"4.89"},{"display_name":"Nowhere"}]"#;
        let search = |app: &mut RustGisApp, body: &[u8]| {
            app.ui.geocode.search = Some((Geocoder::new(Some("nominatim"), None).unwrap(), answer(body)));
            app.ui.geocode.searching = true;
        };
        // Nine places: one past the eight listed.
        let place = r#"{"display_name":"Damrak, Amsterdam","lat":"52.37","lon":"4.89"}"#;
        let many = format!("[{}]", [place; 9].join(","));
        let dropped = Some(rustgis_engine::data::loss::LossCode::DroppedFeature);
        let said = |app: &RustGisApp, mark| app.session.notices_since(mark).iter().map(|n| (n.loss(), n.text.clone())).collect::<Vec<_>>();
        let cut = (None, "Search candidates not shown: 1 (limit 8).".to_string());
        for (body, expected) in [(&none[..], vec![]), (&found[..], vec![(dropped, skipped(1))]), (many.as_bytes(), vec![cut])] {
            let mut app = RustGisApp::with_sample();
            app.dialogs.open("findPlace", &app.session).unwrap();
            search(&mut app, body);
            app.dialogs.open("goToXY", &app.session).unwrap();
            app.dialogs.error = Some("its own".into());
            let mark = app.session.notice_mark();
            poll(&mut app, &egui::Context::default());
            assert_eq!(app.dialogs.error.as_deref(), Some("its own"));
            assert!(app.ui.geocode.places.is_empty());
            assert!(app.ui.geocode.search.is_none() && !app.ui.geocode.searching);
            assert_eq!(said(&app, mark), expected);
        }
        // Find Place opened again (asked for again while open resets it) still gets the answer.
        let mut app = RustGisApp::with_sample();
        app.dialogs.open("findPlace", &app.session).unwrap();
        search(&mut app, none);
        app.dialogs.open("findPlace", &app.session).unwrap();
        poll(&mut app, &egui::Context::default());
        assert_eq!(app.dialogs.error.as_deref(), Some(tl!("No place found")));
        search(&mut app, found);
        let mark = app.session.notice_mark();
        poll(&mut app, &egui::Context::default());
        assert_eq!(app.ui.geocode.places.len(), 1);
        assert_eq!(app.dialogs.error, None);
        assert_eq!(said(&app, mark), vec![(dropped, skipped(1))]);
    }
}
