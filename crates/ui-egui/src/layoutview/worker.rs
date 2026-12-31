//! The page, and a panned frame's map, drawn on a thread of its own, on a copy of the maps (#3253), so a large page doesn't
//! hold the window. Only where reads run off the frame (the desktop and mobile apps).

use super::{PageKey, landings, page_failed, pan_pixmap, pan_texture, show_page};
use crate::RustGisApp;
use rustgis_engine::cmd::layout::{ElementCheck, PageMaps, Said, ViewFailed, ViewPage, check_elements, draw_view_page};
use rustgis_engine::map::layout::Layout;
use rustgis_engine::render::Pixmap;
use rustgis_engine::render::layout::PageInfo;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};

/// A page to draw. Sent to one long-lived thread: decoded pictures and charts are kept per
/// thread, and a thread per drawing would decode them again each time. The pictures' budget is the
/// process's, shared with the interface thread's own cache (`rustgis_render`'s `picture::decoded`),
/// so this thread's pictures don't add another budget beside it.
struct Job {
    preview: Option<Box<super::polygon_flow::Preview>>,
    layout: Arc<Layout>,
    copy: PageMaps,
    dpi: f64,
    info: PageInfo,
    pictures: bool,
    /// What the commands since the last drawing left it to say of their elements (#6128).
    checks: Vec<(u32, ElementCheck)>,
    diagnostics: rustgis_engine::data::diagnostics::Capture,
    ctx: egui::Context,
    reply: mpsc::Sender<Done>,
    /// Set to stop the drawing: the page asked for has changed ([`stop_stale`]).
    stop: Arc<AtomicBool>,
    /// The interface's language, which this thread's own text (a bug's message) is said in.
    language: crate::i18n::Lang,
    /// A test's drawing that panics.
    #[cfg(test)]
    panic: bool,
    /// A test's check that panics.
    #[cfg(test)]
    panic_checks: bool,
    /// A test's drawing that waits here before it draws, and then says whether it found itself
    /// stopped.
    #[cfg(test)]
    hold: Option<Held>,
}

/// Work for the thread: a page, or the map of a frame being panned.
enum Work {
    Page(Job),
    Pan(PanJob),
}

/// The map of a frame being panned ([`super::pan_pixmap`]), drawn on a copy of the maps like a page.
struct PanJob {
    layout: Arc<Layout>,
    copy: PageMaps,
    id: u32,
    size: (f64, f64, f64),
    diagnostics: rustgis_engine::data::diagnostics::Capture,
    ctx: egui::Context,
    reply: mpsc::Sender<PanDone>,
    stop: Arc<AtomicBool>,
    /// The interface's language, as a page's [`Job`] has it.
    language: crate::i18n::Lang,
    /// A test's drawing that panics.
    #[cfg(test)]
    panic: bool,
    #[cfg(test)]
    hold: Option<Held>,
}

struct PanDone {
    pixmap: Option<Pixmap>,
    /// Why it couldn't be drawn, after a bug.
    error: Option<String>,
    /// None after a bug.
    copy: Option<PageMaps>,
    crs_used: Vec<(String, String)>,
}

/// The pan's drawing under way.
struct PanFlight {
    id: u32,
    /// The layout it is of ([`Layout::instance_id`]) and its name, to say a failure by.
    pictured: u64,
    name: String,
    opened: u64,
    /// Set when the pan ends: its map isn't wanted.
    stop: Arc<AtomicBool>,
    done: mpsc::Receiver<PanDone>,
}

#[cfg(test)]
pub(super) type Held = (mpsc::Receiver<()>, Arc<AtomicBool>);

struct Done {
    drawn: Result<ViewPage, ViewFailed>,
    /// What the job's checks found, or a bug in them; none when they weren't made.
    said: Option<Result<Said, String>>,
    /// None after a bug: a copy left half drawn gives nothing back.
    copy: Option<PageMaps>,
    /// The coordinate systems the drawing asked for, as the thread notes them: said by the session
    /// ([`rustgis_engine::Session::crs_used_elsewhere`]), as when the interface's thread draws.
    crs_used: Vec<(String, String)>,
    /// It was stopped: whatever it drew is out of date.
    stopped: bool,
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
    /// Stops it ([`stop_stale`]).
    stop: Arc<AtomicBool>,
    /// A new drawing was asked for while this one ran ([`super::LayoutView::redraw`]).
    again: bool,
    /// Memory was released while it ran ([`Worker::release_memory`]).
    trimmed: bool,
    /// The job's checks, asked for again if it doesn't say them.
    checks: Vec<(u32, ElementCheck)>,
    done: mpsc::Receiver<Done>,
}

#[derive(Default)]
pub(super) struct Worker {
    /// `None` asks the thread to forget the pictures it has decoded.
    jobs: Option<mpsc::Sender<Option<Work>>>,
    flight: Option<Flight>,
    pan: Option<PanFlight>,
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
    #[cfg(test)]
    pub(super) panic_checks: bool,
    #[cfg(test)]
    pub(super) pan_panic: bool,
    #[cfg(test)]
    pub(super) hold: Option<Held>,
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
        self.stop_pan();
    }

    /// Stops the pan's drawing: the copy it drew on isn't kept, nor its map shown.
    pub(super) fn stop_pan(&self) {
        if let Some(p) = &self.pan {
            p.stop.store(true, Ordering::Relaxed);
        }
    }

    /// Low memory: the copy holds the caches of hidden layers the session has just cleared, so it
    /// goes, and the drawing under way is cleared again where it lands.
    pub(super) fn release_memory(&mut self) {
        self.copy = None;
        if let Some(f) = &mut self.flight {
            f.trimmed = true;
        }
        self.stop_pan();
        // The pictures the thread decoded are its own: the session's release doesn't reach them.
        self.let_pictures_go();
    }

    /// Lets go the copy of the maps, and the pictures the thread has decoded once it is done with
    /// what it draws.
    pub(super) fn forget(&mut self) {
        self.copy = None;
        // A pan still drawing holds a copy of the maps too: it is stopped, and its handle kept until
        // it lands ([`release`] takes it), so no page is drawn beside its copy.
        self.stop_pan();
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
    fn thread(&mut self) -> std::io::Result<&mpsc::Sender<Option<Work>>> {
        #[cfg(test)]
        if self.refuse {
            return Err(std::io::Error::other("refused"));
        }
        if self.jobs.is_none() {
            let (tx, rx) = mpsc::channel::<Option<Work>>();
            std::thread::Builder::new()
                .name("Layout page".into())
                .spawn(move || rustgis_engine::data::raster::crs::on_worker(|| run(rx)))?;
            self.jobs = Some(tx);
        }
        self.jobs.as_ref().ok_or_else(|| std::io::Error::other("no thread"))
    }
}

/// The thread's loop. A drawing out of date (the page edited, zoomed, another layout's or another
/// project's) is stopped ([`stop_stale`]): the renderer and the reads it waits for look at its flag,
/// and what it drew is thrown away. A step with no look (a picture, one feature's path) runs to
/// its end first, so the next drawing starts only then.
fn run(jobs: mpsc::Receiver<Option<Work>>) {
    for work in jobs {
        let job = match work {
            Some(Work::Page(job)) => Some(job),
            Some(Work::Pan(job)) => {
                pan(job);
                continue;
            }
            None => None,
        };
        let Some(Job {
            preview,
            layout,
            mut copy,
            dpi,
            info,
            pictures,
            checks,
            diagnostics,
            ctx,
            reply,
            stop,
            language,
            #[cfg(test)]
            panic,
            #[cfg(test)]
            panic_checks,
            #[cfg(test)]
            hold,
        }) = job
        else {
            // A bug here goes to the crash log, and the thread goes on.
            let _ = std::panic::catch_unwind(rustgis_engine::render::forget_decoded_pictures);
            continue;
        };
        crate::i18n::set_current(language);
        let _diagnostics = diagnostics.enter();
        let _frames = rustgis_engine::render::cancel::install(stop.clone());
        let _reads = rustgis_engine::data::progress::also_stop_when(stop.clone());
        let drawn = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            #[cfg(test)]
            {
                if let Some((hold, seen)) = hold {
                    let _ = hold.recv();
                    seen.store(
                        rustgis_engine::render::cancel::requested() && rustgis_engine::data::progress::check().is_err(),
                        Ordering::Relaxed,
                    );
                }
                assert!(!panic, "a bug in drawing, said in {}", crate::i18n::current().code());
            }
            let (mut page, maps) = copy.for_page(&layout);
            super::polygon_flow::apply(&mut page, preview);
            draw_view_page(&page, maps, dpi, &info, pictures)
        }));
        // After the page, which keeps what they read; one that can't be drawn still has them. Apart
        // from it, so that a bug in one is no reason to lose the other.
        let said = (drawn.is_ok() && !checks.is_empty() && !stop.load(Ordering::Relaxed)).then(|| {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                #[cfg(test)]
                assert!(!panic_checks, "a bug in a check");
                let (page, maps) = copy.for_page(&layout);
                check_elements(&page, maps, &checks)
            }))
            .map_err(|payload| crate::bug_raw(crate::tl_raw!("Layout view"), payload.as_ref()))
        });
        let crs_used = rustgis_engine::data::raster::crs::take_used();
        // Its conversions are noted for this thread alone ([`on_worker`]), and nothing here says them.
        let _ = rustgis_engine::data::raster::crs::take_converted();
        let stopped = stop.load(Ordering::Relaxed);
        let done = match drawn {
            // (A bug in a check may leave the copy half read.)
            Ok(drawn) => Done { drawn, copy: (!matches!(said, Some(Err(_)))).then_some(copy), said, crs_used, stopped },
            Err(payload) => {
                // In the interface's language, and in logical order: [`say_not_drawn`] puts the
                // message it is said in into display form.
                let error = crate::bug_raw(crate::tl_raw!("Layout view"), payload.as_ref());
                Done {
                    drawn: Err(ViewFailed { error, text_losses: Vec::new(), text_note: None }),
                    said: None,
                    copy: None,
                    crs_used,
                    stopped,
                }
            }
        };
        // The view may be gone: nothing to tell then.
        let _ = reply.send(done);
        ctx.request_repaint();
    }
}

/// Draws a pan's map on the thread's copy.
fn pan(job: PanJob) {
    let PanJob {
        layout,
        mut copy,
        id,
        size,
        diagnostics,
        ctx,
        reply,
        stop,
        language,
        #[cfg(test)]
        panic,
        #[cfg(test)]
        hold,
    } = job;
    crate::i18n::set_current(language);
    let _diagnostics = diagnostics.enter();
    let _frames = rustgis_engine::render::cancel::install(stop.clone());
    let _reads = rustgis_engine::data::progress::also_stop_when(stop);
    let drawn = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        #[cfg(test)]
        {
            if let Some((hold, _)) = hold {
                let _ = hold.recv();
            }
            assert!(!panic, "a bug in drawing a pan, said in {}", crate::i18n::current().code());
        }
        let (page, maps) = copy.for_page(&layout);
        pan_pixmap(&page, maps, id, size)
    }));
    let crs_used = rustgis_engine::data::raster::crs::take_used();
    let _ = rustgis_engine::data::raster::crs::take_converted();
    let done = match drawn {
        Ok(pixmap) => PanDone { pixmap, error: None, copy: Some(copy), crs_used },
        Err(payload) => {
            // The page slides instead, and the bug is said with its incident, as a page's is.
            // In the interface's language and in logical order, as a page's ([`run`]).
            let error = crate::bug_raw(crate::tl_raw!("Layout view"), payload.as_ref());
            PanDone { pixmap: None, error: Some(error), copy: None, crs_used }
        }
    };
    let _ = reply.send(done);
    ctx.request_repaint();
}

/// Starts drawing the map of frame `id` for a pan on the thread, from a copy of the maps. False
/// when there is no thread, as for a page ([`start`]): the caller draws it itself.
pub(super) fn start_pan(app: &mut RustGisApp, ctx: &egui::Context, layout: &Arc<Layout>, id: u32, size: (f64, f64, f64)) -> bool {
    if !app.reads_off_frame || cfg!(target_arch = "wasm32") || app.layout.worker.refused {
        return false;
    }
    let Some(jobs) = thread_or_refuse(app) else { return false };
    let kept = app.layout.worker.copy.take().filter(|c| app.session.page_maps_current(c));
    let copy = kept.unwrap_or_else(|| app.session.page_maps());
    let (reply, done) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let job = PanJob {
        layout: layout.clone(),
        copy,
        id,
        size,
        diagnostics: app.session.diagnostics.capture(),
        ctx: ctx.clone(),
        reply,
        stop: stop.clone(),
        language: crate::i18n::current(),
        #[cfg(test)]
        panic: app.layout.worker.pan_panic,
        #[cfg(test)]
        hold: app.layout.worker.hold.take(),
    };
    if jobs.send(Some(Work::Pan(job))).is_err() {
        app.layout.worker.jobs = None;
        return false;
    }
    app.layout.worker.pictures_held = true;
    app.layout.worker.pan =
        Some(PanFlight { id, pictured: layout.instance_id(), name: layout.name.clone(), opened: app.session.opened, stop, done });
    true
}

/// Takes the pan's map once the thread has drawn it: what it noted goes to the live layers, and
/// the map is shown if its pan is still on. One of a pan that ended is thrown away.
pub(super) fn land_pan(app: &mut RustGisApp, ctx: &egui::Context) {
    let Some(flight) = &app.layout.worker.pan else { return };
    let done = match flight.done.try_recv() {
        Ok(done) => done,
        Err(mpsc::TryRecvError::Empty) => return,
        Err(mpsc::TryRecvError::Disconnected) => {
            app.layout.worker.jobs = None;
            let Some(flight) = app.layout.worker.pan.take() else { return };
            say_not_drawn(app, (flight.pictured, &flight.name), tl!("its drawing thread ended unexpectedly"));
            return;
        }
    };
    let Some(flight) = app.layout.worker.pan.take() else { return };
    app.session.crs_used_elsewhere.extend(done.crs_used);
    if let Some(error) = &done.error {
        say_not_drawn(app, (flight.pictured, &flight.name), error);
    }
    // Not wanted once its pan has ended, even in the frame the drag ends in: no texture is made.
    let shown = app.session.active_layout.and_then(|li| app.session.project.layouts.get(li)).map(Layout::instance_id);
    let panning = shown == Some(flight.pictured) && matches!(app.layout.drag, Some(super::Drag::PanFrame(id, _)) if id == flight.id);
    let stopped = flight.stop.load(Ordering::Relaxed) || flight.opened != app.session.opened || !panning;
    // Stopped under a pan still on (a redraw, low memory): the preview is asked for again.
    if stopped && panning {
        app.layout.pan_preview = None;
    }
    let mut copy = done.copy;
    if !stopped && let Some(copy) = &mut copy {
        app.session.land_noted(copy);
    }
    if !stopped
        && let Some(pm) = &done.pixmap
        && let Some((id, map @ None)) = &mut app.layout.pan_preview
        && *id == flight.id
    {
        *map = Some(pan_texture(ctx, pm));
    }
    // Kept for the next drawing, as a page's is, while it is still of the project as it is.
    if app.layout.worker.copy.is_none() {
        app.layout.worker.copy = copy.filter(|c| !stopped && !c.reads_in_place() && app.session.page_maps_current(c));
    }
}

/// The thread, or none when the system refuses it: said once, and pages are drawn on the
/// interface's from then on.
fn thread_or_refuse(app: &mut RustGisApp) -> Option<mpsc::Sender<Option<Work>>> {
    match app.layout.worker.thread() {
        Ok(jobs) => Some(jobs.clone()),
        Err(error) => {
            app.layout.worker.refused = true;
            app.session.warn(crate::i18n::fmt(
                "Layout pages are drawn on the interface's thread, which holds the window: no thread could be started ({error}).",
                &[("error", &error.to_string())],
            ));
            None
        }
    }
}

/// Whether a pan's preview can start: not while a page is being drawn, nor a pan's (one that ended
/// included, which lands first), as each holds a copy of the maps and none is made beside it.
pub(super) fn pan_can_start(app: &RustGisApp) -> bool {
    !app.layout.worker.drawing() && app.layout.worker.pan.is_none()
}

/// A pan's map is being drawn: its copy of the maps is in use.
pub(super) fn pan_drawing(app: &RustGisApp) -> bool {
    app.layout.worker.pan.is_some()
}

/// Starts drawing the page for `key`. False when there is no thread to draw it on, which is said
/// once: the caller draws it on its own. A page refused its thread is drawn on the interface's
/// (holding the window) rather than ended with an error as other jobs are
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
    let Some(jobs) = thread_or_refuse(app) else { return false };
    let kept = app.layout.worker.copy.take().filter(|c| app.session.page_maps_current(c));
    let copy = kept.unwrap_or_else(|| app.session.page_maps());
    let checks = app.session.take_element_checks(layout.instance_id());
    let (reply, done) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let job = Job {
        preview: super::polygon_flow::preview(&app.layout, key.1, layout),
        layout: layout.clone(),
        copy,
        dpi,
        info: info.clone(),
        pictures,
        checks: checks.clone(),
        diagnostics: app.session.diagnostics.capture(),
        ctx: ctx.clone(),
        reply,
        stop: stop.clone(),
        language: crate::i18n::current(),
        #[cfg(test)]
        panic: app.layout.worker.panic,
        #[cfg(test)]
        panic_checks: app.layout.worker.panic_checks,
        #[cfg(test)]
        hold: app.layout.worker.hold.take(),
    };
    if jobs.send(Some(Work::Page(job))).is_err() {
        // The thread ended: another is started next time.
        app.layout.worker.jobs = None;
        app.session.keep_element_checks(layout.instance_id(), checks);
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
        stop,
        again: false,
        trimmed: false,
        checks,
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
            let Some(mut flight) = app.layout.worker.flight.take() else { return };
            check_again(app, &mut flight);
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
    let Some(mut flight) = app.layout.worker.flight.take() else { return };
    // The flag too: the frame may have stopped it after the thread looked, before this took its reply.
    if done.stopped || flight.stop.load(Ordering::Relaxed) {
        // The systems it asked for are still noted: a transformer it built may be kept, and the
        // next drawing not ask for it again.
        app.session.crs_used_elsewhere.extend(done.crs_used);
        match done.said {
            Some(Err(bug)) => app.session.notify(bug, true),
            _ => check_again(app, &mut flight),
        }
        // Out of date: its page isn't shown, what it noted doesn't land and its copy is let go,
        // so the next drawing starts from the layers as they are. Nor is a failure of it that isn't
        // a bug said: a real one is repeated by the next drawing, of the same layers, which says it,
        // and one the stop itself caused (a frame cut short) is no failure. A bug in it, which
        // leaves no copy, is said all the same.
        if let (Err(failed), None) = (&done.drawn, &done.copy) {
            say_not_drawn(app, (flight.pictured, &flight.name), &failed.error);
        }
        return;
    }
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
    // Of the project as it is, whether or not the page is in front; else, or after a bug in the
    // drawing, the next drawing's to say. A bug in a check is said, and the check not made again.
    match done.said {
        // (One to draw again may have read cells replaced since, which count as no edit.)
        Some(Ok(said)) if !flight.again && flight.opened == app.session.opened && flight.key.0 == app.session.revision => {
            app.session.say_element_checks(said);
        }
        Some(Err(bug)) => app.session.notify(bug, true),
        Some(Ok(_)) | None => check_again(app, &mut flight),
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

/// Leaves a drawing's checks to the next one of its layout, unless the project was replaced.
fn check_again(app: &mut RustGisApp, flight: &mut Flight) {
    if flight.opened == app.session.opened {
        app.session.keep_element_checks(flight.pictured, std::mem::take(&mut flight.checks));
    }
}

/// The layout whose page the thread draws, which says what its commands leave to it
/// ([`rustgis_engine::Session::check_elements_with_page`]): none where pages are drawn on the
/// interface's thread, and while none is shown, when a command says it itself.
pub(crate) fn checks_with(app: &RustGisApp) -> Option<u64> {
    let worker = &app.layout.worker;
    if !app.reads_off_frame || cfg!(target_arch = "wasm32") || worker.refused {
        return None;
    }
    let shown = !app.ui.backstage && (!app.mb.shown() || super::detached(app));
    app.session.active_layout.filter(|_| shown).and_then(|li| app.session.project.layouts.get(li)).map(Layout::instance_id)
}

/// Says here what waits for the page of `layout`, which isn't drawn on the thread:
/// before the page is, if it is, as a command says them.
pub(super) fn say_checks_here(app: &mut RustGisApp, layout: &Layout) {
    let checks = app.session.take_element_checks(layout.instance_id());
    if !checks.is_empty() {
        let said = app.session.on_page(layout, |page, maps| check_elements(page, maps, &checks));
        app.session.say_element_checks(said);
    }
}

/// What a page is drawn as, without the revision: its layout, size and resolution.
fn drawn_as(key: PageKey) -> (usize, [usize; 2], i64, i64, i64) {
    (key.1, key.2, key.3, key.4, key.5)
}

/// Stops the drawing under way when the page it draws is no longer the one wanted: `wanted` is the
/// layout shown ([`Layout::instance_id`]) and the key its page is now drawn for, none when no page
/// is to be drawn (a map series whose index is blocked). A drawing of another project is out of
/// date too. A revision that moved alone (a time step, an edit) doesn't stop it: it lands as the
/// picture before ([`land`]), so a page that changes faster than it draws still advances. It ends
/// at its next look at the flag; none starts before, as one drawing runs at a time.
pub(super) fn stop_stale(app: &mut RustGisApp, wanted: Option<(u64, PageKey)>) {
    // A pan of another project is out of date too.
    if let Some(p) = &app.layout.worker.pan
        && p.opened != app.session.opened
    {
        p.stop.store(true, Ordering::Relaxed);
    }
    if let Some(f) = &app.layout.worker.flight
        && (f.opened != app.session.opened || wanted.is_none_or(|(id, key)| (id, drawn_as(key)) != (f.pictured, drawn_as(f.key))))
    {
        f.stop.store(true, Ordering::Relaxed);
    }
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
        land_pan(app, ctx);
    }
    if app.session.active_layout.is_none() || (app.mb.shown() && !super::detached(app)) {
        // Nothing shows the page now, so `show` never stops its drawing: stopped here, its picture
        // doesn't land, and on return the page is drawn again unless the picture kept is still of
        // the key wanted.
        stop_stale(app, None);
        land(app, ctx, None);
        app.layout.worker.forget();
        land_pan(app, ctx);
    }
}

#[cfg(test)]
mod tests;
