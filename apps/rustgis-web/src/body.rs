//! The production decoded Fetch-body reader, also exercised by the Chrome regression fixture.
//! Range/budget decisions follow #4007; cancellation must not delay or replace a refusal.
use rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::cache::{part_len, range_len};
use wasm_bindgen::JsCast as _;

#[derive(Debug, PartialEq)]
pub(crate) enum Error {
    Range,
    /// A part answered as one (206) with more octets than asked for (#4590).
    LongerPart,
    TooLarge(u64),
    HeaderTooLarge(u64),
    Stalled,
    /// Past the read's overall time limit (`cache::read_time_limit`), however steadily it came in.
    PastLimit,
    Read(String),
}

thread_local! {
    // Reuse one handler, without a Rust task retained by a never-settling cancellation.
    static IGNORE_CANCEL: wasm_bindgen::closure::Closure<dyn FnMut(wasm_bindgen::JsValue)> =
        wasm_bindgen::closure::Closure::new(|_| {});
}

/// Best effort: consume rejections, but never await an underlying source's cancellation.
pub(crate) fn cancel(promise: js_sys::Promise) {
    IGNORE_CANCEL.with(|ignore| {
        let _ = promise.catch(ignore);
    });
}

/// How long a tile or document fetch may go without anything coming in: the answer's headers,
/// or the next part of its body. A slow but steady answer is never cut off; one that stalls is
/// given up, so it doesn't stay under way forever, holding its server's place in the queue.
/// So are a picture the pop-up fetches and the parts of a file read in place. Whole downloads
/// the user asked for have none (`cache::gives_up_when_stalled`).
pub(crate) const STALL_MS: i32 = 30_000;

/// What a step of a fetch waits for, or `None` once it has gone `ms` with nothing (the fetch is
/// then aborted through `abort`).
pub(crate) async fn unless_stalled(
    step: js_sys::Promise,
    abort: Option<&web_sys::AbortController>,
    ms: i32,
) -> Option<Result<wasm_bindgen::JsValue, wasm_bindgen::JsValue>> {
    let Some(abort) = abort else { return Some(wasm_bindgen_futures::JsFuture::from(step).await) };
    let stalled = wasm_bindgen::JsValue::from_str("rustgis-stalled");
    let marker = stalled.clone();
    let handle = std::cell::Cell::new(None);
    let timer = js_sys::Promise::new(&mut |resolve, _| {
        if let Some(w) = web_sys::window() {
            handle.set(w.set_timeout_with_callback_and_timeout_and_arguments_1(&resolve, ms, &marker).ok());
        }
    });
    let raced = wasm_bindgen_futures::JsFuture::from(js_sys::Promise::race(&js_sys::Array::of2(&step, &timer))).await;
    // Answered in time: the timer goes, rather than one waiting out every step of every fetch.
    if let (Some(w), Some(h)) = (web_sys::window(), handle.get()) {
        w.clear_timeout_with_handle(h);
    }
    if raced.as_ref().is_ok_and(|v| *v == stalled) {
        abort.abort();
        return None;
    }
    Some(raced)
}

/// How long a step of a fetch may wait: `stall` ms, or what is left before its `deadline` (its
/// overall time limit) when that comes first, with `true`. `None` once the deadline has passed.
pub(crate) fn step_ms(stall: i32, deadline: Option<web_time::Instant>, now: web_time::Instant) -> Option<(i32, bool)> {
    let Some(deadline) = deadline else { return Some((stall, false)) };
    let left = deadline.saturating_duration_since(now);
    if left.is_zero() {
        return None;
    }
    // At least a millisecond: what is left is waited for, never a zero-length timer.
    let left = i32::try_from(left.as_millis()).unwrap_or(i32::MAX).max(1);
    Some(if left < stall { (left, true) } else { (stall, false) })
}

/// Reads `resp`'s body, at most `max` bytes. Each chunk may take [`STALL_MS`]; with a `deadline`
/// (the read's overall time limit), the whole body must have come in by then, however steadily it
/// comes, or it is given up as [`Error::PastLimit`], the fetch aborted and nothing of it kept.
pub(crate) async fn read(
    resp: &web_sys::Response,
    max: u64,
    range: Option<(u64, u64)>,
    tail: Option<u64>,
    abort: Option<&web_sys::AbortController>,
    deadline: Option<web_time::Instant>,
    err: impl Fn(wasm_bindgen::JsValue) -> String,
) -> Result<Vec<u8>, Error> {
    // The last bytes asked for and the whole file answered: fine when it is no longer.
    let whole_tail = tail.filter(|_| resp.status() != 206);
    let max = match whole_tail {
        Some(n) => n.saturating_add(1).min(max),
        None => max,
    };
    // A range asked for and the whole file answered (200): fine for a range from the start that
    // holds the whole file (a small archive), checked once it's read; else no ranges.
    let whole = range.is_some() && resp.status() != 206;
    if range.is_some_and(|(a, _)| whole && a > 0) {
        return Err(Error::Range);
    }
    // One byte past such a range is read, no further (#3936): a longer file is a server
    // without ranges, however large. The decoded bytes only: a gzipped answer's header gives
    // its wire length, which can pass the range while the file fits.
    let range_cap = range.filter(|_| whole).and_then(|(a, b)| range_len(a, b)).map(|n| n.saturating_add(1)).filter(|&n| n <= max);
    // A part answered as one (206) holds no more than was asked for: a longer body isn't that
    // part, whatever its `Content-Range` says (#4590), unless it is the whole file, stored gzipped.
    let header = |name| resp.headers().get(name).ok().flatten();
    let sent = header("content-length").and_then(|v| v.trim().parse().ok());
    let part_cap = part_len(range, tail, header("content-range").as_deref(), sent).filter(|&n| resp.status() == 206 && n <= max);
    let read_max = range_cap.or(part_cap).unwrap_or(max);
    let no_ranges = whole_tail.is_some() || range_cap.is_some();
    // Fonts are at most about 10 MB and plugins 64 MB; refuse anything larger than allowed, by
    // header when there is one and by the downloaded size otherwise.
    if let Ok(Some(len)) = resp.headers().get("content-length").map(|v| v.and_then(|s| s.parse::<u64>().ok()))
        && len > max
    {
        // The last bytes or a range asked for and a longer file answered: no ranges, as on
        // the desktop, so it is downloaded whole.
        if no_ranges {
            return Err(Error::Range);
        }
        if part_cap.is_some() {
            return Err(Error::LongerPart);
        }
        return Err(Error::HeaderTooLarge(len));
    }
    // Read a chunk at a time, so a body larger than allowed (whatever its header said) is cut
    // off as soon as it is, never held whole.
    // Sized by the header when there is one (checked above), so the chunks don't reallocate.
    let len = resp.headers().get("content-length").ok().flatten().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
    let mut bytes: Vec<u8> = Vec::with_capacity(usize::try_from(len.min(read_max)).unwrap_or(0));
    if let Some(body) = resp.body() {
        let reader: web_sys::ReadableStreamDefaultReader =
            body.get_reader().dyn_into().map_err(|_| Error::Read("the response has no readable body".to_string()))?;
        loop {
            // Headers came and then the body stalled: given up as a fetch that doesn't answer.
            // (Aborting the fetch has cancelled its body too.)
            // Past the overall limit: given up, the fetch aborted and its body cancelled.
            let past = |reader: &web_sys::ReadableStreamDefaultReader| {
                if let Some(a) = abort {
                    a.abort();
                }
                cancel(reader.cancel());
                Error::PastLimit
            };
            let Some((wait, limited)) = step_ms(STALL_MS, deadline, web_time::Instant::now()) else {
                return Err(past(&reader));
            };
            let Some(chunk) = unless_stalled(reader.read(), abort, wait).await else {
                return Err(if limited { past(&reader) } else { Error::Stalled });
            };
            let chunk = chunk.map_err(|e| Error::Read(err(e)))?;
            if js_sys::Reflect::get(&chunk, &"done".into()).ok().and_then(|d| d.as_bool()).unwrap_or(true) {
                break;
            }
            let value = js_sys::Uint8Array::new(&js_sys::Reflect::get(&chunk, &"value".into()).map_err(|e| Error::Read(err(e)))?);
            let n = value.length() as usize;
            // The byte past a range already shows a longer file: refused now, not after
            // waiting for a chunk that may never come.
            let limit = range_cap.map_or(read_max, |c| c.saturating_sub(1));
            if (bytes.len() + n) as u64 > limit {
                cancel(reader.cancel());
                if no_ranges {
                    return Err(Error::Range);
                }
                if part_cap.is_some() {
                    return Err(Error::LongerPart);
                }
                return Err(Error::TooLarge(max));
            }
            let at = bytes.len();
            bytes.resize(at + n, 0);
            value.copy_to(bytes.get_mut(at..).unwrap_or_default());
        }
    }
    if let Some((a, b)) = range.filter(|_| whole)
        && range_len(a, b).is_some_and(|len| bytes.len() as u64 > len)
    {
        return Err(Error::Range);
    }
    if whole_tail.is_some_and(|n| bytes.len() as u64 > n) {
        return Err(Error::Range);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::step_ms;
    use web_time::{Duration, Instant};

    /// A body coming in steadily, a chunk each second, waits the stall guard's 30 s for each
    /// chunk without an overall limit, however long it goes on; with one, each wait shrinks to
    /// what is left and the read is given up once it has passed (#3883).
    #[test]
    fn a_steady_body_is_given_up_at_its_overall_limit() {
        let start = Instant::now();
        let deadline = start + Duration::from_secs(5);
        let mut at = start;
        let mut waits = Vec::new();
        // A chunk a second: never stalled, so only the overall limit ends it.
        while let Some(step) = step_ms(30_000, Some(deadline), at) {
            waits.push(step);
            at += Duration::from_secs(1);
        }
        assert_eq!(waits, [(5000, true), (4000, true), (3000, true), (2000, true), (1000, true)]);
        assert_eq!(step_ms(30_000, None, start + Duration::from_secs(3600)), Some((30_000, false)));
        // Far from its limit, the stall guard is what a step waits for.
        assert_eq!(step_ms(30_000, Some(start + Duration::from_secs(300)), start), Some((30_000, false)));
        // Less than a millisecond left is still a wait, not a zero-length timer.
        assert_eq!(step_ms(30_000, Some(start + Duration::from_micros(10)), start), Some((1, true)));
    }
}
