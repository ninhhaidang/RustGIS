//! Runs the production Fetch-body reader against actual browser streams. No app-only test API.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#[cfg(target_arch = "wasm32")]
#[path = "../src/body.rs"]
mod body;

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen(inline_js = "
export async function response(kind) {
    if (kind.startsWith('gzip')) return fetch('/' + kind);
    globalThis.rangeReads = 0;
    globalThis.rangeCancelled = false;
    if (kind === 'empty') return new Response(null);
    if (kind === 'partial') return new Response(new Uint8Array(4), {status: 206});
    if (kind === 'partial-header') return new Response(new Uint8Array(5), {status: 206, headers: {'Content-Length': '5'}});
    if (kind.startsWith('steady')) {
        // A byte every 20 ms, never stalling: 'steady' never ends, 'steady-5' ends after five.
        // Counted by its own stream: a cancelled one's pull under way still ends after this starts.
        let sent = 0;
        return new Response(new ReadableStream({
            async pull(c) {
                await new Promise(ok => setTimeout(ok, 20));
                c.enqueue(new Uint8Array(1));
                if (kind === 'steady-5' && ++sent === 5) c.close();
            },
            cancel() { globalThis.rangeCancelled = true; }
        }, {highWaterMark: 0}));
    }
    const stream = new ReadableStream({
        pull(c) {
            globalThis.rangeReads++;
            c.enqueue(new Uint8Array(kind === 'fits' ? 4 : 5));
            if (kind === 'fits') c.close();
        },
        cancel() {
            globalThis.rangeCancelled = true;
            if (kind === 'pending') return new Promise(() => {});
            if (kind === 'rejected') return Promise.reject(new Error('cancel refused'));
        }
    }, {highWaterMark: 0});
    return new Response(stream, kind === 'header' ? {headers: {'Content-Length': '5'}} : kind === 'partial-unknown' ? {status: 206} : {});
}
export function cancelledAfter(reads) { return globalThis.rangeCancelled && globalThis.rangeReads === reads; }
export function cancelled() { return globalThis.rangeCancelled; }
export function report(text) { document.body.textContent = text; }
// Let the browser deliver unhandled-rejection events before reporting success.
export function turn() { return new Promise(ok => requestAnimationFrame(() => requestAnimationFrame(ok))); }
")]
extern "C" {
    #[wasm_bindgen(catch)]
    async fn response(kind: &str) -> Result<wasm_bindgen::JsValue, wasm_bindgen::JsValue>;
    #[wasm_bindgen(js_name = cancelledAfter)]
    fn cancelled_after(reads: u32) -> bool;
    fn cancelled() -> bool;
    fn report(text: &str);
    async fn turn();
}

#[cfg(target_arch = "wasm32")]
async fn run() -> Result<usize, String> {
    use body::Error::{HeaderTooLarge, LongerPart, Range, TooLarge};
    use wasm_bindgen::JsCast as _;
    // Same production range/status/budget inputs as fetch_reached. A 206 holds at most the part
    // asked for (#4590); equal-budget prefixes preserve #4007's budget-error behavior.
    let cases = [
        ("gzip", 1024, Some((0, 3)), None, Ok(4)),
        // A file stored gzipped and answered whole (206), by a `Content-Range` counting the octets it
        // takes, or with none a page can read; the first ones of a longer file aren't.
        ("gzip-whole", 1024, Some((0, 99)), None, Ok(200)),
        ("gzip-whole", 1024, None, Some(100), Ok(200)),
        ("gzip-hidden", 1024, Some((0, 99)), None, Ok(200)),
        ("gzip-hidden", 1024, None, Some(100), Ok(200)),
        ("gzip-part", 1024, Some((0, 99)), None, Err(LongerPart)),
        ("empty", 1024, Some((0, 3)), None, Ok(0)),
        ("fits", 1024, Some((0, 3)), None, Ok(4)),
        ("partial", 1024, Some((1, 4)), None, Ok(4)),
        ("partial", 1024, Some((1, 9)), None, Ok(4)),
        ("partial", 1024, None, Some(4), Ok(4)),
        ("partial", 1024, Some((1, 2)), None, Err(LongerPart)),
        ("partial", 1024, None, Some(3), Err(LongerPart)),
        ("partial", 3, Some((1, 4)), None, Err(TooLarge(3))),
        ("partial-header", 4, Some((0, 2)), None, Err(LongerPart)),
        ("partial-header", 4, None, Some(8), Err(HeaderTooLarge(5))),
        ("partial-unknown", 1024, Some((1, 4)), None, Err(LongerPart)),
        ("partial-unknown", 1024, None, Some(3), Err(LongerPart)),
        ("header", 1024, Some((0, 3)), None, Err(Range)),
        ("unknown", 1024, Some((0, 3)), None, Err(Range)),
        ("pending", 1024, Some((0, 3)), None, Err(Range)),
        ("rejected", 1024, Some((0, 3)), None, Err(Range)),
        ("unknown", 4, Some((0, 1023)), None, Err(TooLarge(4))),
        ("header", 4, None, None, Err(HeaderTooLarge(5))),
        ("header", 4, Some((0, 3)), Some(4), Err(Range)),
        ("header", 4, Some((0, 3)), None, Err(HeaderTooLarge(5))),
        ("unknown", 1024, None, Some(4), Err(Range)),
        ("header", 1024, None, Some(4), Err(Range)),
        ("unknown", 4, None, Some(1024), Err(Range)),
        ("header", 4, Some((0, 2)), None, Err(Range)),
        ("header", 4, Some((0, 4)), None, Err(HeaderTooLarge(5))),
        ("unknown", 4, Some((0, 3)), None, Err(TooLarge(4))),
        ("unknown", 4, Some((0, 4)), None, Err(TooLarge(4))),
        ("header", 4, None, Some(1024), Err(Range)),
        ("unknown", 1024, Some((1, 4)), None, Err(Range)),
        ("fits", 1024, None, Some(4), Ok(4)),
        ("pending", 4, None, None, Err(TooLarge(4))),
        ("rejected", 4, None, None, Err(TooLarge(4))),
    ];
    let count = cases.len();
    for (kind, max, range, tail, expected) in cases {
        let resp = response(kind).await.map_err(|e| format!("{e:?}"))?.dyn_into::<web_sys::Response>().map_err(|e| format!("{e:?}"))?;
        let actual = body::read(&resp, max, range, tail, None, None, |e| format!("{e:?}")).await.map(|v| v.len());
        if actual != expected {
            return Err(format!("{kind}: range {range:?}, tail {tail:?}, budget {max}: expected {expected:?}, got {actual:?}"));
        }
        // A suffix retains #4007's one-byte probe: a five-byte chunk at that limit is
        // followed by one more pull. Ignored prefixes and ordinary budgets stop on pull one.
        let pulls = if tail == Some(4) && range.is_none() { 2 } else { 1 };
        if matches!(kind, "unknown" | "pending" | "rejected" | "partial-unknown")
            && expected.is_err()
            && (kind == "partial-unknown" || range.is_none_or(|(a, _)| a == 0))
            && !cancelled_after(pulls)
        {
            return Err(format!("{kind}: did not cancel after {pulls} overflowing chunk(s)"));
        }
    }
    // A body coming in steadily, never stalling, past its overall time limit (a data cube
    // summary's read, #3883): given up, its stream cancelled and nothing of it kept. One that
    // ends within its limit is read whole.
    let limited = [("steady", Err(body::Error::PastLimit)), ("steady-5", Ok(5))];
    let count = count + limited.len();
    for (kind, expected) in limited {
        let resp = response(kind).await.map_err(|e| format!("{e:?}"))?.dyn_into::<web_sys::Response>().map_err(|e| format!("{e:?}"))?;
        let abort = web_sys::AbortController::new().map_err(|e| format!("{e:?}"))?;
        let limit = if expected.is_ok() { 5_000 } else { 300 };
        let deadline = web_time::Instant::now() + web_time::Duration::from_millis(limit);
        let actual = body::read(&resp, 1 << 20, None, None, Some(&abort), Some(deadline), |e| format!("{e:?}")).await.map(|v| v.len());
        if actual != expected {
            return Err(format!("{kind}: limit {limit} ms: expected {expected:?}, got {actual:?}"));
        }
        if expected.is_err() && !(cancelled() && abort.signal().aborted()) {
            return Err(format!("{kind}: past its limit, the read wasn't aborted and its body cancelled"));
        }
    }
    turn().await;
    Ok(count)
}

#[cfg(target_arch = "wasm32")]
fn main() {
    wasm_bindgen_futures::spawn_local(async {
        match run().await {
            Ok(count) => report(&format!("PASSED: {count} browser range-body cases")),
            Err(e) => report(&format!("FAILED: {e}")),
        }
    });
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {}
