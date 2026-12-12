//! The page drawn on a thread of its own, on a copy of the maps (#3253), so a large page doesn't
//! hold the window. Only where reads run off the frame (the desktop and mobile apps).

use super::{PageKey, landings, page_failed, show_page};
use crate::RustGisApp;
use rustgis_engine::cmd::layout::{PageMaps, ViewFailed, ViewPage, draw_view_page};
use rustgis_engine::map::layout::Layout;
use rustgis_engine::render::layout::PageInfo;
use std::sync::{Arc, mpsc};

/// A page to draw. Sent to one long-lived thread: decoded pictures and charts are kept per
/// thread, and a thread per drawing would decode them again each time. The pictures' budget is the
/// process's, shared with the interface thread's own cache (`rustgis_render`'s `picture::decoded`),
/// so this thread's pictures don't add another budget beside it.
struct Job {
    layout: Arc<Layout>,
    copy: PageMaps,
    dpi: f64,
    info: PageInfo,
    pictures: bool,
    diagnostics: rustgis_engine::data::diagnostics::Capture,
    ctx: egui::Context,
    reply: mpsc::Sender<Done>,
    /// A test's drawing that panics.
    #[cfg(test)]
    panic: bool,
}

struct Done {
    drawn: Result<ViewPage, ViewFailed>,
    /// None after a bug: a copy left half drawn gives nothing back.
    copy: Option<PageMaps>,
    /// The coordinate systems the drawing asked for, as the thread notes them: said by the session
    /// ([`rustgis_engine::Session::crs_used_elsewhere`]), as when the interface's thread draws.
    crs_used: Vec<(String, String)>,
}

/// The drawing under way.
struct Flight {
    key: PageKey,
    /// The layout it is of ([`Layout::instance_id`]).
    pictured: u64,
    opened: u64,
    name: String,
    landed: (u64, u64),
    started: web_time::Instant,
    /// A new drawing was asked for while this one ran ([`super::LayoutView::redraw`]).
    again: bool,
    /// Memory was released while it ran ([`Worker::release_memory`]).
    trimmed: bool,
    done: mpsc::Receiver<Done>,
}

#[derive(Default)]
pub(super) struct Worker {
    /// `None` asks the thread to forget the pictures it has decoded.
    jobs: Option<mpsc::Sender<Option<Job>>>,
    flight: Option<Flight>,
    /// The last drawing's copy, drawn on again while the project hasn't changed, so a zoom or a
    /// resize copies nothing anew. None with a layer read in place ([`PageMaps::reads_in_place`]):
    /// its rows are held only while a page is drawn.
    copy: Option<PageMaps>,
    /// The thread has drawn since it was last asked to forget its decoded pictures.
    pictures_held: bool,
    /// What was last said of why each layout (by [`Layout::instance_id`]) couldn't be drawn, without
    /// its incident reference: said again only when it changes or a drawing has succeeded since.
    pub(super) said_failures: std::collections::HashMap<u64, String>,
    /// The system refused the thread: pages are drawn on the interface's from then on.
    refused: bool,
    #[cfg(test)]
    pub(super) refuse: bool,
    #[cfg(test)]
    pub(super) panic: bool,
}

impl Worker {
    pub(super) fn drawing(&self) -> bool {
        self.flight.is_some()
    }

    /// What asks for it may have changed the live layers without moving the revision (a time
    /// step or a raster landing), so the copy goes too.
    pub(super) fn draw_again(&mut self) {
        self.copy = None;
        if let Some(f) = &mut self.flight {
            f.again = true;
        }
    }

    /// Low memory: the copy holds the caches of hidden layers the session has just cleared, so it
    /// goes, and the drawing under way is cleared again where it lands.
    pub(super) fn release_memory(&mut self) {
        self.copy = None;
        if let Some(f) = &mut self.flight {
            f.trimmed = true;
        }
        // The pictures the thread decoded are its own: the session's release doesn't reach them.
        self.let_pictures_go();
    }

    /// Lets go the copy of the maps, and the pictures the thread has decoded once it is done with
    /// what it draws.
    pub(super) fn forget(&mut self) {
        self.copy = None;
        self.let_pictures_go();
    }

    /// Asks the thread to forget the pictures it has decoded, once it has drawn.
    fn let_pictures_go(&mut self) {
        if std::mem::take(&mut self.pictures_held)
            && let Some(jobs) = &self.jobs
        {
            // A thread that ended has none left.
            let _ = jobs.send(None);
        }
    }

    /// The thread, started on first use.
    fn thread(&mut self) -> std::io::Result<&mpsc::Sender<Option<Job>>> {
        #[cfg(test)]
        if self.refuse {
            return Err(std::io::Error::other("refused"));
        }
        if self.jobs.is_none() {
            let (tx, rx) = mpsc::channel::<Option<Job>>();
            std::thread::Builder::new()
                .name("Layout page".into())
                .spawn(move || rustgis_engine::data::raster::crs::on_worker(|| run(rx)))?;
            self.jobs = Some(tx);
        }
        self.jobs.as_ref().ok_or_else(|| std::io::Error::other("no thread"))
    }
}

/// The thread's loop. Drawing a page has no Cancel check: one out of date (the page edited, zoomed
/// or another project's) runs to its end before the next starts (stopping it is #3253's next step).
fn run(jobs: mpsc::Receiver<Option<Job>>) {
    for job in jobs {
        let Some(Job {
            layout,
            mut copy,
            dpi,
            info,
            pictures,
            diagnostics,
            ctx,
            reply,
            #[cfg(test)]
            panic,
        }) = job
        else {
            // A bug here goes to the crash log, and the thread goes on.
            let _ = std::panic::catch_unwind(rustgis_engine::render::forget_decoded_pictures);
            continue;
        };
        let _diagnostics = diagnostics.enter();
        let drawn = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            #[cfg(test)]
            assert!(!panic, "a bug in drawing");
            draw_view_page(&layout, copy.maps_mut(), dpi, &info, pictures)
        }));
        let crs_used = rustgis_engine::data::raster::crs::take_used();
        // Its conversions are noted for this thread alone ([`on_worker`]), and nothing here says them.
        let _ = rustgis_engine::data::raster::crs::take_converted();
        let done = match drawn {
            Ok(drawn) => Done { drawn, copy: Some(copy), crs_used },
            Err(payload) => {
                let incident = rustgis_engine::data::incident::caught(payload.as_ref());
                let error = rustgis_engine::data::incident::message("Layout view", false, &incident.id);
                Done { drawn: Err(ViewFailed { error, text_losses: Vec::new(), text_note: None }), copy: None, crs_used }
            }
        };
        // The view may be gone: nothing to tell then.
        let _ = reply.send(done);
        ctx.request_repaint();
    }
}

/// Starts drawing the page for `key`. False when there is no thread to draw it on, which is said
/// once: the caller draws it on its own. A page refused its thread is drawn on the interface's
/// (holding the window, as `main` does) rather than ended with an error as other jobs are
/// (AGENTS.md, «Use the threads»): the page is the view itself, and none would leave it blank.
pub(super) fn start(
    app: &mut RustGisApp,
    ctx: &egui::Context,
    layout: &Arc<Layout>,
    key: PageKey,
    dpi: f64,
    info: &PageInfo,
    pictures: bool,
) -> bool {
    if !app.reads_off_frame || cfg!(target_arch = "wasm32") || app.layout.worker.refused {
        return false;
    }
    // Read before the job is sent: what lands while it draws is a reason to draw again.
    let landed = landings();
    let jobs = match app.layout.worker.thread() {
        Ok(jobs) => jobs.clone(),
        Err(error) => {
            app.layout.worker.refused = true;
            app.session.warn(crate::i18n::fmt(
                "Layout pages are drawn on the interface's thread, which holds the window: no thread could be started ({error}).",
                &[("error", &error.to_string())],
            ));
            return false;
        }
    };
    let kept = app.layout.worker.copy.take().filter(|c| app.session.page_maps_current(c));
    let copy = kept.unwrap_or_else(|| app.session.page_maps());
    let (reply, done) = mpsc::channel();
    let job = Job {
        layout: layout.clone(),
        copy,
        dpi,
        info: info.clone(),
        pictures,
        diagnostics: app.session.diagnostics.capture(),
        ctx: ctx.clone(),
        reply,
        #[cfg(test)]
        panic: app.layout.worker.panic,
    };
    if jobs.send(Some(job)).is_err() {
        // The thread ended: another is started next time.
        app.layout.worker.jobs = None;
        return false;
    }
    app.layout.worker.pictures_held = true;
    app.layout.worker.flight = Some(Flight {
        key,
        pictured: layout.instance_id(),
        opened: app.session.opened,
        name: layout.name.clone(),
        landed,
        started: web_time::Instant::now(),
        again: false,
        trimmed: false,
        done,
    });
    true
}

/// Takes the drawing that has finished, if one has: what it noted goes to the live layers, and
/// its page is shown when `shown` (the layout shown, [`Layout::instance_id`]) is still the one it
/// is of. One drawn before the project changed is shown as the picture before, saying nothing:
/// the next drawing says what holds. `shown` is none when no page is to be shown.
pub(super) fn land(app: &mut RustGisApp, ctx: &egui::Context, shown: Option<u64>) {
    let Some(flight) = &app.layout.worker.flight else { return };
    let done = match flight.done.try_recv() {
        Ok(done) => done,
        Err(mpsc::TryRecvError::Empty) => return,
        // The thread ended without an answer.
        Err(mpsc::TryRecvError::Disconnected) => {
            app.layout.worker.jobs = None;
            let Some(flight) = app.layout.worker.flight.take() else { return };
            let error = tl!("its drawing thread ended unexpectedly");
            if shown == Some(flight.pictured) {
                let failed = ViewFailed { error: error.into(), text_losses: Vec::new(), text_note: None };
                page_failed(app, ctx, (flight.pictured, &flight.name), flight.key, flight.landed, flight.started.elapsed(), failed);
            } else {
                // Not the page in front, so no picture to keep: the loss is still said.
                say_not_drawn(app, (flight.pictured, &flight.name), error);
            }
            return;
        }
    };
    let Some(flight) = app.layout.worker.flight.take() else { return };
    if done.drawn.is_ok() {
        app.layout.worker.said_failures.remove(&flight.pictured);
    }
    app.session.crs_used_elsewhere.extend(done.crs_used);
    let mut copy = done.copy;
    if let Some(copy) = &mut copy {
        app.session.land_noted(copy);
        // What it adopted back for hidden layers was cleared since it started.
        if flight.trimmed {
            app.session.release_memory();
        }
    }
    let same = shown == Some(flight.pictured) && flight.opened == app.session.opened;
    if same {
        let (key, landed) = (flight.key, flight.landed);
        if key.0 == app.session.revision {
            match done.drawn {
                Ok(drawn) => show_page(app, ctx, key.1, key, landed, flight.started, drawn),
                Err(failed) => page_failed(app, ctx, (flight.pictured, &flight.name), key, landed, flight.started.elapsed(), failed),
            }
        } else {
            // Of an earlier revision: its picture stands in until the next, a bug in it is said.
            match done.drawn {
                Ok(drawn) => {
                    super::set_texture(app, ctx, &drawn.pixmap);
                    app.layout.key = Some(key);
                }
                Err(failed) => say_not_drawn(app, (flight.pictured, &flight.name), &failed.error),
            }
        }
        if flight.again {
            app.layout.key = None;
        }
    } else if let Err(failed) = done.drawn {
        // A page not in front (behind backstage, another layout's, or of a project since replaced)
        // leaves no picture to keep, but a bug in drawing it is said, with the incident to report.
        // Not through `page_error`, which is of the page shown: it would hide the same failure of
        // another layout.
        say_not_drawn(app, (flight.pictured, &flight.name), &failed.error);
    }
    // One of an earlier revision, asked to be let go, or holding rows of its own is not kept.
    app.layout.worker.copy = copy.filter(|c| !flight.again && !flight.trimmed && !c.reads_in_place() && app.session.page_maps_current(c));
}

/// Says that a layout, given as its [`Layout::instance_id`] and the name it had when its drawing
/// started, couldn't be drawn, unless a reload changed an archive under it, which isn't a failure:
/// the page is drawn again ([`page_failed`](super::page_failed)). Said once for each layout until a
/// drawing of it succeeds. It goes by its identity, which a rename keeps, and is named as it is now.
pub(super) fn say_not_drawn(app: &mut RustGisApp, (id, name): (u64, &str), error: &str) {
    if error == rustgis_engine::render::ARCHIVE_CHANGED {
        return;
    }
    let same = super::without_incident(error);
    if app.layout.worker.said_failures.get(&id) == Some(&same) {
        return;
    }
    app.layout.worker.said_failures.insert(id, same);
    let name = app.session.project.layouts.iter().find(|l| l.instance_id() == id).map_or(name, |l| l.name.as_str()).to_string();
    let said = crate::i18n::fmt("Layout '{layout}' couldn't be drawn: {error}", &[("layout", &name), ("error", error)]);
    app.session.notify(said, true);
}

/// Once no layout page is shown (none is open, or the Model Designer covers it), lands what was
/// being drawn and lets go the copy of the maps and, once it has drawn, the thread's pictures. Project
/// backstage hides the page too, but only lands the drawing: the copy and pictures wait for its return.
pub(crate) fn release(app: &mut RustGisApp, ctx: &egui::Context) {
    // Project backstage hides the page too: a drawing that ends then is taken, not left unread.
    if app.ui.backstage && app.session.active_layout.is_some() {
        land(app, ctx, None);
    }
    if app.session.active_layout.is_none() || (app.mb.shown() && !super::detached(app)) {
        land(app, ctx, None);
        app.layout.worker.forget();
    }
}

#[cfg(test)]
mod tests;
