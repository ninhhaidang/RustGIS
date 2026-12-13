//! Reading a STAC search with callbacks (#3883): a document asked for is answered later, so the
//! browser, which can't wait, searches as the desktop does. A STAC API's pages, one after another
//! ([`pages_async`]), and a static collection's documents a few at a time ([`read_all_async`],
//! for [`super::dated::search_async`]). The blocking searches wait for these, so both read the
//! same way: on the desktop each document is still read with [`crate::cache::download_blocking`],
//! on a thread of its own ([`blocking_fetch`]).

use std::sync::{Arc, Mutex};

use super::Item;
use super::catalog::AT_ONCE;

/// What a document asked for is answered with: its bytes, or why it couldn't be read.
pub type Answer<'a> = Box<dyn FnOnce(Result<Vec<u8>, String>) + Send + 'a>;

/// How a search asks for a document: `fetch(address, answer)`, `answer` called once, now or later,
/// on any thread. Its lifetime lets a caller that answers at once (a test, a fetch that waits)
/// borrow what it reads from.
pub type AsyncFetch<'a> = Arc<dyn Fn(&str, Answer<'a>) + Send + Sync + 'a>;

/// What [`read_all_async`] gives once every document has answered: the answers, in their order.
pub type Answers<'a> = Box<dyn FnOnce(Vec<Result<Vec<u8>, String>>) + Send + 'a>;

/// What [`pages_async`] gives: every page's items, or why the search ended without them.
pub type PagesDone<'a> = Box<dyn FnOnce(Result<Vec<Item>, String>) + Send + 'a>;

/// Reads `urls` with `fetch`, [`AT_ONCE`] under way at a time, and gives `done` their answers in
/// the order asked. Each is asked for within the request context the call was made in, so a
/// request withdrawn meanwhile isn't sent. An answer that comes at once is taken in place, and
/// this goes on asking without calling itself again (a long list doesn't nest).
pub fn read_all_async<'a>(urls: Vec<String>, fetch: AsyncFetch<'a>, done: Answers<'a>) {
    if urls.is_empty() {
        return done(Vec::new());
    }
    let n = urls.len();
    let read = Arc::new(ReadAll {
        urls,
        fetch,
        still: crate::cache::current_still(),
        state: Mutex::new(ReadState { got: (0..n).map(|_| None).collect(), next: 0, in_flight: 0, asking: false, done: Some(done) }),
    });
    ask_more(&read);
}

/// Documents being read by [`read_all_async`]: what doesn't change while they are.
struct ReadAll<'a> {
    urls: Vec<String>,
    fetch: AsyncFetch<'a>,
    still: Option<crate::cache::Still>,
    state: Mutex<ReadState<'a>>,
}

/// What changes as they are read.
struct ReadState<'a> {
    got: Vec<Option<Result<Vec<u8>, String>>>,
    next: usize,
    in_flight: usize,
    /// Someone is asking for the next documents: an answer that comes at once leaves it to them.
    asking: bool,
    done: Option<Answers<'a>>,
}

impl<'a> ReadAll<'a> {
    fn state(&self) -> std::sync::MutexGuard<'_, ReadState<'a>> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Asks for the next documents while fewer than [`AT_ONCE`] are under way, and answers once all
/// have answered.
fn ask_more<'a>(read: &Arc<ReadAll<'a>>) {
    {
        let mut state = read.state();
        if state.asking || state.done.is_none() {
            return;
        }
        state.asking = true;
    }
    loop {
        let k = {
            let mut state = read.state();
            if state.next < read.urls.len() && state.in_flight < AT_ONCE {
                state.next += 1;
                state.in_flight += 1;
                state.next - 1
            } else {
                state.asking = false;
                // Every answer and the end taken together: another answer can't find them gone.
                let ended = (state.in_flight == 0 && state.next >= read.urls.len())
                    .then(|| state.done.take().map(|done| (done, std::mem::take(&mut state.got))))
                    .flatten();
                drop(state);
                if let Some((done, got)) = ended {
                    done(got.into_iter().map(|g| g.unwrap_or_else(|| Err("the read ended without an answer".into()))).collect());
                }
                return;
            }
        };
        let answered = read.clone();
        let url = read.urls.get(k).cloned().unwrap_or_default();
        crate::cache::with_optional_still(read.still.clone(), || {
            (read.fetch)(
                &url,
                Box::new(move |r| {
                    {
                        let mut state = answered.state();
                        if let Some(slot) = state.got.get_mut(k) {
                            *slot = Some(r);
                        }
                        state.in_flight = state.in_flight.saturating_sub(1);
                    }
                    ask_more(&answered);
                }),
            );
        });
    }
}

/// The scheme, user part, host and port of an address, lower-case, the scheme's own port left
/// out (`https://host:443` is `https://host`): `None` for an address with no scheme.
fn host_of(u: &str) -> Option<String> {
    let u = crate::logins::inner(u);
    u.split_once("://").map(|(scheme, r)| {
        let authority = r.split(['/', '?', '#']).next().unwrap_or("");
        let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h).to_ascii_lowercase();
        let scheme = scheme.to_ascii_lowercase();
        let default = if scheme == "https" { ":443" } else { ":80" };
        format!("{scheme}://{}", host.strip_suffix(default).unwrap_or(&host))
    })
}

/// Reads a STAC API search's pages from `first` on, one after another, and gives `done` their
/// items: at most `max_items` (more is an error), in at most `max_pages` pages (more is an error).
/// An empty page, a next link back to a page already read, or one on another host than `first`'s
/// (an address with no host takes no next link) ends it.
/// Every page is asked for within the request context the search was asked in, whichever thread
/// or turn the page before it answered on (#3883).
pub fn pages_async<'a>(first: String, max_items: usize, max_pages: usize, fetch: AsyncFetch<'a>, done: PagesDone<'a>) {
    let host = host_of(&first);
    let still = crate::cache::current_still();
    let turn = Mutex::new(Turn { asking: false, ready: None });
    next_page(
        Arc::new(Pages { host, max_items, max_pages, fetch, still, turn }),
        Step { next: Some(first), read: Vec::new(), items: Vec::new(), done },
    );
}

/// A search's pages being read by [`pages_async`]: what doesn't change while they are.
struct Pages<'a> {
    host: Option<String>,
    max_items: usize,
    max_pages: usize,
    fetch: AsyncFetch<'a>,
    /// The request context the search was asked in.
    still: Option<crate::cache::Still>,
    /// Whose turn it is to ask for the next page.
    turn: Mutex<Turn<'a>>,
}

/// Where a search is between its pages: the page to read next, those read, their items.
struct Step<'a> {
    next: Option<String>,
    read: Vec<String>,
    items: Vec<Item>,
    done: PagesDone<'a>,
}

/// While a page is being asked for, the step its answer gives, if it comes at once: the asking
/// loop takes it, so a search of many pages answered at once doesn't nest each in the one before.
struct Turn<'a> {
    asking: bool,
    ready: Option<Step<'a>>,
}

/// Reads page `step.next` (when it is one to read), then the one after it. A page answered at once,
/// while it is being asked for, is taken by this loop rather than by its answer calling this
/// again, so the stack doesn't grow with the pages (#4465); one answered later goes on from there.
fn next_page<'a>(pages: Arc<Pages<'a>>, mut step: Step<'a>) {
    loop {
        let Step { next, read, items, done } = step;
        let Some(url) = next else { return done(Ok(items)) };
        if read.contains(&url) || (!read.is_empty() && (pages.host.is_none() || host_of(&url) != pages.host)) {
            return done(Ok(items));
        }
        if read.len() >= pages.max_pages {
            return done(Err(format!("more than {} pages of results: take a shorter period or a smaller area", pages.max_pages)));
        }
        pages.turn.lock().unwrap_or_else(|e| e.into_inner()).asking = true;
        let (fetch, asked, still, answered) = (pages.fetch.clone(), url.clone(), pages.still.clone(), pages.clone());
        crate::cache::with_optional_still(still, || {
            fetch(
                &asked,
                Box::new(move |bytes| {
                    let page = bytes.and_then(|bytes| super::parse_items(&bytes, &url));
                    let (page, more) = match page {
                        Ok(page) => page,
                        Err(e) => return done(Err(e)),
                    };
                    let (mut read, mut items) = (read, items);
                    read.push(url);
                    if page.is_empty() {
                        return done(Ok(items));
                    }
                    items.extend(page);
                    if items.len() > answered.max_items {
                        return done(Err(format!("more than {} items: take a shorter period or a smaller area", answered.max_items)));
                    }
                    let step = Step { next: more, read, items, done };
                    let mut turn = answered.turn.lock().unwrap_or_else(|e| e.into_inner());
                    if turn.asking {
                        turn.ready = Some(step);
                        return;
                    }
                    drop(turn);
                    next_page(answered, step);
                }),
            )
        });
        let mut turn = pages.turn.lock().unwrap_or_else(|e| e.into_inner());
        turn.asking = false;
        match turn.ready.take() {
            Some(ready) => step = ready,
            None => return,
        }
    }
}

/// A fetch that reads each document with `read` (waiting for it) on a thread of its own, so a
/// waiting search still reads [`AT_ONCE`] documents at once: the request context it was asked in
/// goes with it. A document asked for once that context is withdrawn (its wait given up,
/// [`wait_for`]) isn't read. A thread the system refuses costs speed: its document is read in
/// place.
#[cfg(not(target_arch = "wasm32"))]
pub fn blocking_fetch(read: impl Fn(&str) -> Result<Vec<u8>, String> + Send + Sync + 'static) -> AsyncFetch<'static> {
    let read = Arc::new(read);
    Arc::new(move |url: &str, answer: Answer<'static>| {
        let still = crate::cache::current_still();
        if let Err(e) = crate::cache::check_still(&still) {
            return answer(Err(e));
        }
        let (url, read2) = (url.to_string(), read.clone());
        // Kept beside the thread: given back when the system refuses it, to be answered here.
        let held = Arc::new(Mutex::new(Some(answer)));
        let mine = held.clone();
        let spawned = std::thread::Builder::new().name("stac document".into()).spawn({
            let url = url.clone();
            move || {
                let r = crate::cache::check_still(&still).and_then(|()| crate::cache::with_optional_still(still, || read2(&url)));
                let answer = mine.lock().unwrap_or_else(|e| e.into_inner()).take();
                if let Some(answer) = answer {
                    answer(r);
                }
            }
        });
        if spawned.is_err() {
            let answer = held.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(answer) = answer {
                answer(read(&url));
            }
        }
    })
}

/// Waits for a search started by `start` (given where to put what it finds), looking at the
/// command's Cancel ([`rustgis_data::progress::check`]) while it waits. The search is asked for
/// within a request context of its own, withdrawn once the wait gives up: the documents it would
/// ask for after that aren't read ([`blocking_fetch`]), only those already under way end. A
/// search that ends after the command was cancelled is cancelled all the same.
#[cfg(not(target_arch = "wasm32"))]
pub fn wait_for<T: Send + 'static>(start: impl FnOnce(Box<dyn FnOnce(Result<T, String>) + Send>)) -> Result<T, String> {
    use std::sync::atomic::{AtomicBool, Ordering};
    let given_up = Arc::new(AtomicBool::new(false));
    let waited = given_up.clone();
    let wanted: crate::cache::Still = Arc::new(move || !waited.load(Ordering::Relaxed));
    let (tx, rx) = std::sync::mpsc::channel();
    crate::cache::with_still(wanted, || start(Box::new(move |r| tx.send(r).unwrap_or_default())));
    let cancelled = || {
        rustgis_data::progress::check().map_err(|e| {
            given_up.store(true, Ordering::Relaxed);
            e.to_string()
        })
    };
    loop {
        cancelled()?;
        match rx.recv_timeout(std::time::Duration::from_millis(50)) {
            Ok(r) => return cancelled().and(r),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Err("the search ended without an answer".into()),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}

/// [`pages_async`], waiting for its pages, each read with `read` in turn.
#[cfg(not(target_arch = "wasm32"))]
pub fn pages_blocking(
    first: String,
    max_items: usize,
    max_pages: usize,
    read: impl Fn(&str) -> Result<Vec<u8>, String> + Send + Sync + 'static,
) -> Result<Vec<Item>, String> {
    let read = Arc::new(read);
    // Pages come one after another: each is read here, on the waiting thread's own fetch.
    let fetch: AsyncFetch<'static> = Arc::new(move |url: &str, answer: Answer<'static>| answer(read(url)));
    let (tx, rx) = std::sync::mpsc::channel();
    pages_async(first, max_items, max_pages, fetch, Box::new(move |r| tx.send(r).unwrap_or_default()));
    rx.recv().unwrap_or_else(|_| Err("the search ended without an answer".into()))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use serde_json::json;

    use super::*;

    fn page(ids: &[&str], next: Option<&str>) -> Vec<u8> {
        let features: Vec<_> = ids
            .iter()
            .map(|id| {
                json!({"type": "Feature", "id": id, "collection": "S2-16D-2", "bbox": [-43.0, -21.0, -42.0, -20.0], "geometry": null,
                    "properties": {"datetime": "2024-01-01T00:00:00Z"},
                    "assets": {"NDVI": {"href": format!("https://data.example/{id}.tif"), "type": "image/tiff; application=geotiff"}}})
            })
            .collect();
        let links: Vec<_> = next.iter().map(|n| json!({"rel": "next", "href": n})).collect();
        json!({"type": "FeatureCollection", "features": features, "links": links}).to_string().into_bytes()
    }

    /// A recorded API's answers: three pages, the last with a next link back to the first.
    fn api() -> HashMap<String, Vec<u8>> {
        let first = "https://api.example/search?collections=S2-16D-2";
        HashMap::from([
            (first.to_string(), page(&["a", "b"], Some("https://api.example/search?page=2"))),
            ("https://api.example/search?page=2".to_string(), page(&["c"], Some("https://api.example/search?page=3"))),
            ("https://api.example/search?page=3".to_string(), page(&["d"], Some(first))),
        ])
    }

    fn ids(items: &[Item]) -> Vec<String> {
        items.iter().map(|i| i.id.clone()).collect()
    }

    /// Pages answered later, on other threads, as the browser's are, give what the waiting search
    /// gives: every page's items in their order, ended by the link back to the first (#3883).
    #[test]
    fn pages_read_with_callbacks_are_those_read_waiting() {
        let docs = Arc::new(api());
        let first = "https://api.example/search?collections=S2-16D-2".to_string();
        let served = docs.clone();
        let waited = pages_blocking(first.clone(), 100, 10, move |u| served.get(u).cloned().ok_or_else(|| format!("{u}: 404"))).unwrap();
        assert_eq!(ids(&waited), ["a", "b", "c", "d"]);
        let later = docs.clone();
        let fetch: AsyncFetch<'static> = Arc::new(move |u: &str, answer: Answer<'static>| {
            let r = later.get(u).cloned().ok_or_else(|| format!("{u}: 404"));
            std::thread::Builder::new().spawn(move || answer(r)).unwrap();
        });
        let (tx, rx) = std::sync::mpsc::channel();
        pages_async(first.clone(), 100, 10, fetch, Box::new(move |r| tx.send(r).unwrap()));
        // test-wait: the pages are answered on threads of their own
        let found = rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap().unwrap();
        assert_eq!(ids(&found), ids(&waited));
        // The caps say so, as the waiting search does.
        let served = docs.clone();
        let e = pages_blocking(first.clone(), 2, 10, move |u| served.get(u).cloned().ok_or_else(|| format!("{u}: 404"))).unwrap_err();
        assert!(e.contains("more than 2 items"), "{e}");
        let served = docs.clone();
        let e = pages_blocking(first, 100, 2, move |u| served.get(u).cloned().ok_or_else(|| format!("{u}: 404"))).unwrap_err();
        assert!(e.contains("more than 2 pages"), "{e}");
    }

    /// Pages answered on other threads, as the browser's are, are each asked for within the request
    /// context the search was asked in (#3883).
    #[test]
    fn every_page_is_asked_for_in_the_searchs_context() {
        let docs = Arc::new(api());
        let without = Arc::new(Mutex::new(Vec::new()));
        let (served, outside) = (docs.clone(), without.clone());
        let fetch: AsyncFetch<'static> = Arc::new(move |u: &str, answer: Answer<'static>| {
            if crate::cache::current_still().is_none() {
                outside.lock().unwrap().push(u.to_string());
            }
            let r = served.get(u).cloned().ok_or_else(|| format!("{u}: 404"));
            std::thread::Builder::new().spawn(move || answer(r)).unwrap();
        });
        let (tx, rx) = std::sync::mpsc::channel();
        let still: crate::cache::Still = Arc::new(|| true);
        crate::cache::with_still(still, || {
            pages_async("https://api.example/search?collections=S2-16D-2".into(), 100, 10, fetch, Box::new(move |r| tx.send(r).unwrap()));
        });
        // test-wait: the pages are answered on threads of their own
        let found = rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap().unwrap();
        assert_eq!(found.len(), 4);
        assert!(without.lock().unwrap().is_empty(), "asked for outside the search's context: {:?}", without.lock().unwrap());
    }

    /// Many documents each answered at once, as a static collection's batches of cached items are,
    /// are read in turn by the asking loop, not each from the answer before (#4465): on a small
    /// stack, every one answers, in order.
    #[test]
    fn many_documents_answered_at_once_dont_nest() {
        const DOCS: usize = 20_000;
        let fetch: AsyncFetch<'static> = Arc::new(|u: &str, answer: Answer<'static>| answer(Ok(u.as_bytes().to_vec())));
        let urls: Vec<String> = (0..DOCS).map(|k| format!("https://x.example/{k}.json")).collect();
        let (tx, rx) = std::sync::mpsc::channel();
        let asked = urls.clone();
        std::thread::Builder::new()
            .stack_size(256 << 10)
            .spawn(move || read_all_async(asked, fetch, Box::new(move |answers| tx.send(answers).unwrap())))
            .unwrap()
            .join()
            .unwrap();
        let answers = rx.try_recv().unwrap();
        assert_eq!(answers.len(), DOCS);
        assert!(answers.iter().zip(&urls).all(|(a, u)| a.as_deref() == Ok(u.as_bytes())));
    }

    /// A search of many pages each answered at once, as cached documents are, takes them in turn
    /// rather than nesting each in the one before (#4465): on a small stack, every page is read.
    #[test]
    fn many_pages_answered_at_once_dont_nest() {
        const PAGES: usize = 3000;
        let fetch: AsyncFetch<'static> = Arc::new(|u: &str, answer: Answer<'static>| {
            let n: usize = u.rsplit('=').next().and_then(|n| n.parse().ok()).unwrap_or(PAGES);
            let next = format!("https://api.example/search?page={}", n + 1);
            let id = format!("i{n}");
            answer(Ok(page(&[id.as_str()], (n + 1 < PAGES).then_some(next.as_str()))));
        });
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .stack_size(256 << 10)
            .spawn(move || {
                pages_async("https://api.example/search?page=0".into(), PAGES, PAGES, fetch, Box::new(move |r| tx.send(r).unwrap()))
            })
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(rx.try_recv().unwrap().unwrap().len(), PAGES);
    }

    /// A next link to another host isn't followed: the search ends with the pages read.
    #[test]
    fn a_next_link_to_another_host_ends_the_pages() {
        let first = "https://api.example/search".to_string();
        let docs = HashMap::from([(first.clone(), page(&["a"], Some("https://elsewhere.example/search?page=2")))]);
        let found = pages_blocking(first, 100, 10, move |u| docs.get(u).cloned().ok_or_else(|| format!("{u}: 404"))).unwrap();
        assert_eq!(ids(&found), ["a"]);
        assert_eq!(host_of("HTTPS://Api.Example:443/x"), Some("https://api.example".to_string()));
        assert_eq!(host_of("no-scheme"), None);
    }

    /// A waiting search cancelled while its documents are under way ends at once, and asks for
    /// none after them: the documents it would have gone on to read aren't read (#3947).
    #[test]
    fn a_cancelled_wait_reads_nothing_more() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        let cancel = Arc::new(AtomicBool::new(false));
        let _probe = rustgis_data::progress::also_stop_when(cancel.clone());
        let (read, gate) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicBool::new(false)));
        let (counted, held) = (read.clone(), gate.clone());
        // Each read waits until the test lets them through.
        let fetch = blocking_fetch(move |u| {
            counted.fetch_add(1, Ordering::SeqCst);
            while !held.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(2)); // test-wait: held until the wait has given up
            }
            Ok(u.as_bytes().to_vec())
        });
        let finished = Arc::new(AtomicBool::new(false));
        let ended = finished.clone();
        // Cancelled once the first documents are under way.
        let (seen, stop) = (read.clone(), cancel.clone());
        let canceller = std::thread::Builder::new()
            .spawn(move || {
                while seen.load(Ordering::SeqCst) < AT_ONCE {
                    std::thread::sleep(std::time::Duration::from_millis(2)); // test-wait: until AT_ONCE reads are under way
                }
                stop.store(true, Ordering::SeqCst);
            })
            .unwrap();
        let urls: Vec<String> = (0..30).map(|i| format!("https://x.org/{i}.json")).collect();
        let r = wait_for(|done| {
            read_all_async(
                urls,
                fetch,
                Box::new(move |answers| {
                    ended.store(true, Ordering::SeqCst);
                    done(Ok(answers.len()));
                }),
            )
        });
        canceller.join().unwrap();
        assert!(r.is_err(), "{r:?}");
        // The reads under way end; the rest are refused without being read.
        gate.store(true, Ordering::SeqCst);
        let started = std::time::Instant::now();
        while !finished.load(Ordering::SeqCst) && started.elapsed() < std::time::Duration::from_secs(10) {
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the reads under way answer on their threads
        }
        assert!(finished.load(Ordering::SeqCst), "the search ends");
        assert_eq!(read.load(Ordering::SeqCst), AT_ONCE, "nothing read after the wait gave up");
    }

    /// A search that ends after the command was cancelled is cancelled, not its answer.
    #[test]
    fn a_search_ending_after_cancel_is_cancelled() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let cancel = Arc::new(AtomicBool::new(false));
        let _probe = rustgis_data::progress::also_stop_when(cancel.clone());
        let r = wait_for(|done| {
            let stop = cancel.clone();
            std::thread::Builder::new()
                .spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: while the wait waits for its answer
                    stop.store(true, Ordering::SeqCst);
                    done(Ok(1));
                })
                .unwrap();
        });
        assert!(r.is_err(), "a cancelled wait answers that it was cancelled: {r:?}");
    }

    /// Documents read a few at a time, answered out of order, come back in the order asked, and
    /// no more than [`AT_ONCE`] are under way at once.
    #[test]
    fn documents_read_a_few_at_a_time_come_back_in_order() {
        let under_way = Arc::new(Mutex::new((0usize, 0usize)));
        let held: Arc<Mutex<Vec<(String, Answer<'static>)>>> = Arc::default();
        let (counts, hold) = (under_way.clone(), held.clone());
        let fetch: AsyncFetch<'static> = Arc::new(move |u: &str, answer: Answer<'static>| {
            let mut c = counts.lock().unwrap();
            c.0 += 1;
            c.1 = c.1.max(c.0);
            hold.lock().unwrap().push((u.to_string(), answer));
        });
        let urls: Vec<String> = (0..20).map(|i| format!("https://x.org/{i}.json")).collect();
        let got = Arc::new(Mutex::new(None));
        let put = got.clone();
        read_all_async(urls.clone(), fetch, Box::new(move |answers| *put.lock().unwrap() = Some(answers)));
        // Answered newest first, a batch at a time, until all are in.
        loop {
            let batch: Vec<_> = std::mem::take(&mut *held.lock().unwrap());
            if batch.is_empty() {
                break;
            }
            for (u, answer) in batch.into_iter().rev() {
                under_way.lock().unwrap().0 -= 1;
                answer(Ok(u.into_bytes()));
            }
        }
        let answers = got.lock().unwrap().take().expect("every document answered");
        let read: Vec<String> = answers.into_iter().map(|a| String::from_utf8(a.unwrap()).unwrap()).collect();
        assert_eq!(read, urls);
        assert_eq!(under_way.lock().unwrap().1, AT_ONCE, "at most AT_ONCE under way");
    }
}
