//! A plugin command's `cube.reduce` or `cube.trend` on a STAC collection, run by the app, reads
//! its slices off the frame (#3183), as a download the command leaves to the app does (#1202).
//!
//! The call checks its parameters and searches the collection as before, then answers
//! `{"pending": true}` and leaves the read to the app: whatever the command did is undone
//! quietly, the read runs on a thread of its own (its progress and Cancel in the status bar,
//! naming the plugin's command), and the command runs again from the start once it has landed.
//! That run's call, with the same parameters, adds what was read at once. Several in one call are
//! read one after another, and the command runs again once all have landed. Cancel, or a read that
//! failed, is that call's answer in the run again, and the plugin says it as it says any error.
//!
//! The read's thread also makes the layers (their GeoTIFFs written), and the run again adds those
//! very layers, sharing their pixels: what was read is held once, counted in what the app holds
//! ([`memory::held`]), until no command waits for it. A new read is refused when the reads waiting
//! would hold more than the memory the app plans for ([`memory::share`]), or more than
//! [`MAX_SUMMARIES`] would wait, landed ones included.
//!
//! Only a plugin's command the app runs ([`Session::run_leaving_downloads`]) leaves the read: the
//! command line, scripts, the assistant and Python wait for it, as before, and layers, bands and
//! Zarr stores, quick to read, are read where the call is made.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use rustgis_data::memory;
use rustgis_data::raster::Raster;
use rustgis_map::raster::RasterLayer;
use serde_json::{Value, json};

use crate::render::rustgis_tiles::cache;
use crate::{CmdResult, Session};

/// The most summaries plugin commands may have left to read at once, being read or landed: each
/// holds its layers until its command has run again.
pub const MAX_SUMMARIES: usize = 4;

/// The most the layers of the summaries plugin commands have left can hold together in the
/// browser, read or landed, each counted at the most its command can make
/// ([`most_output_bytes`](super::super::cube::most_output_bytes)): the browser can't tell how much
/// memory there is, so this stands in for the room the desktop measures. 512 MB, in a page that
/// can address 4 GB: two trends at their cap (about 254 MB each), or eight summaries (61 MB each).
pub const BROWSER_SUMMARY_BYTES: u64 = 512 << 20;

#[cfg(test)]
thread_local! {
    /// Tests: [`BROWSER_SUMMARY_BYTES`] and each command's most, set smaller.
    pub(crate) static BROWSER_ROOM: std::cell::Cell<Option<(u64, u64)>> = const { std::cell::Cell::new(None) };
}

/// The browser's room for summaries' layers, and the most `command`'s can hold.
fn browser_room(command: &str) -> (u64, u64) {
    #[cfg(test)]
    if let Some(room) = BROWSER_ROOM.with(std::cell::Cell::get) {
        return room;
    }
    (BROWSER_SUMMARY_BYTES, super::super::cube::most_output_bytes(command))
}

/// The key a summary's request names its command by (`{"summary": "cube.reduce", "params": …}`),
/// which no download's request has with no address.
const SUMMARY: &str = "summary";

/// What a summary's thread does: the slices read and folded, `done` counting them and `cancel`
/// stopping it between them.
type Waited = Box<dyn FnOnce(&AtomicBool, &AtomicUsize) -> Result<Vec<Raster>, String> + Send>;

/// A summary run with callbacks, where the app has no thread for it (the browser, #3883): its cube
/// built and its slices read and folded as their reads answer; `done` counting them, its plan set
/// once its cube is built, and `done` given what it made.
type Started = Box<
    dyn FnOnce(
            Arc<super::super::cube::Stop>,
            Arc<AtomicUsize>,
            Arc<super::super::cube::Planned>,
            super::super::cube::Then<super::super::cube::Ran>,
        ) + Send,
>;

/// How a summary runs: on a thread of its own, waiting for its reads, or with callbacks.
enum Run {
    Waited(Waited),
    Started(Started),
}

/// A summary (or a trend) prepared on the session: it reads nothing more of it, so it runs on any
/// thread.
pub(crate) struct Work {
    total: usize,
    dates: usize,
    /// About the bytes its layers will hold, planned before it starts.
    bytes: u64,
    run: Run,
}

impl Work {
    /// `run`, `total` steps of work, of `dates` dates, its layers holding about `bytes`.
    pub(crate) fn new(
        total: usize,
        dates: usize,
        bytes: u64,
        run: impl FnOnce(&AtomicBool, &AtomicUsize) -> Result<Vec<Raster>, String> + Send + 'static,
    ) -> Work {
        Work { total, dates, bytes, run: Run::Waited(Box::new(run)) }
    }

    /// A run with callbacks (#3883), started once the call is kept: its steps, dates and bytes
    /// known once its cube is built.
    pub(crate) fn with_callbacks(
        start: impl FnOnce(
            Arc<super::super::cube::Stop>,
            Arc<AtomicUsize>,
            Arc<super::super::cube::Planned>,
            super::super::cube::Then<super::super::cube::Ran>,
        ) + Send
        + 'static,
    ) -> Work {
        Work { total: 0, dates: 0, bytes: 0, run: Run::Started(Box::new(start)) }
    }
}

/// A summary the plugin call running now left, held until the call is kept to run again.
pub(crate) struct Left {
    n: u64,
    command: &'static str,
    work: Work,
    /// The call's request context, which the reads on the thread keep: they stop once its plugin
    /// or project is gone, and a plugin's are held to the internet as its call's are.
    still: Option<cache::Still>,
    capture: rustgis_data::diagnostics::Capture,
}

impl Left {
    /// Its request's number.
    pub(crate) fn number(&self) -> u64 {
        self.n
    }
}

/// A summary being read off the frame, shared with its thread.
#[derive(Clone)]
pub(crate) struct Reading {
    n: u64,
    command: &'static str,
    /// The plugin command it is read for.
    owner: String,
    /// Its steps, and about the bytes its layers will hold: a run with callbacks' once its cube
    /// is built.
    planned: Arc<super::super::cube::Planned>,
    stop: Arc<super::super::cube::Stop>,
    done: Arc<AtomicUsize>,
    slot: Arc<Mutex<Option<Result<Held, String>>>>,
    /// A run with callbacks not started yet: they are run one after another ([`TURN`]'s part).
    waiting: Arc<Mutex<Option<(Started, Option<cache::Still>, rustgis_data::diagnostics::Capture)>>>,
    /// Whether it is a run with callbacks that has started.
    started: Arc<AtomicBool>,
    /// Its plugin commands' count of what their summaries' layers hold ([`UrlWaits::summary_bytes`]).
    count: Arc<AtomicU64>,
}

impl Reading {
    /// Its steps (at least one; a run with callbacks' known once its cube is built).
    fn total(&self) -> usize {
        self.planned.total.load(Ordering::Relaxed).max(1)
    }

    /// Whether its layers are made (counted in [`UrlWaits::summary_bytes`] from then on).
    fn made(&self) -> bool {
        self.slot.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(Result::is_ok)
    }

    /// Whether it is a run with callbacks that has started and not yet answered.
    fn under_way_with_callbacks(&self) -> bool {
        self.started.load(Ordering::Relaxed) && self.slot.lock().unwrap_or_else(|e| e.into_inner()).is_none()
    }
}

/// What a summary made put in its `slot`, its layers made there (their GeoTIFFs written, so its
/// command's run again only adds them) and counted in what the app holds as they are put in, under
/// its lock: a new read's plan finds them there or still to come, never both (`reading_and_held`).
fn fill(slot: &Mutex<Option<Result<Held, String>>>, count: &Arc<AtomicU64>, out: Result<super::super::cube::Ran, String>) {
    let out = out.and_then(|(rasters, dates)| made(rasters).map(|(layers, bytes)| (layers, bytes, dates)));
    let mut slot = slot.lock().unwrap_or_else(|e| e.into_inner());
    *slot = Some(out.map(|(layers, bytes, dates)| Held {
        layers,
        dates,
        _holding: memory::Holding::of(bytes),
        _counted: Counted::new(count.clone(), bytes),
    }));
}

/// A run with callbacks' answer still to give: given once ([`Unanswered::give`]), or, dropped
/// ungiven (a panic in one of its steps unwinding past it), that the run failed.
struct Unanswered {
    slot: Arc<Mutex<Option<Result<Held, String>>>>,
    count: Arc<AtomicU64>,
    command: &'static str,
    answered: bool,
}

impl Unanswered {
    fn give(mut self, out: Result<super::super::cube::Ran, String>) {
        fill(&self.slot, &self.count, out);
        self.answered = true;
    }
}

impl Drop for Unanswered {
    fn drop(&mut self) {
        if !self.answered {
            fill(&self.slot, &self.count, Err(format!("{} failed unexpectedly", self.command)));
        }
    }
}

/// What a summary's thread made: its layers (with their names) and how many dates, and its part of
/// what the app holds.
pub(crate) struct Held {
    layers: Vec<(String, RasterLayer)>,
    dates: usize,
    _holding: memory::Holding,
    _counted: Counted,
}

/// A summary's layers' bytes in its plugin commands' count ([`UrlWaits::summary_bytes`]), while
/// they are held: wherever its layers are kept, they are counted once, until the last of them goes.
struct Counted {
    count: Arc<AtomicU64>,
    bytes: u64,
}

impl Counted {
    fn new(count: Arc<AtomicU64>, bytes: u64) -> Counted {
        count.fetch_add(bytes, Ordering::Relaxed);
        Counted { count, bytes }
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        let bytes = self.bytes;
        let mut n = self.count.load(Ordering::Relaxed);
        while let Err(now) = self.count.compare_exchange_weak(n, n.saturating_sub(bytes), Ordering::Relaxed, Ordering::Relaxed) {
            n = now;
        }
    }
}

/// What a summary read off the frame made, held for its command's run again, which adds those
/// layers, sharing their pixels: a run waiting again, for another read, adds them again.
#[derive(Clone)]
pub(crate) struct Summary(Arc<Held>);

impl std::fmt::Debug for Summary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Summary({} layers of {} dates)", self.0.layers.len(), self.0.dates)
    }
}

/// `rasters` as the layers a summary adds, made on its thread, and the bytes they hold.
fn made(rasters: Vec<Raster>) -> Result<(Vec<(String, RasterLayer)>, u64), String> {
    let layers = rasters.into_iter().map(super::super::cube::output_layer).collect::<Result<Vec<_>, _>>()?;
    let bytes = layers
        .iter()
        .map(|(_, l)| {
            let pixels = l
                .preview_ok("budgeting the resident allocation")
                .map_or(0, |r| r.bands.len() as u64 * u64::from(r.width) * u64::from(r.height) * 4);
            pixels + l.embedded.as_ref().map_or(0, |e| e.len() as u64)
        })
        .sum();
    Ok((layers, bytes))
}

impl Summary {
    /// Adds its layers, sharing their pixels, as its command does.
    pub(crate) fn add(&self, s: &mut Session) -> CmdResult {
        super::super::cube::add_output_layers(s, &self.0.layers, self.0.dates)
    }
}

impl PartialEq for Summary {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// A summary under way, as the status bar shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct UnderWay {
    pub id: u64,
    /// The plugin command it is read for (`plugin:<plugin>/<command>`), or the app's own command
    /// (`cube.reduce`, `cube.trend`) for a summary asked for directly in the web app (#3883).
    pub command: String,
    /// The slices read, and how many there are: 0 for a summary read with callbacks until its
    /// cube's files are found (#3883).
    pub done: usize,
    pub total: usize,
    pub cancelled: bool,
}

/// Whether a request asks for a summary read off the frame, rather than for a download or a
/// service's document (which have an address).
pub(crate) fn is_summary(q: &Value) -> bool {
    q.get("url").is_none() && matches!(q.get(SUMMARY).and_then(Value::as_str), Some("cube.reduce" | "cube.trend"))
}

/// The request for `command` with `p`.
fn asked(command: &str, p: &Value) -> Value {
    json!({SUMMARY: command, "params": p})
}

/// Whether `command` with `p` leaves its read off the frame: a plugin's call the app runs that
/// reads a STAC collection, by itself or through a catalogue's entry. On the desktop the read runs
/// on a thread of its own; in the browser, with callbacks (#3883).
fn defers(s: &Session, p: &Value) -> bool {
    let given = |p: &Value, k: &str| p.get(k).is_some_and(|v| !v.is_null());
    s.leave_downloads
        && s.call_requests.is_some()
        && crate::cmd::cube_catalog::with_entry(p).is_ok_and(|p| given(&p, "collection") && !given(&p, "layers"))
}

/// `command` with `p` (`cube.reduce`, `cube.trend`) when its read is left off the frame
/// ([`defers`]): what was read, added, in the command's run again; else `{"pending": true}`, the
/// read prepared by `start` to begin once the call is kept. `None` when it is read here.
pub(crate) fn left(
    s: &mut Session,
    command: &'static str,
    p: &Value,
    start: impl FnOnce(&mut Session) -> Result<Work, String>,
) -> Option<CmdResult> {
    defers(s, p).then(|| s.left_summary(command, p, start))
}

/// Whether `p` asks for a STAC collection's cube, by itself or through a catalogue's entry, and no
/// layers.
fn of_collection(p: &Value) -> bool {
    let given = |p: &Value, k: &str| p.get(k).is_some_and(|v| !v.is_null());
    crate::cmd::cube_catalog::with_entry(p).is_ok_and(|p| given(&p, "collection") && !given(&p, "layers"))
}

/// `command` with `p` asked for directly where the app has no thread to wait on (the web app,
/// #3883): a STAC collection's summary or trend, which can't be read while the call waits, is left
/// to read with callbacks, prepared by `start`, and the call answers `{"pending": true, "summary":
/// n}`. Once it lands the app adds its layers with `{"ran"}` ([`Session::cube_summaries_landed`]).
/// `None` when it is read here.
pub(crate) fn direct(
    s: &mut Session,
    command: &'static str,
    p: &Value,
    start: impl FnOnce(&mut Session) -> Result<Work, String>,
) -> Option<CmdResult> {
    (s.cubes_with_callbacks && of_collection(p)).then(|| s.start_direct_summary(command, p, start))
}

/// A summary asked for directly that has landed, in [`UrlWaits::direct_landed`]: its number,
/// command, parameters, whose it is, and what it made.
pub(crate) type DirectLanded = (u64, &'static str, Value, DirectOwner, Result<Summary, String>);

/// Whose a summary asked for directly is, kept with it until its layers are added (#4510): the
/// authority of the call that asked for it (none for a test's) and the map it was asked on.
#[derive(Clone)]
pub(crate) struct DirectOwner {
    pub(crate) caller: Option<crate::policy::Continuation>,
    pub(crate) map: u64,
}

impl DirectOwner {
    /// Whether its layers may be added now: its caller's authority lasts (an Assistant not stopped,
    /// a plugin not removed, the project not replaced) and its map is the one shown, which its
    /// layers are added to. Else why not.
    pub(crate) fn check(&self, s: &Session) -> Result<(), String> {
        if let Some(c) = &self.caller {
            s.check_continuation_accounts(c).map_err(|why| format!("its layers weren't added: {why}"))?;
        }
        if s.map().instance_id() != self.map {
            return Err(
                "its layers weren't added: another map is shown than the one it was asked for on; show that map and run it again".into()
            );
        }
        Ok(())
    }
}

/// A summary asked for directly in the web app that has landed ([`Session::cube_summaries_landed`]).
#[derive(Debug)]
pub struct CubeSummaryLanded {
    /// The number its call answered (`{"pending": true, "summary": n}`).
    pub id: u64,
    /// `cube.reduce` or `cube.trend`.
    pub command: &'static str,
    /// The parameters it was asked with.
    pub params: Value,
    /// The number its command takes as `"ran"` to add its layers, or why there are none (its
    /// error, or that it was cancelled).
    pub ran: Result<u64, String>,
    /// Whether it was cancelled.
    pub cancelled: bool,
}

/// The cancelled read's error, which its command's call answers.
fn cancelled(command: &str) -> String {
    format!("{command} was cancelled")
}

/// One summary read at a time: each takes the threads the app reads and computes with.
static TURN: Mutex<()> = Mutex::new(());

/// Tests: holds the summaries back, so one is cancelled before it starts.
#[cfg(test)]
pub(crate) fn hold_turn() -> std::sync::MutexGuard<'static, ()> {
    TURN.lock().unwrap_or_else(|e| e.into_inner())
}

impl Session {
    fn left_summary(&mut self, command: &'static str, p: &Value, start: impl FnOnce(&mut Session) -> Result<Work, String>) -> CmdResult {
        let asked = asked(command, p);
        if let Some((answer, added)) = self.rerun_answer(&asked) {
            let held = answer.and_then(|_| added.summary.ok_or_else(|| format!("{command}: nothing was read")))?;
            return super::super::cube::add_output_layers(self, &held.0.layers, held.0.dates);
        }
        // Asked for already in this call, or by a run before it for the same caller: that read,
        // not another (as a document's is, `left_document`).
        let caller = self.continuation().ok();
        let owns = |n: u64| {
            caller.as_ref().is_some_and(|c| {
                self.url_waits.owner(n).is_some_and(|owner| self.same_url_caller(owner, c) && self.check_continuation(owner).is_ok())
            })
        };
        let now = self.call_requests.as_deref().unwrap_or_default();
        let known = now
            .iter()
            .find(|(_, q)| super::fetch::same_request(q, &asked))
            .map(|(n, _)| *n)
            .or_else(|| self.url_waits.in_flight(&asked, owns));
        let number = match known {
            Some(n) => n,
            None => {
                self.summary_room(command, false)?;
                let work = start(self)?;
                // What those still being read will hold, with this one: those made or landed are
                // counted in what the app holds already.
                let (reading, held) = self.url_waits.reading_and_held();
                let planned = work.bytes + reading + self.call_summaries.iter().map(|l| l.work.bytes).sum::<u64>();
                if let Some(room) = memory::share(memory::physical(), held, memory::available())
                    && planned > room
                {
                    let mb = |b: u64| b.div_ceil(1 << 20);
                    return Err(format!(
                        "{command}: the summaries plugin commands are reading would hold about {} MB until their commands run again, more than the {} MB there is room for: take a smaller area or a coarser cell size, or try again once the reads under way have come",
                        mb(planned),
                        mb(room)
                    ));
                }
                self.next_request += 1;
                let n = self.next_request;
                let (still, capture) = (cache::current_still(), rustgis_data::diagnostics::Capture::current());
                self.call_summaries.push(Left { n, command, work, still, capture });
                n
            }
        };
        if let Some(asked_now) = self.call_requests.as_mut()
            && !asked_now.iter().any(|(n, _)| *n == number)
        {
            asked_now.push((number, asked));
        }
        Ok(json!({"pending": true}))
    }

    /// The room for one more summary of `command`, read or landed: past [`MAX_SUMMARIES`], or in
    /// the browser past its room for their layers ([`BROWSER_SUMMARY_BYTES`]), an error.
    fn summary_room(&self, command: &'static str, direct: bool) -> Result<(), String> {
        // Those being read, those landed whose commands haven't run again, and this call's new
        // ones: each counted once.
        // Those asked for directly count until they are added or let go: landed, or kept to add.
        let direct_landed = self.url_waits.direct_landed.len()
            + self.work.trend_results.iter().filter(|(.., k)| matches!(k, super::super::cube::Kept::Made(..))).count();
        let waiting = self.url_waits.summaries.len() + self.url_waits.held_summaries() + self.call_summaries.len() + direct_landed;
        if waiting >= MAX_SUMMARIES {
            return Err(if direct {
                format!("{MAX_SUMMARIES} data cube summaries are already being read; try again when they have come")
            } else {
                format!("{MAX_SUMMARIES} data cube summaries are already being read for plugin commands; try again when they have come")
            });
        }
        // In the browser, which can't tell how much memory there is: those read or landed and this
        // one, each at the most its command can make, within its room for them.
        if self.cubes_with_callbacks {
            let (room, most) = browser_room(command);
            // Those made, wherever they are kept (landed, or answering a command waiting to run
            // again), by what they hold; those still to make, at their command's most.
            let held = self.url_waits.summary_bytes.load(Ordering::Relaxed)
                + self.url_waits.summaries.iter().filter(|r| !r.made()).map(|r| browser_room(r.command).1).sum::<u64>()
                + self.call_summaries.iter().map(|l| browser_room(l.command).1).sum::<u64>();
            if held.saturating_add(most) > room {
                let mb = |b: u64| b.div_ceil(1 << 20);
                return Err(if direct {
                    format!(
                        "{command}: with the data cube summaries being read or waiting for plugin commands, this one could hold up to about {} MB, more than the {} MB the web app keeps for them: try again once the reads under way have come, or run the plugin commands waiting for their summaries first",
                        mb(held.saturating_add(most)),
                        mb(room)
                    )
                } else {
                    format!(
                        "{command}: with the data cube summaries plugin commands have read or are reading, which are held until their commands run again, this one could hold up to about {} MB, more than the {} MB the web app keeps for them: run the plugin commands waiting for their summaries first (their layers are then added), or try again once the reads under way have come",
                        mb(held.saturating_add(most)),
                        mb(room)
                    )
                });
            }
        }
        Ok(())
    }

    /// [`direct`]: `command` with `p` read with callbacks, once those before it have been.
    fn start_direct_summary(
        &mut self,
        command: &'static str,
        p: &Value,
        start: impl FnOnce(&mut Session) -> Result<Work, String>,
    ) -> CmdResult {
        self.summary_room(command, true)?;
        // Its layers are added only while the call's authority lasts (an Assistant stopped, a
        // plugin removed or the project replaced since adds nothing): an authority that can't be
        // captured starts nothing, as for the app's other late work (#4510).
        let owner = DirectOwner { caller: Some(self.continuation()?), map: self.map().instance_id() };
        let work = start(self)?;
        self.next_request += 1;
        let n = self.next_request;
        let (still, capture) = (cache::current_still(), rustgis_data::diagnostics::Capture::current());
        let mut params = p.clone();
        if let Some(o) = params.as_object_mut() {
            o.remove("ran");
        }
        self.url_waits.direct.push((n, params, owner));
        self.url_waits.read_summary(Left { n, command, work, still, capture }, command);
        // It changed nothing yet: no Undo step, as a download left to the app takes none.
        self.request_only = true;
        Ok(json!({"pending": true, "summary": n}))
    }

    /// What building the summaries' cubes has said since, said: a warning or a notice each.
    pub(crate) fn summaries_said(&mut self) {
        for (text, warning) in self.url_waits.summaries_in() {
            if warning {
                self.warn(text);
            } else {
                self.notify(text, false);
            }
        }
    }

    /// The summaries asked for directly in the web app that have landed (#3883), for the app to add
    /// each with its command and `"ran"` (a step of Undo, as any command's), or to say why it
    /// can't. Their cubes' notices are said here, as they land.
    /// Each one this returns is kept until it is added (or the next call, which lets go of those an
    /// earlier call returned and nobody added). One whose caller's authority has ended since it was
    /// asked for (an Assistant stopped, a plugin removed, the project replaced) is let go, its
    /// error saying why.
    pub fn cube_summaries_landed(&mut self) -> Vec<CubeSummaryLanded> {
        self.summaries_said();
        // Those an earlier call returned are added by now, or never will be.
        self.work.trend_results.retain(|(.., kept)| !matches!(kept, super::super::cube::Kept::Made(..)));
        std::mem::take(&mut self.url_waits.direct_landed)
            .into_iter()
            .map(|(id, command, params, owner, out)| {
                let cancelled = matches!(&out, Err(e) if *e == cancelled(command));
                let out = match owner.check(self) {
                    // Said by the app with the command's name.
                    Err(why) if out.is_ok() => Err(why),
                    _ => out,
                };
                let ran = out.map(|summary| super::super::cube::keep_made(self, command, summary, owner));
                CubeSummaryLanded { id, command, params, ran, cancelled }
            })
            .collect()
    }

    /// The summaries plugin commands left to read off the frame, under way.
    pub fn plugin_summaries(&self) -> Vec<UnderWay> {
        self.url_waits
            .summaries
            .iter()
            .map(|r| UnderWay {
                id: r.n,
                command: r.owner.clone(),
                done: r.done.load(Ordering::Relaxed).min(r.total()),
                total: r.planned.total.load(Ordering::Relaxed),
                cancelled: r.stop.is_stopped(),
            })
            .collect()
    }

    /// Stops summary `id` between two slices: its command runs again, its call answering that it
    /// was cancelled.
    pub fn cancel_plugin_summary(&mut self, id: u64) {
        if let Some(r) = self.url_waits.summaries.iter().find(|r| r.n == id) {
            r.stop.cancel();
        }
    }

    /// Tests in other crates: a summary under way for plugin command `owner`, read until it is
    /// cancelled (one of its 4 slices read), and its number. Only in a test build.
    #[cfg(any(test, all(feature = "testing", debug_assertions)))]
    #[doc(hidden)]
    pub fn start_test_summary(&mut self, owner: &str) -> u64 {
        let work = Work::new(4, 4, 0, |cancel: &AtomicBool, done: &AtomicUsize| {
            done.store(1, Ordering::Relaxed);
            while !cancel.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: a read that lasts until it is cancelled
            }
            Ok(Vec::new())
        });
        self.next_request += 1;
        let n = self.next_request;
        self.url_waits.read_summary(
            Left { n, command: "cube.reduce", work, still: None, capture: rustgis_data::diagnostics::Capture::current() },
            owner,
        );
        n
    }
}

impl Session {
    /// Tests in other crates: `command` with `params` as if asked for directly in the web app
    /// (#3883), its read on a thread: given `made`, it ends with it at once (rasters of 4 dates,
    /// or an error); with none, it reads until it is cancelled (one of its 4 slices read). The
    /// number its call would answer. Only in a test build.
    #[cfg(any(test, all(feature = "testing", debug_assertions)))]
    #[doc(hidden)]
    pub fn start_test_direct_summary(&mut self, command: &'static str, params: Value, made: Option<Result<Vec<Raster>, String>>) -> u64 {
        let work = Work::new(4, 4, 0, move |cancel: &AtomicBool, done: &AtomicUsize| {
            done.store(1, Ordering::Relaxed);
            if let Some(made) = made {
                return made;
            }
            while !cancel.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: a read that lasts until it is cancelled
            }
            Ok(Vec::new())
        });
        self.next_request += 1;
        let n = self.next_request;
        let owner = DirectOwner { caller: None, map: self.map().instance_id() };
        self.url_waits.direct.push((n, params, owner));
        self.url_waits
            .read_summary(Left { n, command, work, still: None, capture: rustgis_data::diagnostics::Capture::current() }, command);
        n
    }
}

impl super::fetch::UrlWaits {
    /// Starts reading `left` off the frame for plugin command `owner`, after the summaries
    /// started before it: on a thread of its own, or, run with callbacks, once those before it
    /// have landed ([`UrlWaits::start_next_summary`]).
    pub(crate) fn read_summary(&mut self, left: Left, owner: &str) {
        let Left { n, command, work, still, capture } = left;
        let Work { total, dates, bytes, run } = work;
        // A run on a thread knows its steps (at least one, as the status bar counts them); one with
        // callbacks, once its cube's files are found (none until then).
        let total = if matches!(run, Run::Waited(_)) { total.max(1) } else { total };
        let planned = super::super::cube::Planned {
            total: AtomicUsize::new(total),
            bytes: AtomicU64::new(bytes),
            admit: Default::default(),
            said: self.build_said.clone(),
        };
        let reading = Reading {
            n,
            command,
            owner: owner.to_string(),
            planned: Arc::new(planned),
            stop: Arc::default(),
            done: Arc::default(),
            slot: Arc::default(),
            waiting: Arc::default(),
            started: Arc::default(),
            count: self.summary_bytes.clone(),
        };
        match run {
            Run::Waited(run) => {
                let (stop, done, slot, count) = (reading.stop.clone(), reading.done.clone(), reading.slot.clone(), reading.count.clone());
                let spawned = std::thread::Builder::new().name("cube summary".into()).spawn(move || {
                    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
                    let cancel = stop.flag();
                    let out = if cancel.load(Ordering::Relaxed) {
                        Err(cancelled(command))
                    } else {
                        // A bug in the read, as one in a tool, must not take the app down.
                        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            cache::with_optional_still(still, || {
                                let _diagnostics = capture.enter();
                                run(cancel, &done)
                            })
                        }))
                        .unwrap_or_else(|_| Err(format!("{command} failed unexpectedly")));
                        if cancel.load(Ordering::Relaxed) { Err(cancelled(command)) } else { r }
                    };
                    fill(&slot, &count, out.map(|rasters| (rasters, dates)));
                });
                if let Err(e) = spawned {
                    *reading.slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(Err(format!("{command} couldn't start: {e}")));
                }
                self.summaries.push(reading);
            }
            Run::Started(start) => {
                // Once its cube is built and its layers' bytes known, before any slice is read: with
                // what the summaries already made hold, within the browser's room for them.
                let (room, _) = browser_room(command);
                let count = reading.count.clone();
                let admit = move |bytes: u64| {
                    let held = count.load(Ordering::Relaxed);
                    if held.saturating_add(bytes) <= room {
                        return Ok(());
                    }
                    let mb = |b: u64| b.div_ceil(1 << 20);
                    Err(format!(
                        "{command}: its layers would hold about {} MB, which with the {} MB the summaries plugin commands have read hold until their commands run again is more than the {} MB the web app keeps for them: run the plugin commands waiting for their summaries first (their layers are then added), or take a smaller area or a coarser cell size",
                        mb(bytes),
                        mb(held),
                        mb(room)
                    ))
                };
                let _ = reading.planned.admit.set(Box::new(admit));
                *reading.waiting.lock().unwrap_or_else(|e| e.into_inner()) = Some((start, still, capture));
                self.summaries.push(reading);
                self.start_next_summary();
            }
        }
    }

    /// Starts the first summary run with callbacks waiting its turn, unless one is under way: they
    /// read and fold one after another, as the threads' summaries take [`TURN`] in turn, so their
    /// requests never overlap. A summary stopped, whatever stopped it (Cancel, or no command
    /// waiting for it any more: its command given up, or run again with other parameters), keeps
    /// its turn until the read it has under way answers, stalls out or fails ([`UrlWaits::draining`]
    /// holds one no command waits for); that late answer lands nothing (a cancelled one lands as
    /// cancelled, a forgotten one not at all), and the next starts once it has.
    pub(crate) fn start_next_summary(&self) {
        if self.summaries.iter().chain(&self.draining).any(Reading::under_way_with_callbacks) {
            return;
        }
        let Some(r) = self.summaries.iter().find(|r| r.waiting.lock().unwrap_or_else(|e| e.into_inner()).is_some()) else {
            return;
        };
        let Some((start, still, capture)) = r.waiting.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
        r.started.store(true, Ordering::Relaxed);
        let (command, stop, slot, count) = (r.command, r.stop.clone(), r.slot.clone(), r.count.clone());
        if stop.is_stopped() {
            return fill(&slot, &count, Err(cancelled(command)));
        }
        let heard = stop.clone();
        let answer = Unanswered { slot, count, command, answered: false };
        let (done, planned) = (r.done.clone(), r.planned.clone());
        // A bug in the read, as one in a tool, must not take the app down, as the thread's guard
        // has it ([`UrlWaits::read_summary`]): a panic here is caught, and one in a later step,
        // run from a read's answer, drops `answer` as it unwinds, which answers that the
        // summary failed, so its turn goes to the next. In the browser (wasm32, where a panic
        // aborts) neither can help: this keeps the desktop's and the tests' runs the same.
        // `answer` goes with the closure as a panic unwinds, answering already.
        // Each of its reads is held to an overall time limit where the fetcher keeps one (the
        // browser's, [`cache::SUMMARY_READ_LIMIT`]): one that comes in slowly but steadily fails
        // past it, ending the summary as failed, rather than holding the turn until its size cap.
        let _caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            cache::with_optional_still(still, || {
                cache::with_summary_read_limit(|| {
                    let _diagnostics = capture.enter();
                    start(
                        stop,
                        done,
                        planned,
                        Box::new(move |out| answer.give(if heard.is_stopped() { Err(cancelled(command)) } else { out })),
                    );
                })
            })
        }));
    }

    /// Lands the summaries read by now, and starts the next run with callbacks. One whose command
    /// gave up is dropped, and forgotten.
    /// What building the summaries' cubes has said since, a warning or not each, for the session to
    /// say: once each, as the desktop says it once the cube is built, whatever becomes of the
    /// summary after (it lands, fails, is cancelled, let go or stopped; #4465).
    pub(super) fn summaries_in(&mut self) -> Vec<(String, bool)> {
        self.summaries_landed();
        self.start_next_summary();
        std::mem::take(&mut *self.build_said.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Lands the summaries read by now; those no command waits for any more are let go once they
    /// have answered, landing nothing.
    fn summaries_landed(&mut self) {
        self.draining.retain(Reading::under_way_with_callbacks);
        for r in std::mem::take(&mut self.summaries) {
            let out = r.slot.lock().unwrap_or_else(|e| e.into_inner()).take();
            let Some(out) = out else {
                self.summaries.push(r);
                continue;
            };
            // Cancelled after its thread had finished, it is cancelled all the same.
            let out = if r.stop.is_stopped() { Err(cancelled(r.command)) } else { out };
            // Asked for directly (the web app's, #3883): left for the app to add.
            if let Some(at) = self.direct.iter().position(|(n, ..)| *n == r.n) {
                let (n, params, owner) = self.direct.remove(at);
                self.direct_landed.push((n, r.command, params, owner, out.map(|held| Summary(Arc::new(held)))));
                continue;
            }
            match out {
                Ok(held) => {
                    self.land(r.n, Ok(json!({})), super::fetch::Added::of_summary(Summary(Arc::new(held))));
                }
                Err(e) => self.land(r.n, Err(e), super::fetch::Added::default()),
            }
            self.refused(r.n);
        }
    }

    /// What the summaries still being read will hold, by what each planned, and what the app holds
    /// now, read together under their slots' locks: one whose layers are made is counted in what
    /// the app holds, and not again among those still being read.
    pub(super) fn reading_and_held(&self) -> (u64, u64) {
        let slots: Vec<_> = self
            .summaries
            .iter()
            .map(|r| (r.planned.bytes.load(Ordering::Relaxed), r.slot.lock().unwrap_or_else(|e| e.into_inner())))
            .collect();
        let reading = slots.iter().filter(|(_, slot)| slot.is_none()).map(|(bytes, _)| bytes).sum();
        (reading, memory::held())
    }

    /// How many summaries have landed whose commands haven't run again: each holds its layers.
    pub(crate) fn held_summaries(&self) -> usize {
        self.landed.iter().filter(|(.., added)| added.summary.is_some()).count()
    }

    /// Stops every summary being read: their project is gone (replaced, or closed).
    pub(crate) fn stop_every_summary(&self) {
        for r in &self.summaries {
            r.stop.cancel();
        }
    }

    /// Stops the summaries being read that `kept` doesn't have: a failed command's, as its waits
    /// go back to `kept`, from before it.
    /// A run with callbacks stopped while its read is under way goes on in `kept`'s `draining`,
    /// keeping its turn until that read answers ([`UrlWaits::start_next_summary`]), as do those
    /// draining already: a retry of the command never reads beside it (#4510). How many of those
    /// stopped were asked for directly (no plugin command's call answers for them), to be said.
    pub(crate) fn stop_summaries_beside(&self, kept: &mut Self) -> usize {
        let stopped: Vec<&Reading> = self.summaries.iter().filter(|r| !kept.summarising(r.n)).collect();
        for r in &stopped {
            r.stop.cancel();
        }
        let under_way = stopped.into_iter().chain(&self.draining).filter(|r| r.under_way_with_callbacks());
        for r in under_way {
            if !kept.draining.iter().any(|d| d.n == r.n) {
                kept.draining.push(r.clone());
            }
        }
        self.direct.iter().filter(|(n, ..)| !kept.direct.iter().any(|(m, ..)| m == n)).count()
    }

    /// Tests: how many runs with callbacks have a read under way, being read or draining.
    #[cfg(test)]
    pub(crate) fn under_way_with_callbacks(&self) -> usize {
        self.summaries.iter().chain(&self.draining).filter(|r| r.under_way_with_callbacks()).count()
    }

    /// Tests: how many summaries being read have answered, not landed yet.
    #[cfg(test)]
    pub(crate) fn summaries_answered(&self) -> usize {
        self.summaries.iter().filter(|r| r.slot.lock().unwrap_or_else(|e| e.into_inner()).is_some()).count()
    }

    /// Whether request `n` is a summary still being read: it isn't given up for taking long.
    pub(super) fn summarising(&self, n: u64) -> bool {
        self.summaries.iter().any(|r| r.n == n)
    }

    /// Stops and forgets the summaries no command waits for any more (`wanted`).
    /// One run with callbacks whose read is under way keeps its turn until it answers
    /// ([`UrlWaits::start_next_summary`]), landing nothing.
    /// Those asked for directly ([`UrlWaits::direct`]) are no command's, and are kept.
    pub(super) fn stop_summaries(&mut self, wanted: impl Fn(u64) -> bool) {
        let mut draining = Vec::new();
        let direct: Vec<u64> = self.direct.iter().map(|(n, ..)| *n).collect();
        self.summaries.retain(|r| {
            let keep = wanted(r.n) || direct.contains(&r.n);
            if !keep {
                r.stop.cancel();
                if r.under_way_with_callbacks() {
                    draining.push(r.clone());
                }
            }
            keep
        });
        self.draining.extend(draining);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A summary's request has no address, so no front end's download lands it, and a download's
    /// request, whatever it carries, isn't one.
    #[test]
    fn a_summary_is_no_download() {
        let q = asked("cube.reduce", &json!({"collection": "s2"}));
        assert!(is_summary(&q) && is_summary(&asked("cube.trend", &json!({}))));
        assert!(!is_summary(&json!({"url": "https://x.org/a.csv", "summary": "cube.reduce"})));
        assert!(!is_summary(&json!({"summary": "layer.addUrl"})));
        let mut waits = super::super::fetch::UrlWaits::default();
        waits.wait(7, q);
        assert!(!waits.holds(7, &json!({"url": "https://x.org/a.csv", "request": 7})));
        assert!(!waits.holds(7, &json!({"request": 7})));
    }

    /// Cancelled once its thread had finished, before it landed, a read lands as cancelled: its
    /// command adds nothing.
    #[test]
    fn a_cancel_after_the_read_ended_is_its_answer() {
        let mut waits = super::super::fetch::UrlWaits::default();
        waits.wait(1, asked("cube.reduce", &json!({"n": "ended"})));
        let work = Work::new(1, 2, 0, |_: &AtomicBool, _: &AtomicUsize| Ok(Vec::new()));
        waits.read_summary(
            Left { n: 1, command: "cube.reduce", work, still: None, capture: rustgis_data::diagnostics::Capture::current() },
            "plugin:p/f",
        );
        let started = web_time::Instant::now();
        while waits.summaries[0].slot.lock().unwrap().is_none() && started.elapsed() < web_time::Duration::from_secs(30) {
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the read ends on its thread
        }
        waits.summaries[0].stop.cancel();
        waits.summaries_in();
        let landed = waits.landed.iter().find(|(m, ..)| *m == 1).map(|(_, _, answer, _)| answer.clone());
        assert_eq!(landed, Some(Err("cube.reduce was cancelled".to_string())));
    }

    /// A read whose layers are made is counted in what the app holds, and no more among those still
    /// to hold theirs: a new read's plan counts it once.
    #[test]
    fn a_read_made_is_counted_once() {
        let mut waits = super::super::fetch::UrlWaits::default();
        let raster = || {
            let t = rustgis_data::raster::GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: 0.25, pixel_height: -0.25 };
            Raster::new(
                "r",
                4,
                4,
                vec![vec![1.0; 16]],
                t,
                rustgis_data::raster::Crs::LonLat,
                None,
                rustgis_data::raster::ColorHint::Gray,
                "Float32",
            )
            .unwrap()
        };
        let left = |n, work| Left { n, command: "cube.reduce", work, still: None, capture: rustgis_data::diagnostics::Capture::current() };
        waits.wait(1, asked("cube.reduce", &json!({"n": "made"})));
        waits.read_summary(left(1, Work::new(1, 2, 1000, move |_: &AtomicBool, _: &AtomicUsize| Ok(vec![raster()]))), "plugin:p/f");
        let started = web_time::Instant::now();
        while waits.summaries[0].slot.lock().unwrap().is_none() && started.elapsed() < web_time::Duration::from_secs(30) {
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the read ends on its thread
        }
        assert_eq!(waits.reading_and_held().0, 0, "made: in what the app holds");
        // One that hasn't started is counted by what it planned.
        let turn = hold_turn();
        waits.wait(2, asked("cube.reduce", &json!({"n": "waits"})));
        waits.read_summary(left(2, Work::new(1, 2, 700, |_: &AtomicBool, _: &AtomicUsize| Ok(Vec::new()))), "plugin:p/f");
        assert_eq!(waits.reading_and_held().0, 700);
        drop(turn);
    }

    /// Summaries run with callbacks (the browser's, #3883) run one after another: the second
    /// starts once the first has landed, and one cancelled before its turn never starts, landing as
    /// cancelled.
    #[test]
    fn summaries_with_callbacks_take_their_turns() {
        type Answer = super::super::super::cube::Then<super::super::super::cube::Ran>;
        let mut waits = super::super::fetch::UrlWaits::default();
        let started: Arc<Mutex<Vec<u64>>> = Arc::default();
        let answers: Arc<Mutex<Vec<Answer>>> = Arc::default();
        let left = |n: u64| {
            let (started, answers) = (started.clone(), answers.clone());
            let work = Work::with_callbacks(move |_, _, planned, done| {
                planned.total.store(2, Ordering::Relaxed);
                started.lock().unwrap().push(n);
                answers.lock().unwrap().push(done);
            });
            Left { n, command: "cube.reduce", work, still: None, capture: rustgis_data::diagnostics::Capture::current() }
        };
        for n in 1..=3 {
            waits.wait(n, asked("cube.reduce", &json!({"n": n})));
            waits.read_summary(left(n), "plugin:p/f");
        }
        assert_eq!(*started.lock().unwrap(), vec![1], "the first starts; the others wait their turn");
        waits.summaries.iter().find(|r| r.n == 3).unwrap().stop.cancel();
        waits.summaries_in();
        assert_eq!(*started.lock().unwrap(), vec![1], "the first is still under way");
        let first = answers.lock().unwrap().pop().unwrap();
        first(Ok((Vec::new(), 2)));
        waits.summaries_in();
        assert_eq!(*started.lock().unwrap(), vec![1, 2], "the second starts once the first has landed");
        let second = answers.lock().unwrap().pop().unwrap();
        second(Ok((Vec::new(), 2)));
        waits.summaries_in();
        waits.summaries_in();
        assert_eq!(*started.lock().unwrap(), vec![1, 2], "the cancelled one never starts");
        let landed = |n: u64| waits.landed.iter().find(|(m, ..)| *m == n).map(|(_, _, answer, _)| answer.clone());
        assert!(landed(1).is_some_and(|a| a.is_ok()) && landed(2).is_some_and(|a| a.is_ok()));
        assert_eq!(landed(3), Some(Err("cube.reduce was cancelled".to_string())));
        assert!(waits.summaries.is_empty());
        // Cancelled while under way, a summary keeps its turn until its read answers, and that
        // late answer, made, lands nothing: the summary lands as cancelled, then the next starts.
        for n in 4..=5 {
            waits.wait(n, asked("cube.reduce", &json!({"n": n})));
            waits.read_summary(left(n), "plugin:p/f");
        }
        assert_eq!(*started.lock().unwrap(), vec![1, 2, 4]);
        waits.summaries.iter().find(|r| r.n == 4).unwrap().stop.cancel();
        waits.summaries_in();
        assert_eq!(*started.lock().unwrap(), vec![1, 2, 4], "the cancelled one keeps its turn until its read answers");
        let late = answers.lock().unwrap().pop().unwrap();
        late(Ok((Vec::new(), 2)));
        waits.summaries_in();
        let landed =
            |n: u64| waits.landed.iter().find(|(m, ..)| *m == n).map(|(_, _, answer, added)| (answer.clone(), added.summary.is_some()));
        assert_eq!(landed(4), Some((Err("cube.reduce was cancelled".to_string()), false)), "its late answer lands nothing");
        assert_eq!(*started.lock().unwrap(), vec![1, 2, 4, 5], "the next starts once it has landed");
    }

    /// A summary run with callbacks asks for its reads held to the browser's overall time limit
    /// per read (#3883), and one past it ends the summary as failed with the read's error (the
    /// file and the limit), keeping nothing: its planned bytes are no longer counted, and the next
    /// takes its turn. Requests made outside a summary are held to no such limit.
    #[test]
    fn a_read_past_its_time_limit_fails_its_summary_and_gives_up_its_turn() {
        type Answer = super::super::super::cube::Then<super::super::super::cube::Ran>;
        assert_eq!(cache::read_time_limit(&cache::current_still()), None);
        let mut waits = super::super::fetch::UrlWaits::default();
        let limits: Arc<Mutex<Vec<(u64, Option<web_time::Duration>)>>> = Arc::default();
        let answers: Arc<Mutex<Vec<Answer>>> = Arc::default();
        let left = |n: u64| {
            let (limits, answers) = (limits.clone(), answers.clone());
            let work = Work::with_callbacks(move |_, _, planned, done| {
                planned.total.store(2, Ordering::Relaxed);
                planned.bytes.store(if n == 1 { 1 << 20 } else { 0 }, Ordering::Relaxed);
                // What a read asked for now carries to the fetcher.
                limits.lock().unwrap().push((n, cache::read_time_limit(&cache::current_still())));
                answers.lock().unwrap().push(done);
            });
            Left { n, command: "cube.reduce", work, still: None, capture: rustgis_data::diagnostics::Capture::current() }
        };
        for n in 1..=2 {
            waits.wait(n, asked("cube.reduce", &json!({"n": n})));
            waits.read_summary(left(n), "plugin:p/f");
        }
        assert_eq!(*limits.lock().unwrap(), vec![(1, Some(cache::SUMMARY_READ_LIMIT))]);
        assert_eq!(waits.reading_and_held().0, 1 << 20);
        let error = format!("https://x.org/a.tif: {}", cache::past_read_limit(cache::SUMMARY_READ_LIMIT));
        assert!(error.contains("5 minutes"), "{error}");
        let first = answers.lock().unwrap().pop().unwrap();
        first(Err(error.clone()));
        waits.summaries_in();
        let landed =
            |n: u64| waits.landed.iter().find(|(m, ..)| *m == n).map(|(_, _, answer, added)| (answer.clone(), added.summary.is_some()));
        assert_eq!(landed(1), Some((Err(error), false)), "it fails with the read's error, keeping nothing");
        assert_eq!(*limits.lock().unwrap(), vec![(1, Some(cache::SUMMARY_READ_LIMIT)), (2, Some(cache::SUMMARY_READ_LIMIT))]);
        assert_eq!(waits.reading_and_held().0, 0, "its planned bytes are no longer counted");
        assert_eq!(cache::read_time_limit(&cache::current_still()), None);
    }

    /// A panic in a summary run with callbacks, as it starts or in a later step run from a read's
    /// answer, lands the summary as failed, once, and the next takes its turn, as a panic on the
    /// thread of one that waits does (#4465).
    #[test]
    fn a_panic_in_a_run_with_callbacks_lands_it_as_failed() {
        for later in [false, true] {
            let mut waits = super::super::fetch::UrlWaits::default();
            let started: Arc<Mutex<Vec<u64>>> = Arc::default();
            let left = |n: u64| {
                let started = started.clone();
                let work = Work::with_callbacks(move |_, _, _, done| {
                    started.lock().unwrap().push(n);
                    if n == 2 {
                        return done(Ok((Vec::new(), 2)));
                    }
                    if !later {
                        panic!("a bug as the read starts");
                    }
                    // A later step, run from a read's answer on another thread, holding the answer.
                    let step = std::thread::Builder::new().spawn(move || {
                        let _answer = done;
                        panic!("a bug in a later step");
                    });
                    assert!(step.unwrap().join().is_err());
                });
                Left { n, command: "cube.reduce", work, still: None, capture: rustgis_data::diagnostics::Capture::current() }
            };
            for n in 1..=2 {
                waits.wait(n, asked("cube.reduce", &json!({"n": n})));
                waits.read_summary(left(n), "plugin:p/f");
            }
            waits.summaries_in();
            waits.summaries_in();
            let landed = |n: u64| waits.landed.iter().find(|(m, ..)| *m == n).map(|(_, _, answer, _)| answer.clone());
            assert_eq!(landed(1), Some(Err("cube.reduce failed unexpectedly".to_string())), "later {later}");
            assert!(landed(2).is_some_and(|a| a.is_ok()), "later {later}: the next took its turn");
            assert_eq!(*started.lock().unwrap(), vec![1, 2]);
            assert_eq!(waits.landed.iter().filter(|(m, ..)| *m == 1).count(), 1, "landed once");
        }
    }

    /// What building a summary's cube said is said once, whatever becomes of the summary after
    /// (#4465): it lands, its read fails, it is cancelled once its read has answered, it is let go
    /// while its read is under way, or stopped once it has answered, before it lands. A build that
    /// said nothing says nothing.
    #[test]
    fn what_a_build_said_is_said_once_whatever_becomes_of_the_summary() {
        type Answer = super::super::super::cube::Then<super::super::super::cube::Ran>;
        #[derive(Debug, Clone, Copy)]
        enum Then {
            Lands,
            Fails,
            CancelledAnswered,
            LetGoUnderWay,
            StoppedAnswered,
        }
        for then in [Then::Lands, Then::Fails, Then::CancelledAnswered, Then::LetGoUnderWay, Then::StoppedAnswered] {
            for lossy in [true, false] {
                let mut waits = super::super::fetch::UrlWaits::default();
                let answers: Arc<Mutex<Vec<Answer>>> = Arc::default();
                let kept = answers.clone();
                // Its cube built at once, saying what it left out if `lossy`; its read answered later.
                let work = Work::with_callbacks(move |_, _, planned, done| {
                    if lossy {
                        planned.said.lock().unwrap().push(("s2: 1 item(s) left out".into(), true));
                    }
                    kept.lock().unwrap().push(done);
                });
                waits.wait(1, asked("cube.reduce", &json!({"n": 1})));
                waits.read_summary(
                    Left { n: 1, command: "cube.reduce", work, still: None, capture: rustgis_data::diagnostics::Capture::current() },
                    "plugin:p/f",
                );
                let answer = |r: Result<super::super::super::cube::Ran, String>| answers.lock().unwrap().pop().unwrap()(r);
                let mut said = waits.summaries_in();
                match then {
                    Then::Lands => answer(Ok((Vec::new(), 2))),
                    Then::Fails => answer(Err("a read failed".into())),
                    Then::CancelledAnswered => {
                        answer(Ok((Vec::new(), 2)));
                        waits.summaries[0].stop.cancel();
                    }
                    Then::LetGoUnderWay => {
                        waits.stop_summaries(|_| false);
                        answer(Ok((Vec::new(), 2)));
                    }
                    Then::StoppedAnswered => {
                        answer(Ok((Vec::new(), 2)));
                        waits.stop_summaries(|_| false);
                    }
                }
                said.extend(waits.summaries_in());
                said.extend(waits.summaries_in());
                assert_eq!(said.len(), usize::from(lossy), "{then:?}, lossy {lossy}: {said:?}");
            }
        }
    }

    /// A summary run with callbacks that no command waits for any more, stopped or given up while
    /// its read is under way, keeps its turn until that read answers, so the next one's requests
    /// never overlap its own; its late answer lands nothing (#4465). Both ways a summary is let go:
    /// stopped as no command waits for it (`stop_summaries`), and given up as its command is run
    /// again with other parameters (`give_up`).
    #[test]
    fn a_summary_let_go_keeps_its_turn_until_its_read_answers() {
        type Answer = super::super::super::cube::Then<super::super::super::cube::Ran>;
        for given_up in [false, true] {
            let mut waits = super::super::fetch::UrlWaits::default();
            let started: Arc<Mutex<Vec<u64>>> = Arc::default();
            let answers: Arc<Mutex<Vec<Answer>>> = Arc::default();
            let left = |n: u64| {
                let (started, answers) = (started.clone(), answers.clone());
                let work = Work::with_callbacks(move |_, _, _, done| {
                    started.lock().unwrap().push(n);
                    answers.lock().unwrap().push(done);
                });
                Left { n, command: "cube.reduce", work, still: None, capture: rustgis_data::diagnostics::Capture::current() }
            };
            for n in 1..=2 {
                waits.wait(n, asked("cube.reduce", &json!({"n": n})));
                waits.read_summary(left(n), "plugin:p/f");
            }
            assert_eq!(*started.lock().unwrap(), vec![1]);
            if given_up {
                waits.give_up(1, true);
            } else {
                waits.stop_summaries(|n| n != 1);
            }
            assert!(waits.summaries.iter().all(|r| r.n != 1), "let go: {given_up}");
            waits.summaries_in();
            assert_eq!(*started.lock().unwrap(), vec![1], "the one let go keeps its turn while its read is under way: {given_up}");
            let late = answers.lock().unwrap().pop().unwrap();
            late(Ok((Vec::new(), 2)));
            waits.summaries_in();
            assert_eq!(*started.lock().unwrap(), vec![1, 2], "the next starts once it has answered: {given_up}");
            assert!(waits.landed.iter().all(|(m, ..)| *m != 1), "its late answer lands nothing: {given_up}");
            assert!(waits.draining.is_empty());
        }
    }

    /// A summary's layers count in its plugin commands' count while any copy of them is held:
    /// still held by a command waiting to run again (its earlier answers) once its receipt has
    /// left the landed ones, and let go only when the last goes (#4465).
    #[test]
    fn a_summary_counts_while_any_copy_is_held() {
        let mut waits = super::super::fetch::UrlWaits::default();
        let t = rustgis_data::raster::GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: 0.25, pixel_height: -0.25 };
        let raster = Raster::new(
            "r",
            4,
            4,
            vec![vec![1.0; 16]],
            t,
            rustgis_data::raster::Crs::LonLat,
            None,
            rustgis_data::raster::ColorHint::Gray,
            "Float32",
        )
        .unwrap();
        let work = Work::with_callbacks(move |_, _, _, done| done(Ok((vec![raster], 2))));
        waits.wait(1, asked("cube.reduce", &json!({"n": 1})));
        waits.read_summary(
            Left { n: 1, command: "cube.reduce", work, still: None, capture: rustgis_data::diagnostics::Capture::current() },
            "plugin:p/f",
        );
        waits.summaries_in();
        let held = waits.summary_bytes.load(Ordering::Relaxed);
        assert!(held > 64, "its pixels and its GeoTIFF: {held}");
        // Kept as a command's earlier answer, its receipt gone from those landed.
        let kept = waits.landed.iter().find_map(|(.., added)| added.summary.clone()).unwrap();
        waits.landed.clear();
        assert_eq!(waits.summary_bytes.load(Ordering::Relaxed), held, "still held, counted once");
        let again = kept.clone();
        assert_eq!(waits.summary_bytes.load(Ordering::Relaxed), held, "a copy of the same layers counts once");
        drop((kept, again));
        assert_eq!(waits.summary_bytes.load(Ordering::Relaxed), 0, "let go with its last copy");
    }

    /// A summary run on a thread counts at least one step, as the status bar shows it, whatever its
    /// work said; one with callbacks none until its cube's files are found.
    #[test]
    fn a_summary_on_a_thread_counts_a_step_at_least() {
        let mut s = Session::new(crate::Project::default());
        let _turn = hold_turn();
        let left =
            |n: u64, work| Left { n, command: "cube.reduce", work, still: None, capture: rustgis_data::diagnostics::Capture::current() };
        s.url_waits.read_summary(left(1, Work::new(0, 2, 0, |_: &AtomicBool, _: &AtomicUsize| Ok(Vec::new()))), "plugin:p/f");
        s.url_waits.read_summary(left(2, Work::with_callbacks(|_, _, _, _| {})), "plugin:p/g");
        let totals: Vec<usize> = s.plugin_summaries().iter().map(|u| u.total).collect();
        assert_eq!(totals, vec![1, 0]);
    }

    /// A summary read off the frame lands for the command waiting for it, a cancelled one as its
    /// error; one no command waits for any more is stopped.
    #[test]
    fn summaries_land_or_are_stopped() {
        let mut waits = super::super::fetch::UrlWaits::default();
        let work = |rasters: Vec<Raster>| {
            Work::new(2, 2, 0, move |_: &AtomicBool, done: &AtomicUsize| {
                done.fetch_add(2, Ordering::Relaxed);
                Ok(rasters)
            })
        };
        let left = |n, work| Left { n, command: "cube.reduce", work, still: None, capture: rustgis_data::diagnostics::Capture::current() };
        for n in 1..=3 {
            waits.wait(n, asked("cube.reduce", &json!({"n": n})));
        }
        // The third waits for the second's turn, which waits for the test's.
        let turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        waits.read_summary(left(1, work(Vec::new())), "plugin:p/f");
        waits.read_summary(left(2, work(Vec::new())), "plugin:p/f");
        waits.read_summary(left(3, work(Vec::new())), "plugin:p/g");
        waits.summaries.iter().find(|r| r.n == 2).unwrap().stop.cancel();
        waits.stop_summaries(|n| n != 3);
        assert_eq!(waits.summaries.len(), 2);
        drop(turn);
        let started = web_time::Instant::now();
        while !waits.summaries.is_empty() && started.elapsed() < web_time::Duration::from_secs(30) {
            waits.summaries_in();
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the reads land on their threads, polled as the frame loop polls them
        }
        let landed = |n: u64| waits.landed.iter().find(|(m, ..)| *m == n).map(|(_, _, answer, added)| (answer.clone(), added.clone()));
        assert!(landed(1).is_some_and(|(answer, added)| answer.is_ok() && added.summary.is_some()));
        assert_eq!(landed(2).map(|(answer, _)| answer), Some(Err("cube.reduce was cancelled".to_string())));
        assert!(landed(3).is_none(), "stopped, and not landed");
    }
}
