//! Cancelling a running tool and following its progress (#1291). A caller hands
//! [`crate::run_with`] a [`Control`] and keeps a copy: setting its flag from another thread (a
//! Cancel button, a timeout, Ctrl-C) stops the tool at its next check, and its count says how far
//! the tool has come. The run's control is the current one of the thread the tool runs on, so a
//! tool asks [`check`] in its long loops without passing it along; the threads of
//! [`crate::parallel`] take it over from the thread that starts them.
//!
//! A run someone can stop while it goes ([`Control::stoppable`]: the app's panes, `rustgis-cli
//! run`) takes no work cap ([`uncapped`]): the caps, a second or two of work, are for the calls
//! that wait on a tool with no way to stop it (a script, the assistant, the web app).

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// A running tool's cancel flag and progress, shared between the tool and whoever runs it.
#[derive(Debug, Default)]
pub struct Control {
    cancel: AtomicBool,
    done: AtomicU64,
    total: AtomicU64,
    /// What the current step waits for, when it has nothing to count.
    waiting: Mutex<Option<&'static str>>,
    /// Someone can stop the run while it goes ([`Control::stoppable`]).
    stoppable: bool,
    /// Cancelled as soon as its run starts ([`Control::cancelled_once_started`]).
    cancel_at_start: bool,
    /// How often the work looked at the flag ([`Control::looked`]).
    looked: AtomicU64,
    /// How many [`uncounted`] parts of the work are running: their steps don't count.
    quiet: AtomicU64,
    /// Cancelled at its `n`th look ([`Control::cancelled_at_look`]); 0 for never.
    #[cfg(any(test, feature = "testing"))]
    cancel_at_look: u64,
}

impl Control {
    pub fn new() -> Arc<Control> {
        Arc::new(Control::default())
    }

    /// A control for a run someone can stop while it goes, with a Cancel button or Ctrl-C: its
    /// tools take no work cap ([`uncapped`]). Not in the browser, whose one thread a run holds.
    pub fn stoppable() -> Arc<Control> {
        Arc::new(Control { stoppable: !cfg!(target_arch = "wasm32"), ..Control::default() })
    }

    /// A control that [`crate::run_under`] cancels as soon as the work has started, past the
    /// check before it: the work's own looks at the flag ([`Control::looked`]) decide whether it
    /// stops. For tests that a long command checks for Cancel (#1562), with no timing.
    pub fn cancelled_once_started() -> Arc<Control> {
        Arc::new(Control { cancel_at_start: true, ..Control::default() })
    }

    /// A control cancelled at the work's `n`th look at its flag ([`check`], [`Pace`], the data
    /// writers' progress checks), to stop a command at each of its checks in turn and look at what
    /// Cancel leaves behind (#1562); `u64::MAX` never cancels, and counts the looks. Several
    /// threads share the count, so which of their looks is the `n`th can differ between runs.
    #[cfg(any(test, feature = "testing"))]
    pub fn cancelled_at_look(n: u64) -> Arc<Control> {
        Arc::new(Control { cancel_at_look: n, ..Control::default() })
    }

    /// How often the work under a [`Control::cancelled_once_started`] or
    /// [`Control::cancelled_at_look`] control looked at its flag: the tool's checks, and the data
    /// writers' (not those of whoever runs it, before and after). Always 0 for other controls.
    pub fn looked(&self) -> u64 {
        self.looked.load(Ordering::Relaxed)
    }

    /// Cancels a [`Control::cancelled_once_started`] control: called by [`crate::run_under`] once
    /// the work is about to start.
    pub(crate) fn cancel_if_started(&self) {
        if self.cancel_at_start {
            self.cancel();
        }
    }

    /// The flag, looked at by the work: counted for a test's control only, so an ordinary run's
    /// threads don't share a counter.
    fn looked_at(&self) -> bool {
        #[cfg(any(test, feature = "testing"))]
        let at = self.cancel_at_look;
        #[cfg(not(any(test, feature = "testing")))]
        let at = 0;
        if self.cancel_at_start || at > 0 {
            let looks = self.looked.fetch_add(1, Ordering::Relaxed) + 1;
            if looks >= at && at > 0 {
                self.cancel();
            }
        }
        self.is_cancelled()
    }

    /// Asks the tool to stop at its next check.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// The items (rows, features) done of those the tool's current step has, once it has said
    /// how many: `None` before, or for a tool that doesn't count.
    pub fn progress(&self) -> Option<(u64, u64)> {
        let total = self.total.load(Ordering::Relaxed);
        (total > 0).then(|| (self.done.load(Ordering::Relaxed).min(total), total))
    }

    /// What the tool's current step waits for, in English, when it is one that doesn't count.
    pub fn waiting(&self) -> Option<&'static str> {
        *self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Starts a step: one of `total` items, or one that waits.
    fn start_step(&self, total: u64, waiting: Option<&'static str>) {
        if self.counting() {
            self.done.store(0, Ordering::Relaxed);
            self.total.store(total, Ordering::Relaxed);
            *self.waiting.lock().unwrap_or_else(PoisonError::into_inner) = waiting;
        }
    }
}

/// The same flag and count reach the data crate's writers (an export run under the control):
/// their steps count here, and they stop when the run is cancelled.
impl rustgis_data::progress::Probe for Control {
    fn cancelled(&self) -> bool {
        self.looked_at()
    }
    fn begin(&self, total: u64) {
        self.start_step(total, None);
    }
    fn advance(&self, n: u64) {
        if self.counting() {
            self.done.fetch_add(n, Ordering::Relaxed);
        }
    }
    fn wait(&self, name: &'static str) {
        self.start_step(0, Some(name));
    }
}

impl Control {
    /// Whether the work's steps count: none of it runs [`uncounted`].
    fn counting(&self) -> bool {
        self.quiet.load(Ordering::Relaxed) == 0
    }
}

/// Runs `work` without counting its steps in the progress of the run on this thread, whose looks
/// at Cancel still stop it: for a piece of a step its caller counts itself (a block of a raster
/// made a block at a time), whose own steps would start the count again at each piece. Its
/// threads ([`crate::parallel`]) share the run's control, so they don't count either.
pub fn uncounted<T>(work: impl FnOnce() -> T) -> T {
    /// Counts the part as running while it lives, also as it unwinds.
    struct Quiet(Option<Arc<Control>>);
    impl Drop for Quiet {
        fn drop(&mut self) {
            if let Some(c) = &self.0 {
                c.quiet.fetch_sub(1, Ordering::Relaxed);
            }
        }
    }
    let control = current();
    if let Some(c) = &control {
        c.quiet.fetch_add(1, Ordering::Relaxed);
    }
    let _quiet = Quiet(control);
    work()
}

/// Carries the initiating request predicate to the data writer's last commit check as well as
/// its loops. Progress still belongs to the original control; revocation never changes its flag.
struct Progress {
    control: Option<Arc<Control>>,
    still: Option<rustgis_data::source::remote::Still>,
}

impl rustgis_data::progress::Probe for Progress {
    fn cancelled(&self) -> bool {
        self.control.as_ref().is_some_and(|c| c.looked_at()) || rustgis_data::source::remote::check_still(&self.still).is_err()
    }
    fn begin(&self, total: u64) {
        if let Some(control) = &self.control {
            rustgis_data::progress::Probe::begin(control.as_ref(), total);
        }
    }
    fn advance(&self, n: u64) {
        if let Some(control) = &self.control {
            rustgis_data::progress::Probe::advance(control.as_ref(), n);
        }
    }
    fn wait(&self, name: &'static str) {
        if let Some(control) = &self.control {
            rustgis_data::progress::Probe::wait(control.as_ref(), name);
        }
    }
}

/// Installs the existing progress carrier with the current owned request predicate. With no
/// explicit control, forwards the enclosing analysis run's, if any; authority is captured even
/// when no run control exists, for a synchronous command's file commit checks.
pub fn install_progress(control: Option<Arc<Control>>) -> rustgis_data::progress::Installed {
    let control = control.or_else(current);
    let still = rustgis_data::source::remote::current_still();
    rustgis_data::progress::install(Some(Arc::new(Progress { control, still })))
}

/// A tool stopped because it was asked to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cancelled;

/// The error text the `From<Cancelled>` conversions carry. [`crate::run_with`] replaces it with
/// its own "… was cancelled" message, which names the tool and how far it came.
pub(crate) const CANCELLED: &str = "cancelled";

impl From<Cancelled> for rustgis_data::DataError {
    fn from(_: Cancelled) -> Self {
        Self::Cancelled
    }
}

impl From<Cancelled> for String {
    fn from(_: Cancelled) -> String {
        CANCELLED.into()
    }
}

impl From<Cancelled> for &'static str {
    fn from(_: Cancelled) -> &'static str {
        CANCELLED
    }
}

thread_local! {
    static CURRENT: RefCell<Option<Arc<Control>>> = const { RefCell::new(None) };
}

/// Runs `work` outside the running control and request: for upkeep of the project that must end
/// whoever asked, which a Cancel or a scope withdrawn midway would leave half done.
pub fn uninterrupted<T>(work: impl FnOnce() -> T) -> T {
    let _current = install(None);
    let _data = rustgis_data::progress::install(None);
    rustgis_data::source::remote::with_captured_still(None, work)
}

/// The control of the run on this thread, if any.
pub fn current() -> Option<Arc<Control>> {
    CURRENT.with(|c| c.borrow().clone())
}

/// Makes `control` this thread's current one until the guard is dropped, which puts back the one
/// before (a tool run inside another's keeps the outer run's afterwards).
pub(crate) fn install(control: Option<Arc<Control>>) -> Installed {
    Installed(CURRENT.with(|c| c.replace(control)))
}

pub(crate) struct Installed(Option<Arc<Control>>);

impl Drop for Installed {
    fn drop(&mut self) {
        let before = self.0.take();
        // Never during the thread's teardown: a guard outlives nothing that late.
        let _ = CURRENT.try_with(|c| c.replace(before));
    }
}

/// Whether the run on this thread was asked to stop.
pub(crate) fn cancelled() -> bool {
    CURRENT.with(|c| c.borrow().as_ref().is_some_and(|c| c.looked_at()))
        || rustgis_data::source::remote::check_still(&rustgis_data::source::remote::current_still()).is_err()
}

/// Whether the run on this thread can be stopped while it goes ([`Control::stoppable`]), and so
/// takes no work cap.
pub(crate) fn uncapped() -> bool {
    CURRENT.with(|c| c.borrow().as_ref().is_some_and(|c| c.stoppable))
}

/// The work units (a distance, a ray step, a multiply-add) between two looks at the cancel flag
/// inside an item of a loop ([`Pace`]): a few milliseconds.
pub(crate) const PACE_WORK: usize = 1 << 22;

/// Coordinates processed per [`Pace`] slice when scanning or copying a single large geometry.
pub(crate) const COORD_PACE_CHUNK: usize = 65_536;

/// Looks at the cancel flag about every [`PACE_WORK`] units of work, within an item that may
/// take long on its own (a row of a wide grid without a work cap), so Cancel stops the run soon.
#[derive(Default)]
pub(crate) struct Pace(usize);

impl Pace {
    /// Whether to stop after `work` more units: once the run was asked to.
    pub(crate) fn stop(&mut self, work: usize) -> bool {
        self.0 = self.0.saturating_add(work);
        if self.0 < PACE_WORK {
            return false;
        }
        self.0 = 0;
        cancelled()
    }
}

/// Stops the tool when its run was asked to: call it between rows or features of a long loop.
pub(crate) fn check() -> Result<(), Cancelled> {
    if cancelled() { Err(Cancelled) } else { Ok(()) }
}

/// Starts counting a step of `total` items (rows, features) for the progress, from none done.
pub(crate) fn begin(total: usize) {
    CURRENT.with(|c| {
        if let Some(c) = c.borrow().as_ref().filter(|c| c.counting()) {
            c.start_step(total as u64, None);
        }
    });
}

/// Says that the first `done` items of the step are made: for a loop over them, at the top of each
/// (its index).
pub(crate) fn reached(done: usize) {
    CURRENT.with(|c| {
        if let Some(c) = c.borrow().as_ref().filter(|c| c.counting()) {
            c.done.store(done as u64, Ordering::Relaxed);
        }
    });
}

/// Counts every item of the step done: the tool has finished it (a loop counting with [`reached`]
/// otherwise ends one short).
pub(crate) fn finish() {
    CURRENT.with(|c| {
        if let Some(c) = c.borrow().as_ref().filter(|c| c.counting()) {
            c.done.store(c.total.load(Ordering::Relaxed), Ordering::Relaxed);
        }
    });
}

/// Counts `n` more items of the step done.
pub(crate) fn advance(n: usize) {
    CURRENT.with(|c| {
        if let Some(c) = c.borrow().as_ref().filter(|c| c.counting()) {
            c.done.fetch_add(n as u64, Ordering::Relaxed);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A step that waits has a name and no count, through the writers' probe too; the next counted
    /// step takes its place.
    #[test]
    fn a_step_that_waits_has_a_name_instead_of_a_count() {
        use rustgis_data::progress;
        use std::sync::atomic::AtomicBool;
        let control = Control::new();
        let _probe = install_progress(Some(control.clone()));
        progress::begin(4);
        progress::step(3).unwrap();
        assert_eq!((control.progress(), control.waiting()), (Some((3, 4)), None));
        progress::without_counting(|| progress::wait("Not this one"));
        assert_eq!((control.progress(), control.waiting()), (Some((3, 4)), None));
        {
            let _stop = progress::also_stop_when(Arc::new(AtomicBool::new(false)));
            progress::wait("The server works");
        }
        assert_eq!((control.progress(), control.waiting()), (None, Some("The server works")));
        progress::begin(2);
        assert_eq!((control.progress(), control.waiting()), (Some((0, 2)), None));
    }

    /// A control cancelled once its run starts passes the check before the work, is cancelled for
    /// the work's own looks, and counts them: work that looks stops, work that doesn't is seen.
    #[test]
    fn a_control_cancelled_once_started_counts_the_works_looks() {
        let control = Control::cancelled_once_started();
        let looks = crate::run_under("Looks", &control, || {
            check()?;
            Ok::<_, String>(())
        });
        let looks = looks.unwrap_err();
        assert!(looks.contains("Looks was cancelled"));
        assert_eq!(control.looked(), 1);
        let blind = Control::cancelled_once_started();
        let res = crate::run_under("Blind", &blind, || Ok::<_, String>(()));
        let Err(blind_error) = res else { panic!("cancelled all the same, by whoever ran it") };
        assert_eq!(blind.looked(), 0, "but the work never looked");
        // An ordinary control isn't cancelled by starting.
        let plain = Control::new();
        assert!(crate::run_under("Plain", &plain, || Ok::<_, String>(())).is_ok());
        assert_eq!(crate::run_under::<()>("Plain", &plain, || Err("ordinary failure".into())), Err("ordinary failure".into()));
        let before = Control::new();
        before.cancel();
        let before = crate::run_under::<()>("Before", &before, || panic!("cancelled work started")).unwrap_err();
        let counted = Control::cancelled_once_started();
        let counted = crate::run_under::<()>("Counted", &counted, || {
            begin(10);
            advance(2);
            check()?;
            Ok(())
        })
        .unwrap_err();
        assert!(counted.contains("20%"), "{counted}");
        let revoked_control = Control::new();
        revoked_control.cancel();
        let revoked = rustgis_data::source::remote::with_still(Arc::new(|| false), || {
            crate::run_under::<()>("Revoked", &revoked_control, || panic!("revoked work started"))
        })
        .unwrap_err();
        let code = |text: &str| rustgis_data::error::ErrorCode::from_message(text).map(|c| c.spec().id);
        assert_ne!(code(&revoked), Some("error.operation-cancelled"));
        assert_eq!([code(&looks), code(&blind_error), code(&before), code(&counted)], [Some("error.operation-cancelled"); 4]);
    }

    /// A control cancelled at the `n`th look lets the looks before it pass, and `u64::MAX` only
    /// counts them.
    #[test]
    fn a_control_cancelled_at_a_look_stops_there() {
        let control = Control::cancelled_at_look(3);
        let mut passed = 0;
        let res = crate::run_under("Loop", &control, || {
            for _ in 0..10 {
                check()?;
                passed += 1;
            }
            Ok::<_, String>(())
        });
        assert!(res.unwrap_err().contains("Loop was cancelled"));
        assert_eq!((passed, control.looked()), (2, 3));
        let counting = Control::cancelled_at_look(u64::MAX);
        assert!(crate::run_under("Count", &counting, || (0..5).try_for_each(|_| check()).map_err(String::from)).is_ok());
        assert_eq!(counting.looked(), 5);
    }

    /// Revocation during real file construction must reach the data writer's final rename,
    /// even though the person did not press Cancel. Its prior file and the next run survive.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_owned_write_rechecks_authority_before_installing_its_file() -> Result<(), Box<dyn std::error::Error>> {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("rustgis-owned-progress-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("output");
        std::fs::write(&path, b"before")?;
        let live = Arc::new(AtomicBool::new(true));
        let current = live.clone();
        let control = Control::new();
        for controlled in [true, false] {
            live.store(true, Ordering::SeqCst);
            std::fs::write(&path, b"before")?;
            let current = current.clone();
            let result = rustgis_data::source::remote::with_still(Arc::new(move || current.load(Ordering::SeqCst)), || {
                let write = || {
                    let written: std::io::Result<()> = rustgis_data::io::write_atomic_with(&path, |out| {
                        out.write_all(b"replacement")?;
                        live.store(false, Ordering::SeqCst);
                        Ok(())
                    });
                    assert!(written.is_err(), "revocation must stop the actual file commit");
                    written.map_err(|e| e.to_string())
                };
                if controlled {
                    crate::run_under("Export", &control, write)
                } else {
                    let _progress = install_progress(None);
                    write()
                }
            });
            assert!(result.is_err());
            assert_eq!(std::fs::read(&path)?, b"before");
            assert!(!control.is_cancelled(), "revocation did not change the user's cancel flag");
            rustgis_data::io::write_atomic(&path, b"next run")?;
            assert_eq!(std::fs::read(&path)?, b"next run");
        }
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn a_run_sees_its_own_control_and_the_one_before_comes_back() {
        assert!(current().is_none() && check().is_ok());
        let outer = Control::new();
        {
            let _g = install(Some(outer.clone()));
            begin(10);
            advance(4);
            assert_eq!(outer.progress(), Some((4, 10)));
            let inner = Control::new();
            {
                let _g = install(Some(inner.clone()));
                inner.cancel();
                assert_eq!(check(), Err(Cancelled));
            }
            assert!(check().is_ok(), "the outer run wasn't cancelled");
            outer.cancel();
            assert!(cancelled());
        }
        assert!(current().is_none() && check().is_ok());
    }

    #[test]
    fn only_a_stoppable_run_is_uncapped_and_pace_sees_its_cancel() {
        assert!(!uncapped(), "no run");
        {
            let _g = install(Some(Control::new()));
            assert!(!uncapped(), "a run nobody can stop keeps its caps");
        }
        let c = Control::stoppable();
        let _g = install(Some(c.clone()));
        assert!(uncapped());
        let mut pace = Pace::default();
        assert!(!pace.stop(PACE_WORK), "not cancelled");
        c.cancel();
        assert!(!pace.stop(1), "not looked at again before PACE_WORK more");
        assert!(pace.stop(PACE_WORK));
    }

    #[test]
    fn no_progress_before_a_step_is_counted() {
        let c = Control::new();
        assert_eq!(c.progress(), None);
        let _g = install(Some(c.clone()));
        begin(3);
        advance(5);
        assert_eq!(c.progress(), Some((3, 3)), "never past the total");
    }
}
