//! Host turns for bounded browser work. A scheduler must resume on a later event-loop turn.
use std::cell::RefCell;
use std::sync::Arc;

/// Completion of a host turn, including failure to schedule it.
pub type Resume = Box<dyn FnOnce(Result<(), String>) + Send>;

#[derive(Clone)]
pub(crate) struct Scheduler(Arc<dyn Fn(Resume) + Send + Sync>);
thread_local! {
    static SCHEDULER: RefCell<Option<Scheduler>> = const { RefCell::new(None) };
}

/// Installs the current browser thread's scheduler. Native workers do not need one.
/// The callback must run once on a later host turn, including when work is already cached.
pub fn install(schedule: impl Fn(Resume) + Send + Sync + 'static) {
    SCHEDULER.with(|slot| *slot.borrow_mut() = Some(Scheduler(Arc::new(schedule))));
}

pub(crate) fn current() -> Option<Scheduler> {
    SCHEDULER.with(|slot| slot.borrow().clone())
}
impl Scheduler {
    pub(crate) fn resume(&self, then: Resume) {
        let capture = rustgis_data::diagnostics::Capture::current();
        let still = crate::render::rustgis_tiles::cache::current_still();
        (self.0)(Box::new(move |result| {
            let _capture = capture.enter();
            rustgis_data::source::remote::with_captured_still(still, || then(result));
        }));
    }
}

#[cfg(test)]
pub(crate) struct Restore(Option<Scheduler>);
#[cfg(test)]
impl Drop for Restore {
    fn drop(&mut self) {
        SCHEDULER.with(|slot| *slot.borrow_mut() = self.0.take());
    }
}
#[cfg(test)]
pub(crate) fn scoped(schedule: impl Fn(Resume) + Send + Sync + 'static) -> Restore {
    let before = current();
    install(schedule);
    Restore(before)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::rustgis_tiles::cache;
    use std::sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    };
    #[test]
    fn scheduled_turn_restores_public_reach_and_cancellation_without_leaking_context() {
        let queued = Arc::new(Mutex::new(None::<Resume>));
        let put = queued.clone();
        let _scheduler = scoped(move |resume| *put.lock().unwrap() = Some(resume));
        let live = Arc::new(AtomicBool::new(true));
        let held = live.clone();
        let ran = Arc::new(AtomicBool::new(false));
        let called = ran.clone();
        let before = rustgis_data::source::remote::requests_held();
        cache::held_to_public(true, || {
            cache::with_still(Arc::new(move || held.load(Ordering::SeqCst)), || {
                current().unwrap().resume(Box::new(move |result| {
                    result.unwrap();
                    assert!(rustgis_data::source::remote::requests_held());
                    assert!(cache::check_still(&cache::current_still()).is_err());
                    called.store(true, Ordering::SeqCst);
                }));
            })
        });
        live.store(false, Ordering::SeqCst);
        let turn = queued.lock().unwrap().take().unwrap();
        turn(Ok(()));
        assert!(ran.load(Ordering::SeqCst));
        assert_eq!(rustgis_data::source::remote::requests_held(), before);
    }
}
