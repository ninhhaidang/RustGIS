//! The wait a busy server asks for: a 429 or 503 whose `Retry-After` says, in seconds or as an
//! HTTP date, when to come back. `stac.download`, a command reading a service's feature pages and
//! the app's background reader of them each ask once more then.

use std::time::Duration;

use crate::render::rustgis_tiles::cache;

/// The longest a server's own "try again in" is waited for. A longer one is a refusal.
const MOST_WAIT: Duration = Duration::from_secs(30);

/// How long to wait before asking again, when the failed request's `error` is a refusal that names
/// a wait of [`MOST_WAIT`] at most (see [`cache::retry_after`]).
pub fn short_wait(error: &str) -> Option<Duration> {
    cache::retry_after(error).filter(|wait| *wait <= MOST_WAIT)
}

/// Waits for `wait` on the calling thread, looking at Cancel and at whether the request is still
/// wanted: an error as soon as either stops it. It doesn't check the thread: callers keep it off
/// the window's.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn wait_out(wait: Duration) -> Result<(), String> {
    let until = web_time::Instant::now() + wait;
    loop {
        stopped()?;
        let left = until.saturating_duration_since(web_time::Instant::now());
        if left.is_zero() {
            return Ok(());
        }
        std::thread::sleep(left.min(Duration::from_millis(100)));
    }
}

/// An error once the run was cancelled or its request is no longer wanted.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn stopped() -> Result<(), String> {
    rustgis_data::progress::check().map_err(|e| e.to_string())?;
    cache::check_still(&cache::current_still())
}
