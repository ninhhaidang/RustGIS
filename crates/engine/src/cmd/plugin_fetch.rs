//! `host.fetch`: a plugin with the `network` permission reads a small text or JSON document
//! from a web address (an API's answer, a service's index).
//!
//! The address must be `http(s)://` and on the internet: never this computer, the local network
//! or a forbidden address (see `rustgis_tiles::address`), and no redirect may lead there. It is
//! read anonymously, with no credential at any hop: never signed with an S3 connection's
//! credentials, and without a login or a sign-in's token (Earthdata, Copernicus Data Space,
//! ArcGIS; [`s3::Prepared::anonymous`]). At most [`MAX_BYTES`] unless the call asks for more
//! (`maxBytes`, up to [`MAX_ASKED`]), and UTF-8 text unless it asks for base64. A call may ask for
//! one byte range of the file (`range` or `tail`, #3885), or send a request body (`method: "POST"`).
//! Answers are kept for a while ([`TTL`]) in a small cache, so a plugin walking the same chain of
//! documents again doesn't fetch them again; a POST's never is, beyond the run waiting for it.
//!
//! Natively the request waits for the answer, at most [`TIMEOUT`] each and [`CALL_BUDGET`] for
//! all of one plugin call's fetches, except in a command the desktop app runs ([`Calls::leaves`]),
//! where a fetch goes as in the browser: one over [`MAX_BYTES`] always, and one within it that asks
//! not to wait (`"wait": false`, #4605) while the call's pending answers fit what the cache keeps
//! for its next run ([`Calls::small_fits`]).
//! In the browser nothing may wait: the fetch starts, the
//! request answers `{"pending": true, "url"}`, and once every pending answer has landed the
//! plugin command runs again from the start ([`Session::poll_plugin_retries`]), when the cache
//! answers at once.
//!
//! A plugin command whose `layer.addUrl` left a download to the app (the browser, and the
//! desktop app since #1170) runs again the same way once the app has added it (#1202): its
//! `layer.addUrl` then answers what adding the download answered, so the command goes on with
//! the layer (clips, renames or styles it).
//!
//! A plugin command's `service.add` on the desktop waits the same way (#1319): the documents it
//! reads are fetched off the frame ([`Session::left_document`]), and its features or coverage are
//! left to the app as `layer.addUrl`'s download is. So does its `cube.reduce` or `cube.trend` on a
//! STAC collection (#3183): the slices are read on a thread of the session's (see
//! [`super::summary`]).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use web_time::{Duration, Instant};

use crate::render::rustgis_tiles::cache as transport;
use crate::render::rustgis_tiles::{address, s3};
use crate::{CmdResult, Session};

/// The most bytes a POST's body may have (#3885).
pub const MAX_BODY: usize = 1 << 20;
/// The most bytes a fetched document may have, unless the call asks for more (`maxBytes`).
pub const MAX_BYTES: usize = 2 << 20;
/// The most bytes one fetch may ask for with `maxBytes` (#3885): the size of the whole cache.
pub const MAX_ASKED: usize = CACHE_BYTES;
/// The most bytes all the fetches of one plugin call asking for more than [`MAX_BYTES`] may ask
/// for together, so the answers one call waits for in the browser fit [`LARGE_BYTES`] together
/// (several commands waiting at once share it: one pushed out is fetched again by its next run).
pub const CALL_ASKED: usize = 16 << 20;
/// How long one fetch may take (natively).
pub const TIMEOUT: Duration = Duration::from_secs(20);
/// How long all the fetches of one plugin call may take together (natively): the app waits.
pub const CALL_BUDGET: Duration = Duration::from_secs(60);
/// The most fetches one plugin call may make (cached answers included).
pub const MAX_PER_CALL: usize = 64;
/// How long a fetched answer is kept.
pub const TTL: Duration = Duration::from_secs(10 * 60);
/// How long a failed GET's error is kept: long enough for every command waiting for it to
/// see it (the browser), short enough that a later try fetches again. (A POST's, kept for its
/// command's next runs, lasts [`TTL`]: [`Cache::keep_post`].)
pub const ERROR_TTL: Duration = Duration::from_secs(30);
/// The most answers kept, and their bytes.
const CACHE_ENTRIES: usize = 256;
const CACHE_BYTES: usize = 16 << 20;
/// The bytes of the answers fetched with a limit above [`MAX_BYTES`], kept apart from the rest so
/// one large answer doesn't push every small one out: kept only where the command's next run reads
/// them (the browser, and the desktop app: [`Calls::leaves`]), and without their parsed `json` (made again for each call that wants it),
/// so they hold at most what [`Cache::keep`] counts. One call's such answers (at most 7: each asks
/// for over [`MAX_BYTES`]) fit, with their keys and addresses.
const LARGE_BYTES: usize = 2 * CALL_ASKED + MAX_PENDING * 2 * MAX_URL;
/// The browser (and the desktop app's fetches it leaves off the frame): the most fetches one call
/// may leave pending, and how many times a command is run again for its fetches (a chain of documents, one
/// a run) before it is given up.
pub const MAX_PENDING: usize = 8;
pub const MAX_RETRIES: u32 = 64;
/// The browser (and the desktop app's fetches it leaves off the frame): how long a fetch is waited
/// for before it is
/// taken as lost (a request that never answers), so the commands waiting for it run again and it
/// can be fetched again.
const IN_FLIGHT_FOR: Duration = Duration::from_secs(2 * 60);
/// The most POSTs a command may run again for that are remembered ([`Cache::posted`]): 2 MiB of
/// digests. They aren't forgotten with time (a command waits for its answers however long frames
/// are held up, as in a tab in the background), only once this many newer ones are remembered.
const MAX_POSTED: usize = 1 << 16;
/// Plugin commands waiting for their fetches.
const MAX_WAITING: usize = 8;
/// The longest address accepted.
const MAX_URL: usize = 8 * 1024;

struct Entry {
    url: String,
    at: Instant,
    size: usize,
    /// Fetched with a limit above [`MAX_BYTES`]: counted against [`LARGE_BYTES`].
    large: bool,
    /// A POST's, kept for its command's next runs: an error as long as an answer, so a run that
    /// tried it again after the error reads both, as its first run did.
    post: bool,
    answer: Result<Value, String>,
}

#[derive(Default)]
struct Cache {
    entries: VecDeque<Entry>,
    /// Addresses being fetched off the frame (the browser), and since when.
    in_flight: Vec<(String, Instant)>,
    /// The POSTs sent by commands that may run again, by the SHA-256 of their key: one is never
    /// sent twice, even when its answer is gone (it never came, or was dropped) by the time its
    /// command runs again.
    posted: VecDeque<[u8; 32]>,
}

impl Cache {
    /// The kept answer for `url`. A failed GET's error is kept for [`ERROR_TTL`], so every
    /// command waiting for it sees it, and fetched again after that; a POST's lasts [`TTL`].
    fn get(&mut self, url: &str) -> Option<Result<Value, String>> {
        self.entries.retain(|e| e.at.elapsed() < if e.answer.is_ok() || e.post { TTL } else { ERROR_TTL });
        let i = self.entries.iter().position(|e| e.url == url)?;
        let e = self.entries.remove(i)?;
        let answer = e.answer.clone();
        // Kept answers move to the back: the least recently used go first.
        self.entries.push_back(e);
        Some(answer)
    }

    /// Keeps `url`'s answer, `large` when it was fetched with a limit above [`MAX_BYTES`]: those
    /// have a budget of their own ([`LARGE_BYTES`]), the rest share [`CACHE_BYTES`].
    fn keep(&mut self, url: &str, answer: Result<Value, String>, large: bool) {
        // About the bytes kept: an answer holds its text twice, as `text` and parsed as `json` (a
        // large one is kept without `json`, so it holds less), and a binary one its base64 once.
        let len = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map_or(0, str::len);
        let size = url.len() + answer.as_ref().map_or_else(String::len, |v| len(v, "text") * 2 + len(v, "bytes"));
        self.in_flight.retain(|(u, _)| u != url);
        self.entries.retain(|e| e.url != url);
        self.entries.push_back(Entry { url: url.to_string(), at: Instant::now(), size, large, post: false, answer });
        for (class, budget) in [(false, CACHE_BYTES), (true, LARGE_BYTES)] {
            let (mut count, mut bytes) =
                self.entries.iter().filter(|e| e.large == class).fold((0usize, 0usize), |(n, b), e| (n + 1, b.saturating_add(e.size)));
            // The oldest of the class go first; the newest always fits its budget.
            while count > CACHE_ENTRIES || bytes > budget {
                let Some(e) = self.entries.iter().position(|e| e.large == class).and_then(|i| self.entries.remove(i)) else { break };
                (count, bytes) = (count - 1, bytes.saturating_sub(e.size));
            }
        }
    }

    /// Keeps a POST's answer or error for its command's next runs, as [`Cache::keep`] does.
    fn keep_post(&mut self, key: &str, answer: Result<Value, String>, large: bool) {
        self.keep(key, answer, large);
        // The newest entry always fits its budget: it is this one.
        if let Some(e) = self.entries.back_mut().filter(|e| e.url == key) {
            e.post = true;
        }
    }

    /// Whether the POST under `key` was already sent ([`Cache::posted`]); if not, it is
    /// remembered as sent now.
    fn posted(&mut self, key: &str) -> bool {
        use sha2::Digest as _;
        let digest: [u8; 32] = sha2::Sha256::digest(key.as_bytes()).into();
        if self.posted.contains(&digest) {
            return true;
        }
        if self.posted.len() >= MAX_POSTED {
            self.posted.pop_front();
        }
        self.posted.push_back(digest);
        false
    }

    /// Whether `url` is no longer being fetched, so a command waiting for it can run again. Its
    /// answer is usually kept by then; one already dropped (evicted, or an error expired while
    /// frames were throttled) is fetched again by the run, so a waiting command never sticks.
    /// Nor does one whose fetch never answers: after [`IN_FLIGHT_FOR`] it counts as landed.
    fn landed(&self, url: &str) -> bool {
        !self.in_flight.iter().any(|(u, at)| u == url && at.elapsed() < IN_FLIGHT_FOR)
    }
}

fn cache() -> std::sync::MutexGuard<'static, Cache> {
    static CACHE: Mutex<Cache> = Mutex::new(Cache { entries: VecDeque::new(), in_flight: Vec::new(), posted: VecDeque::new() });
    // A poisoned lock still holds a usable cache: at worst an entry is missing.
    CACHE.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(any(test, all(feature = "testing", debug_assertions)))]
thread_local! {
    /// Tests: let the plugin fetch from this computer (a test server) and, when `wait` is off,
    /// fetch as the browser does (pending, then run again).
    pub(crate) static TEST: std::cell::Cell<(bool, bool)> = const { std::cell::Cell::new((false, true)) };
}

/// Tests in other crates: lets the plugins this thread runs reach this computer (their test
/// server), with `host.fetch` and the addresses they give commands, as the engine's own tests do.
/// Only in a test build: the `testing` feature with debug assertions, never a release build.
#[cfg(all(feature = "testing", debug_assertions))]
#[doc(hidden)]
pub fn plugins_reach_this_computer() {
    TEST.with(|t| t.set((true, t.get().1)));
}

fn allow_local() -> bool {
    #[cfg(any(test, all(feature = "testing", debug_assertions)))]
    {
        TEST.with(|t| t.get().0)
    }
    #[cfg(not(any(test, all(feature = "testing", debug_assertions))))]
    {
        false
    }
}

/// Whether a fetch waits for its answer (natively) or answers pending (the browser).
fn waits() -> bool {
    #[cfg(test)]
    {
        TEST.with(|t| t.get().1)
    }
    #[cfg(not(test))]
    {
        cfg!(not(target_arch = "wasm32"))
    }
}

/// The address a plugin may fetch, as fetched: `http(s)://`, on the internet, no fragment.
pub fn checked(url: &str) -> Result<String, String> {
    let url = url.trim();
    if url.is_empty() {
        return Err("url is required".into());
    }
    if url.len() > MAX_URL {
        return Err(format!("the address is longer than {MAX_URL} characters"));
    }
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("https://") || lower.starts_with("http://")) {
        return Err(crate::sources::shortened_message_with_address(url, 80, "plugins fetch only http:// and https:// addresses"));
    }
    // A fragment never reaches the server (and RustGIS marks byte ranges with one).
    let url = url.split('#').next().unwrap_or(url);
    address::check(url, None)?;
    if address::reach(url) != address::Reach::Public && !allow_local() {
        return Err(crate::sources::message_with_address(url, INTERNET_ONLY));
    }
    Ok(url.to_string())
}

/// Why a POST a command's earlier run sent doesn't answer it.
pub const NOT_SENT_TWICE: &str = "this POST was sent for an earlier run of the command, and its answer didn't come in 2 minutes or was dropped since; a POST isn't sent twice";

/// Why a plugin can't reach an address: plugins reach only the internet.
const INTERNET_ONLY: &str = "plugins fetch only from the internet, not this computer or the local network";

impl Session {
    /// How far discovery may reach from a service or catalogue the caller names (`url`, the
    /// address discovery starts from). A plugin reaches only the internet, as its own `host.fetch`
    /// does: under its authority an address on this computer or the local network is refused,
    /// and one on the internet starts discovery within the internet, so the documents read from
    /// it, the text the plugin supplies for it and everything they name are held there too. Any
    /// other caller's address is its own choice, held only by what the app recorded of it.
    pub(crate) fn named_reach(&self, url: &str) -> Result<address::Reach, String> {
        if !self.policy_plugin() {
            return Ok(crate::render::rustgis_tiles::cache::ceiling_for(url));
        }
        match address::check_reach(url, address::Reach::Public) {
            Ok(()) => Ok(address::Reach::Public),
            Err(e) if address::is_refusal(&e) => Err(crate::sources::message_with_address(url, INTERNET_ONLY)),
            Err(e) => Err(e),
        }
    }

    /// Whether what runs now is held to the internet: a plugin's authority is in the scope (as
    /// for [`Self::named_reach`]), unless a test lets it reach its server on this computer.
    pub(crate) fn plugin_held(&self) -> bool {
        self.policy_plugin() && !allow_local()
    }

    /// Holds the web addresses a plugin gives a command that connects as [`Self::named_reach`]
    /// holds the service it names, with its wording: each one among the command's parameters
    /// (not inside the contents of a file it gives, `data` or `text`) on this computer or the local
    /// network is refused, naming it, before anything is read. The rest are recorded as reaching
    /// only the internet ([`cache::restrict_to_public`]), wherever their names resolve, so the
    /// reads made of them later or elsewhere (a download left to the app, a tile layer drawn)
    /// are held there too; while the command runs, all its requests are
    /// ([`cache::held_to_public`]). Any other caller's addresses are its own choice, as before.
    ///
    /// [`cache::restrict_to_public`]: crate::render::rustgis_tiles::cache::restrict_to_public
    /// [`cache::held_to_public`]: crate::render::rustgis_tiles::cache::held_to_public
    pub(crate) fn hold_plugin_addresses(&self, params: &Value) -> Result<(), String> {
        if !self.plugin_held() {
            return Ok(());
        }
        let named = web_addresses(params)?;
        for url in &named {
            // An address wrong some other way (spaces in it) is the command's to judge; it is
            // held to the internet below all the same.
            if let Err(e) = address::check_reach(url, address::Reach::Public)
                && address::is_refusal(&e)
            {
                return Err(crate::sources::message_with_address(url, INTERNET_ONLY));
            }
        }
        for url in named {
            crate::render::rustgis_tiles::cache::restrict_to_public(url);
        }
        Ok(())
    }
}

/// The most web address strings accepted in one plugin command's parameters.
const MAX_ADDRESS_SCAN_ADDRESSES: usize = 4096;

/// The most total JSON values scanned across nested arrays and objects when searching a plugin
/// command's parameters for web addresses so hostile gigantic payloads still fail closed.
const MAX_ADDRESS_SCAN_ELEMENTS: usize = 1_000_000;

/// The web addresses among a command's own parameters, not inside the contents of a file it
/// gives (its top-level `data` and `text` keys; nested keys of those names are scanned). Walks
/// nested arrays and objects iteratively, bounding total scanned JSON values at
/// [`MAX_ADDRESS_SCAN_ELEMENTS`] (1,000,000) and discovered web address strings at
/// [`MAX_ADDRESS_SCAN_ADDRESSES`] (4,096). Inputs under those limits (inline geometries, feature
/// collections, ID lists) pass with every string inside them inspected; past either limit they
/// are refused, never skipped.
fn web_addresses(params: &Value) -> Result<Vec<&str>, String> {
    web_addresses_within(params, MAX_ADDRESS_SCAN_ELEMENTS, MAX_ADDRESS_SCAN_ADDRESSES)
}

fn web_addresses_within(params: &Value, max_elements: usize, max_addresses: usize) -> Result<Vec<&str>, String> {
    let Some(o) = params.as_object() else { return Ok(Vec::new()) };
    let is_primitive = |v: &Value| matches!(v, Value::Number(_) | Value::Bool(_) | Value::Null);
    let mut stack: Vec<&Value> = Vec::new();
    let mut elements = 0usize;
    for (key, v) in o {
        if matches!(key.as_str(), "data" | "text") {
            continue;
        }
        elements = elements.saturating_add(1);
        if elements > max_elements {
            return Err(format!("command parameters are too complex for a plugin network check (over {max_elements} values)"));
        }
        if !is_primitive(v) {
            stack.push(v);
        }
    }
    let mut out = Vec::new();
    while let Some(v) = stack.pop() {
        match v {
            Value::String(s) => {
                let s = s.trim();
                if is_web_address(s) {
                    if out.len() >= max_addresses {
                        return Err(format!(
                            "command parameters are too complex for a plugin network check (over {max_addresses} web addresses)"
                        ));
                    }
                    out.push(s);
                }
            }
            Value::Array(a) => {
                elements = elements.saturating_add(a.len());
                if elements > max_elements {
                    return Err(format!("command parameters are too complex for a plugin network check (over {max_elements} values)"));
                }
                stack.extend(a.iter().filter(|x| !is_primitive(x)));
            }
            Value::Object(m) => {
                elements = elements.saturating_add(m.len());
                if elements > max_elements {
                    return Err(format!("command parameters are too complex for a plugin network check (over {max_elements} values)"));
                }
                stack.extend(m.values().filter(|x| !is_primitive(x)));
            }
            _ => {}
        }
    }
    Ok(out)
}

/// Whether `v` is a web address the app fetches (`http://`, `https://` or `s3://`), as given or
/// marked with a saved login, an S3 connection or an anonymous read.
fn is_web_address(v: &str) -> bool {
    let plain = crate::render::rustgis_tiles::s3::split_anonymous(v).0;
    let plain = rustgis_data::login_address::inner(rustgis_data::s3_address::inner(plain)).to_ascii_lowercase();
    ["http://", "https://", "s3://"].iter().any(|scheme| plain.starts_with(scheme))
}

/// The part of a file one fetch asks for (#3885).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    /// Octets `first..=last` (`Range: bytes=first-last`).
    Range(u64, u64),
    /// The last `n` octets (`Range: bytes=-n`).
    Tail(u64),
}

/// What a POST sends (#3885): its body, as one of [`transport::POST_TYPES`].
#[derive(Clone, Debug, PartialEq, Eq)]
struct Sent {
    body: String,
    content_type: &'static str,
}

/// How one `host.fetch` reads its address: its byte limit, the part of the file it asks for,
/// whether the answer is base64 rather than text, and what a POST sends.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Asked {
    max: usize,
    part: Option<Part>,
    base64: bool,
    post: Option<Sent>,
}

impl Asked {
    /// Reads `maxBytes`, `range`, `tail`, `encoding`, `method`, `body` and `contentType`, refusing
    /// a value out of bounds or of the wrong type (never clamped).
    fn read(p: &Value) -> Result<Asked, String> {
        let max = match p.get("maxBytes") {
            None => MAX_BYTES,
            Some(v) => match v.as_u64() {
                Some(n @ 1..) if n <= MAX_ASKED as u64 => n as usize,
                _ => return Err(format!("maxBytes must be a whole number of bytes from 1 to {MAX_ASKED}")),
            },
        };
        let range = match p.get("range") {
            None => None,
            Some(v) => {
                let pair = v.as_array().filter(|a| a.len() == 2).and_then(|a| Some((a.first()?.as_u64()?, a.get(1)?.as_u64()?)));
                let Some((first, last)) = pair else {
                    return Err("range must be [first, last]: two whole numbers of bytes, counted from 0".into());
                };
                if last < first {
                    return Err(format!("range [{first}, {last}] ends before it starts"));
                }
                let len = (last - first).saturating_add(1);
                if len > max as u64 {
                    return Err(format!("range [{first}, {last}] is {len} bytes, more than this fetch's {max}: {}", limit_hint(max)));
                }
                Some(Part::Range(first, last))
            }
        };
        let tail = match p.get("tail") {
            None => None,
            Some(v) => match v.as_u64() {
                Some(n @ 1..) if n <= max as u64 => Some(Part::Tail(n)),
                _ => return Err(format!("tail must be a whole number of bytes from 1 to this fetch's {max}: {}", limit_hint(max))),
            },
        };
        if range.is_some() && tail.is_some() {
            return Err("give range or tail, not both".into());
        }
        let base64 = match p.get("encoding") {
            None => false,
            Some(v) => match v.as_str() {
                Some("text") => false,
                Some("base64") => true,
                _ => return Err("encoding must be \"text\" or \"base64\"".into()),
            },
        };
        if base64 && p.get("json").is_some() {
            return Err("json is for text answers: a base64 answer has none".into());
        }
        let part = range.or(tail);
        let post = match p.get("method") {
            None => false,
            Some(v) => match v.as_str() {
                Some("GET") => false,
                Some("POST") => true,
                _ => return Err("method must be \"GET\" or \"POST\"".into()),
            },
        };
        let (body, content_type) = (p.get("body"), p.get("contentType"));
        if !post {
            if body.is_some() || content_type.is_some() {
                return Err("body and contentType are for a POST: give them with method \"POST\"".into());
            }
            return Ok(Asked { max, part, base64, post: None });
        }
        if part.is_some() {
            return Err("range and tail are for a GET: a POST's answer is read whole".into());
        }
        // A POST sends what it was given or nothing: a misspelt key (`content_type`) or one it
        // can't send (`headers`) isn't left out quietly.
        const KEYS: [&str; 8] = ["url", "json", "maxBytes", "encoding", "method", "body", "contentType", "wait"];
        if let Some(k) = p.as_object().and_then(|o| o.keys().find(|k| !KEYS.contains(&k.as_str()))) {
            return Err(format!("a POST takes {}; not {k}", KEYS.join(", ")));
        }
        let Some(body) = body.and_then(Value::as_str) else {
            return Err("a POST needs body: the request it sends, as a string".into());
        };
        if body.len() > MAX_BODY {
            return Err(format!("body is {} bytes, more than a POST's {MAX_BODY}", body.len()));
        }
        let content_type = match content_type {
            None => transport::POST_TYPES[0],
            Some(v) => match v.as_str().and_then(|t| transport::POST_TYPES.into_iter().find(|k| *k == t)) {
                Some(t) => t,
                None => return Err(format!("contentType must be one of {}", transport::POST_TYPES.join(", "))),
            },
        };
        Ok(Asked { max, part, base64, post: Some(Sent { body: body.to_string(), content_type }) })
    }

    /// What a POST sends, read within this fetch's limit.
    fn sent(&self) -> Option<transport::Post> {
        self.post.as_ref().map(|s| transport::Post { body: s.body.clone(), content_type: s.content_type, max: self.max })
    }

    /// Fetched with a limit above [`MAX_BYTES`]: counted against [`CALL_ASKED`] and kept apart.
    fn large(&self) -> bool {
        self.max > MAX_BYTES
    }

    /// `url` as fetched: read anonymously, its part marked for the fetcher, which sends it as a
    /// `Range` header (`cache::RANGE`, `cache::TAIL`).
    fn fetched(&self, url: &str) -> String {
        use crate::render::rustgis_tiles::cache::{RANGE, TAIL};
        s3::anonymous(&match self.part {
            None => url.to_string(),
            Some(Part::Range(first, last)) => format!("{url}{RANGE}{first}-{last}"),
            Some(Part::Tail(n)) => format!("{url}{TAIL}{n}"),
        })
    }

    /// The cache's key for `plugin`'s fetch of `url` (see [`key`]): a fetch asking for anything
    /// but the defaults has its own, after a `#` ([`checked`] addresses have none), so a range,
    /// a limit or base64 never answers from another's. A POST's names its body and the command
    /// `run` it was sent for: it answers only that run's next runs, which send it again (the
    /// browser's), never another POST.
    fn key(&self, plugin: &str, url: &str, run: u64) -> String {
        let key = key(plugin, url);
        if *self == Asked::default() {
            return key;
        }
        let part = match self.part {
            None => String::new(),
            Some(Part::Range(first, last)) => format!("{first}-{last}"),
            Some(Part::Tail(n)) => format!("-{n}"),
        };
        let key = format!("{key}#{}:{part}:{}", self.max, if self.base64 { "base64" } else { "text" });
        match &self.post {
            None => key,
            Some(s) => {
                use sha2::Digest as _;
                let digest: String = sha2::Sha256::digest(s.body.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
                format!("{key}:POST {} {digest} {run}", s.content_type)
            }
        }
    }
}

impl Default for Asked {
    fn default() -> Self {
        Asked { max: MAX_BYTES, part: None, base64: false, post: None }
    }
}

/// What a plugin can do about an answer larger than its fetch's limit `max`.
fn limit_hint(max: usize) -> String {
    if max < MAX_ASKED {
        format!("maxBytes raises it, up to {MAX_ASKED}")
    } else {
        format!("{MAX_ASKED} bytes is the most a plugin's fetch may read")
    }
}

/// A fetcher's error, with [`limit_hint`] when it refused an answer larger than `max`: the
/// desktop's and the command line's "larger than `max` bytes", and the browser's "`n` bytes is too
/// large" (from the answer's length), which gets the limit too.
fn with_limit_hint(e: String, max: usize) -> String {
    if e == format!("larger than {max} bytes") {
        format!("{e}: {}", limit_hint(max))
    } else if e.strip_suffix(" bytes is too large").is_some_and(|n| n.parse::<u64>().is_ok()) {
        format!("{e}, more than this fetch's {max}: {}", limit_hint(max))
    } else {
        e
    }
}

/// A fetcher's error for `url`, read within `max` bytes, naming the address once, as the plugin
/// gave it: a fetcher naming the address as fetched (a refused range does) names it wrapped in
/// [`s3::ANONYMOUS`], with its query left out.
fn fetch_error(url: &str, e: String, max: usize) -> String {
    let named = format!("{}: ", rustgis_data::diagnostics::address_in_message(&s3::anonymous(url)));
    let e = e.strip_prefix(&named).map_or_else(|| e.replace(s3::ANONYMOUS, ""), str::to_string);
    crate::sources::message_with_address(url, &with_limit_hint(e, max))
}

/// `text` parsed, when it is a JSON object or array.
fn parsed(text: &str) -> Option<Value> {
    let trimmed = text.trim_start();
    if trimmed.starts_with('{') || trimmed.starts_with('[') { serde_json::from_str::<Value>(text).ok() } else { None }
}

/// The answer for a fetched document read within `max` bytes: `{url, bytes}` with the octets in
/// standard padded base64 when `base64`, else `{url, text}`, and, when `parse`, `json` when the
/// text is a JSON object or array.
pub fn answer(url: &str, bytes: &[u8], max: usize, base64: bool, parse: bool) -> Result<Value, String> {
    if bytes.len() > max {
        return Err(crate::sources::message_with_address(url, &with_limit_hint(format!("larger than {max} bytes"), max)));
    }
    if base64 {
        use base64::Engine as _;
        return Ok(json!({"url": url, "bytes": base64::engine::general_purpose::STANDARD.encode(bytes)}));
    }
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let text = std::str::from_utf8(bytes).map_err(|_| crate::sources::message_with_address(url, "the answer isn't UTF-8 text"))?;
    Ok(match parse.then(|| parsed(text)).flatten() {
        Some(v) => json!({"url": url, "text": text, "json": v}),
        None => json!({"url": url, "text": text}),
    })
}

/// The cache's key for `plugin`'s fetch of `url`: each plugin has answers of its own, so one
/// can't read what another fetched (an address may carry a token).
fn key(plugin: &str, url: &str) -> String {
    format!("{plugin} {url}")
}

/// Starts fetching `url` as `asked` off the frame under `key`, unless it is already under way.
fn start(key: &str, url: &str, asked: &Asked) {
    {
        let mut c = cache();
        if !c.landed(key) {
            return;
        }
        // A fetch taken as lost is started again.
        c.in_flight.retain(|(u, _)| u != key);
        c.in_flight.push((key.to_string(), Instant::now()));
    }
    let fetched = asked.fetched(url);
    let (key, url) = (key.to_string(), url.to_string());
    let (max, base64, large, post) = (asked.max, asked.base64, asked.large(), asked.post.is_some());
    let done: transport::FetchedDone = Box::new(move |r| {
        let answer = r
            .map(|fetched| fetched.bytes)
            .map_err(|e| fetch_error(&url, e, max))
            .and_then(|bytes| answer(&url, &bytes, max, base64, !large));
        // A POST's is kept under its command run's key ([`Asked::key`]): only that run's next
        // runs read it.
        if post { cache().keep_post(&key, answer, large) } else { cache().keep(&key, answer, large) }
    });
    // Held to the internet. A GET is given up after [`TIMEOUT`] natively, as a fetch waited for
    // is (a large one in the desktop app), and a POST after the transport's minute: both well
    // before they would be taken as lost ([`IN_FLIGHT_FOR`]). The browser's POST has no timeout of
    // its own: taken as lost, it is an error, never sent again ([`Cache::posted`]). Neither
    // follows a redirect to an address it may not reach; a POST follows none.
    match asked.sent() {
        Some(post) => transport::post_with_origin(&fetched, post, !allow_local(), done),
        None => {
            let reach = if allow_local() { address::Reach::Local } else { address::Reach::Public };
            transport::download_limited_reaching_with_origin(&fetched, max, Some(TIMEOUT), reach, done);
        }
    }
}

/// What one plugin call has fetched.
#[derive(Default)]
pub(super) struct Calls {
    /// The plugin fetching: the cache keeps each plugin's answers apart.
    plugin: String,
    count: usize,
    /// The bytes this call's fetches over [`MAX_BYTES`] asked for, in all ([`CALL_ASKED`]).
    asked: usize,
    /// The desktop app: the command runs again for what it leaves to the app
    /// (`Session::run_leaving_downloads`), so a fetch is made off the frame, as in the browser,
    /// instead of holding the window: one over [`MAX_BYTES`] always, one within it that asks not to
    /// wait while it fits ([`Calls::small_fits`], #4605).
    leaves: bool,
    /// The bytes this call's fetches within [`MAX_BYTES`] left off the frame on the desktop asked
    /// for, in all ([`Calls::small_fits`]).
    small_pending: usize,
    /// The command run these calls are part of ([`Calls::in_run`]): its POSTs' answers are its own.
    run: u64,
    /// The keys of this call's POSTs: a POST's key counts the same ones before it (but those
    /// refused, [`Calls::give_back`]), so two alike are two POSTs.
    posts: Vec<String>,
    started: Option<Instant>,
    /// Cache keys of the answers pending (the browser).
    pub(super) pending: Vec<String>,
}

impl Calls {
    pub(super) fn for_plugin(plugin: &str) -> Calls {
        Calls { plugin: plugin.to_string(), ..Calls::default() }
    }

    /// On the desktop, whether a fetch within [`MAX_BYTES`] that asks not to wait may be left off
    /// the frame (#4605):
    /// while this call leaves fewer than [`MAX_PENDING`] and its small answers, counted twice
    /// (a JSON answer is kept as text and parsed), fit the cache, so its next run still finds them
    /// all. One that doesn't waits for its answer, as before.
    fn small_fits(&self, asked: &Asked) -> bool {
        self.pending.len() < MAX_PENDING && self.small_pending.saturating_add(asked.max).saturating_mul(2) <= CACHE_BYTES
    }

    /// These calls, made off the frame if `leaves` ([`Calls::leaves`]).
    pub(super) fn leaving(self, leaves: bool) -> Calls {
        Calls { leaves, ..self }
    }

    /// These calls, in the command run `run` ([`Session::retry_run`]), or a new one when 0.
    pub(super) fn in_run(self, run: u64) -> Calls {
        static RUNS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let run = if run == 0 { RUNS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) } else { run };
        Calls { run, ..self }
    }

    /// The command run these calls are part of.
    pub(super) fn run(&self) -> u64 {
        self.run
    }

    /// Runs `host.fetch {url, json?, maxBytes?, range?, tail?, encoding?, method?, body?,
    /// contentType?}` for a plugin that may.
    /// `json: false` leaves `json` out of the answer (a plugin that only passes `text` on doesn't
    /// parse it in its fuel); the cache keeps the whole answer, so a later call without it still
    /// gets `json`. `maxBytes` sets this fetch's limit (default [`MAX_BYTES`]), `range` or `tail`
    /// asks for one byte range of the file, and `encoding: "base64"` answers its octets as `bytes`.
    /// `method: "POST"` sends `body` as `contentType` ([`Asked::read`]), never answered from the
    /// cache but within its command run ([`Asked::key`]).
    pub(super) fn fetch(&mut self, p: &Value) -> CmdResult {
        let url = checked(p.get("url").and_then(Value::as_str).ok_or("url is required")?)?;
        let with_json = match p.get("json") {
            None => true,
            Some(Value::Bool(b)) => *b,
            Some(_) => return Err("json must be true or false".into()),
        };
        // `"wait": false`: on the desktop, a fetch within the default limit answers pending, as in
        // the web app, instead of holding the window (#4605). A plugin that doesn't ask waits, as
        // before; one over the limit and every fetch in the web app answer pending anyway.
        let wait = match p.get("wait") {
            None => true,
            Some(Value::Bool(b)) => *b,
            Some(_) => return Err("wait must be true or false".into()),
        };
        let asked = Asked::read(p)?;
        if self.count >= MAX_PER_CALL {
            return Err(format!("a plugin call may fetch at most {MAX_PER_CALL} documents"));
        }
        if asked.large() {
            let total = self.asked.saturating_add(asked.max);
            if total > CALL_ASKED {
                return Err(format!(
                    "a plugin call's fetches may ask for at most {CALL_ASKED} bytes with maxBytes above {MAX_BYTES} in all; this one asks for {} more than that",
                    total - CALL_ASKED
                ));
            }
            self.asked = total;
        }
        self.count += 1;
        let mut key = asked.key(&self.plugin, &url, self.run);
        if asked.post.is_some() {
            let nth = self.posts.iter().filter(|k| **k == key).count();
            self.posts.push(key.clone());
            key = format!("{key} {nth}");
        }
        let kept = cache().get(&key);
        let answer = if let Some(answer) = kept {
            answer
        } else if !waits() || (self.leaves && (asked.large() || (!wait && (self.pending.contains(&key) || self.small_fits(&asked))))) {
            if !self.pending.contains(&key) {
                if self.pending.len() >= MAX_PENDING {
                    self.give_back(&asked);
                    return Err(format!("a plugin call may wait for at most {MAX_PENDING} documents at once"));
                }
                if asked.post.is_some() && cache().posted(&key) {
                    // Sent for an earlier run of this command, its answer isn't here: a POST may
                    // change something on the server, so it isn't sent again.
                    self.give_back(&asked);
                    return Err(crate::sources::message_with_address(&url, NOT_SENT_TWICE));
                }
                if waits() && !asked.large() {
                    self.small_pending = self.small_pending.saturating_add(asked.max);
                }
                self.pending.push(key.clone());
                start(&key, &url, &asked);
            }
            return Ok(json!({"pending": true, "url": url}));
        } else {
            self.blocking(&key, &url, &asked)
        };
        answer.map(|mut a| {
            if let Some(o) = a.as_object_mut() {
                if !with_json {
                    o.remove("json");
                } else if asked.large()
                    && let Some(v) = o.get("text").and_then(Value::as_str).and_then(parsed)
                {
                    // A large answer is kept without its parsed copy, whose size isn't known
                    // beforehand: parsed for the call that wants it.
                    o.insert("json".into(), v);
                }
            }
            a
        })
    }

    /// Nothing fetched for `asked`: what [`Calls::fetch`] counted for it is given back, so the same
    /// fetch asked for again in this call has the same key (and is refused the same way).
    fn give_back(&mut self, asked: &Asked) {
        self.count -= 1;
        if asked.large() {
            self.asked -= asked.max;
        }
        if asked.post.is_some() {
            self.posts.pop();
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn blocking(&mut self, key: &str, url: &str, asked: &Asked) -> CmdResult {
        let started = *self.started.get_or_insert_with(Instant::now);
        let left = CALL_BUDGET.saturating_sub(started.elapsed());
        if left.is_zero() {
            return Err(crate::sources::message_with_address(
                url,
                &format!("this plugin call's fetches took longer than {} s in all", CALL_BUDGET.as_secs()),
            ));
        }
        // A command the desktop app runs may run again (for what it left to the app): a POST's
        // answer is kept under its run's key for those runs ([`Asked::key`]), and one already sent
        // isn't sent again.
        let keeps_post = asked.post.is_some() && self.leaves;
        if keeps_post && cache().posted(key) {
            self.give_back(asked);
            return Err(crate::sources::message_with_address(url, NOT_SENT_TWICE));
        }
        // Names are checked again where they resolve: a public-looking name for a local address
        // (or a redirect to one) is refused there. Tests fetch from a server on this computer.
        let (fetched, within) = (&asked.fetched(url), TIMEOUT.min(left));
        let bytes = match asked.sent() {
            Some(post) => transport::post_blocking_within(fetched, &post, within, !allow_local()),
            None if allow_local() => transport::download_blocking_within(fetched, asked.max, within),
            None => transport::download_public_within(fetched, asked.max, within),
        };
        // A GET's errors are kept too (for `ERROR_TTL`), so a plugin run again and again on an address
        // that doesn't answer doesn't wait for it each time. A large answer isn't: here (the command
        // line, the Assistant, a script) no run waits for it, and it would only hold memory (#3885).
        // Nor is a POST's, answer or error, but for its own command's next runs (for `TTL`).
        let answer = bytes
            .map_err(|e| fetch_error(url, e, asked.max))
            .and_then(|bytes| answer(url, &bytes, asked.max, asked.base64, !asked.large()));
        if keeps_post {
            cache().keep_post(key, answer.clone(), asked.large());
        } else if asked.post.is_none() && !(asked.large() && answer.is_ok()) {
            cache().keep(key, answer.clone(), false);
        }
        answer
    }

    #[cfg(target_arch = "wasm32")]
    fn blocking(&mut self, _key: &str, url: &str, _asked: &Asked) -> CmdResult {
        let _ = self.started;
        Err(crate::sources::message_with_address(url, "the web app can't wait for a fetch"))
    }
}

/// How long a plugin command waits for a download it left to the app before it runs again
/// with an error: one the app lost track of doesn't keep it waiting for ever.
pub const REQUEST_WAIT: Duration = Duration::from_secs(10 * 60);

/// The most bytes a service's document read off the frame may have: it is kept until no command
/// waits for it, and read again each time the command runs.
pub const MAX_DOCUMENT: usize = 64 << 20;
/// How long a service's document read off the frame may take: what a command waiting for it had.
const DOCUMENT_TIMEOUT: Duration = Duration::from_secs(60);

/// A plugin command waiting for its fetches, or its downloads, before it runs again.
#[derive(Clone)]
pub(crate) struct Retry {
    continuation: crate::policy::Continuation,
    id: String,
    params: Value,
    /// The view it first ran with, and the size of the window showing it: the window answers while
    /// the command waits, and a view changed meanwhile must not make the next run ask for another
    /// area (#1319).
    view: (crate::map::Camera, (f64, f64)),
    /// The notices given when it began to wait: one given since is about the time it waits.
    notices: u64,
    urls: Vec<String>,
    /// The downloads it left to the app ([`Session::request_url`]), by request number.
    requests: Vec<u64>,
    /// What the downloads added for its earlier runs answered (what was asked, and the answer):
    /// a run that waits again for another download keeps them, so the next run doesn't ask for
    /// those again.
    answered: Vec<(Value, CmdResult, Added)>,
    /// The errors its earlier runs said, which stay though the runs were undone: the next run does
    /// the same again, and doesn't repeat them.
    said: Vec<String>,
    tries: u32,
    /// The command run its runs are ([`Calls::in_run`]): a POST it sent answers them all.
    run: u64,
}

/// The key a window of the view is told apart by when a command run again is answered
/// ([`Session::with_view`]): matched only, never read as a parameter.
const VIEW_ASKED: &str = "viewAsked";

/// The downloads plugin commands wait for (#1202): those the app is making, with what was
/// asked and since when, and those added, with what adding them answered, until the command
/// waiting for them runs again.
#[derive(Clone, Default)]
pub(crate) struct UrlWaits {
    /// The view's boxes of the window requests asked with `"bbox": "view"`, by their numbers: a
    /// request for the view joins one being made only when it was asked in the same view. Kept
    /// here, they go aside with a project and back on a rollback as the waits do.
    pub(crate) views: std::collections::BTreeMap<u64, [f64; 4]>,
    owners: std::collections::BTreeMap<u64, crate::policy::Continuation>,
    in_flight: Vec<(u64, Value, Instant)>,
    pub(super) landed: Vec<(u64, Value, CmdResult, Added)>,
    /// Requests given up (past [`REQUEST_WAIT`], or their command replaced or dropped), with their
    /// addresses (about [`MAX_EXPIRED`] at most, see `remember_given_up`): one that lands after is
    /// refused, not added with no command left to go on with it.
    expired: Vec<(u64, Value)>,
    /// Requests added, with their addresses (the latest [`MAX_EXPIRED`]): one landing again (a
    /// caller gave its number with the same address, then the app's own download came) isn't
    /// added twice.
    added: VecDeque<(u64, Value)>,
    /// A service's documents being read off the frame, by request number.
    reading: Vec<(u64, String, Arc<Mutex<Option<Result<Vec<u8>, String>>>>)>,
    /// Data cubes' summaries being read off the frame ([`super::summary`]).
    pub(super) summaries: Vec<super::summary::Reading>,
    /// GeoLibre runs plugin commands left to the app in the web app, not yet taken by it
    /// ([`super::geolibre_runs`]).
    pub(crate) runs: Vec<super::geolibre_runs::LeftRun>,
    /// Summaries run with callbacks no command waits for any more, whose read under way hasn't
    /// answered yet: they keep their turn until it does, and land nothing.
    pub(super) draining: Vec<super::summary::Reading>,
    /// The bytes the summaries' layers made hold, wherever they are kept (landed, or answering a
    /// command waiting to run again): each counted once, while it is held ([`super::summary`]).
    pub(crate) summary_bytes: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// What building the summaries' cubes said, put here as each cube is built, said by the
    /// session once each whatever becomes of the summary ([`super::summary`], #4465).
    pub(crate) build_said: super::super::cube::Said,
    /// Summaries asked for directly in the web app (#3883), not by a plugin command: their numbers,
    /// parameters and the authority of the call that asked (none outside a command). No command
    /// waits for them; the app adds each once it lands, while that authority lasts
    /// ([`Session::cube_summaries_landed`]).
    pub(super) direct: Vec<(u64, Value, super::summary::DirectOwner)>,
    /// Those of [`UrlWaits::direct`] that have landed, for the app to add: their numbers, commands,
    /// parameters, callers' authority and what they made.
    pub(super) direct_landed: Vec<super::summary::DirectLanded>,
}

/// What adding a landed download added, to tell when its command runs again whether it is still
/// there: an undo may have taken it away, and a layer added since may then have its id.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Added {
    /// The layers, by id, with their instance ids (fresh for each layer added, kept by a rename
    /// and by undo): a layer added since with the same id, even of a file of the same name, isn't
    /// them.
    layers: Vec<(u32, u64)>,
    /// The tile layers (a GeoTIFF read in place), as added: told apart by [`same_tile`].
    tiles: Vec<rustgis_map::tiles::TileLayer>,
    /// The map it was added to (its instance id, which stays with it as maps are removed or
    /// moved), which may not be the one shown when the command runs again.
    pub(crate) map: u64,
    /// A service's document read off the frame ([`Session::left_document`]), which adds nothing.
    pub(crate) document: Option<Arc<[u8]>>,
    /// A data cube's summary read off the frame ([`super::summary`]), which its command adds.
    pub(crate) summary: Option<super::summary::Summary>,
}

impl Added {
    /// What `answer` (adding a download) added to `map`, just after.
    pub(crate) fn of(map: &crate::map::Map, answer: &CmdResult) -> Added {
        let at = map.instance_id();
        let Ok(v) = answer else { return Added { map: at, ..Added::default() } };
        let ids = v.get("layers").and_then(Value::as_array).into_iter().flatten().chain(v.get("layer"));
        let mut layers: Vec<(u32, u64)> = Vec::new();
        for id in ids.filter_map(Value::as_u64).filter_map(|id| u32::try_from(id).ok()) {
            if let Some(l) = map.layer(id).filter(|_| !layers.iter().any(|(m, ..)| *m == id)) {
                layers.push((id, l.instance_id()));
            }
        }
        // A tile layer's answer is its place in the list, which changes: its address doesn't.
        let tiles = match (v.get("layer"), v.get("index").and_then(Value::as_u64)) {
            (None, Some(i)) => usize::try_from(i).ok().and_then(|i| map.tiles.get(i)).cloned().into_iter().collect(),
            _ => Vec::new(),
        };
        Added { layers, tiles, map: at, document: None, summary: None }
    }

    /// What a data cube's summary read off the frame made: no layer yet, its command adds them.
    pub(super) fn of_summary(summary: super::summary::Summary) -> Added {
        Added { summary: Some(summary), ..Added::default() }
    }

    /// `answer` as it stands in `map` now: a tile layer's place in the list, which moves as others
    /// are added or taken away, is where it is now.
    pub(crate) fn answer_now(&self, map: &crate::map::Map, answer: &CmdResult) -> CmdResult {
        let mut now = answer.clone();
        if let (Ok(v), Some(added)) = (&mut now, self.tiles.first())
            && v.get("index").is_some()
            && let Some(i) = map.tiles.iter().position(|t| same_tile(t, added))
        {
            v["index"] = json!(i);
        }
        now
    }

    /// Whether it holds anything: a failed download, or one whose answer names nothing, added
    /// nothing.
    pub(crate) fn added_any(&self) -> bool {
        !(self.layers.is_empty() && self.tiles.is_empty())
    }

    /// Whether any of it is no longer in `map` (or another layer has its id).
    pub(crate) fn gone(&self, map: &crate::map::Map) -> bool {
        self.layers.iter().any(|(id, instance)| map.layer(*id).is_none_or(|l| l.instance_id() != *instance))
            || self.tiles.iter().any(|added| !map.tiles.iter().any(|t| same_tile(t, added)))
    }
}

/// Whether `answer` added a standalone table (a file with no geometry) that is gone, by its id,
/// which no table gets again.
pub(crate) fn table_gone(answer: &CmdResult, project: &crate::project::Project) -> bool {
    let table = answer.as_ref().ok().filter(|v| v.get("table").is_some()).and_then(|v| v.get("id")).and_then(Value::as_u64);
    table.is_some_and(|id| !project.tables.iter().any(|t| u64::from(t.id) == id))
}

/// Whether tile layer `t` is `added`, which has no id: the same address, kind, role and look. A
/// map can't hold two with all of these (adding one replaces the other), so another layer of the
/// same address isn't it, and a rename keeps it.
fn same_tile(t: &rustgis_map::tiles::TileLayer, added: &rustgis_map::tiles::TileLayer) -> bool {
    t.url == added.url && t.kind == added.kind && t.overlay == added.overlay && t.style_layers == added.style_layers
}

/// What a notice of a run replaced or dropped adds for the downloads only it asked for that
/// were never started (`cancelled`): nothing when there are none.
fn not_started(cancelled: &[String]) -> String {
    match cancelled {
        [] => String::new(),
        [one] => format!("; its download of {} wasn't started, and won't be", crate::sources::address_in_message(one)),
        many => {
            let shown: Vec<_> = many.iter().map(|u| crate::sources::address_in_message(u)).collect();
            format!("; its {} downloads not yet started won't be: {}", many.len(), shown.join(", "))
        }
    }
}

/// The most given-up requests whose downloads are still out: each is remembered until its
/// download lands (and is refused) or fails, and while this many are, plugin commands ask for no
/// more downloads.
const MAX_EXPIRED: usize = 1024;

/// Whether `params` (a front end's `layer.addUrl` or `layer.addDownload`) are what `asked`
/// asked for: the same address (spaces around it set aside), and every other key it gave that
/// the front end passes on, with the same value. What the front end leaves out or sets itself,
/// and what the app adds of its own (`id`), don't count. Another import of the same address
/// (other columns, another name) isn't it. A byte range of a GRIB file (`"bytes"`) comes back as
/// the address the front end downloads, with the range marked in it
/// ([`crate::cmd::layer::ranged_address`]), and its rows of a box (`"bbox"`) with the box too.
fn asked_by(asked: &Value, params: &Value) -> bool {
    // A summary read off the frame, or a GeoLibre run, has no address: no front end's download is it.
    if super::summary::is_summary(asked) || super::geolibre_runs::is_run(asked) {
        return false;
    }
    let Some(o) = asked.as_object() else { return false };
    let range = match asked.get("bytes").and_then(Value::as_array).map(Vec::as_slice) {
        Some([a, b]) => a.as_u64().zip(b.as_u64()),
        _ => None,
    };
    // What the front end passes on to a download's own `layer.addUrl` (the desktop app's
    // `ui.addUrl`): only these come back, and must come back the same. Any other key (`whole`,
    // `cog`, `dates`, a `name` that isn't text…) it leaves out. `zoom` it passes on, but may change
    // (a link's data, once zoomed to), so it isn't compared.
    let passed_on = |k: &str, v: &Value| match k {
        "name" | "layer" | "crs" | "connection" => v.as_str().is_some_and(|s| !s.trim().is_empty()),
        "x" | "y" | "wkt" | "delimiter" | "paperSpace" | "blocks" | "stream" | "as" => !v.is_null(),
        "service" | "coverage" | "anonymous" => v == &json!(true),
        "bounds" => v.is_array(),
        "where" => v.is_string(),
        _ => false,
    };
    let given = o.iter().all(|(k, v)| match k.as_str() {
        "url" => {
            let (u, given) = (v.as_str(), params["url"].as_str().map(str::trim));
            // The desktop app marks a range on the address as asked, spaces and all; it may come
            // marked on it trimmed too.
            u.map(str::trim) == given
                || u.zip(range)
                    .is_some_and(|(u, r)| [u, u.trim()].iter().any(|u| given == Some(crate::cmd::layer::ranged_address(u, r).trim())))
        }
        _ if passed_on(k, v) => params.get(k) == Some(v),
        _ => true,
    });
    // The rows of a box of a range (`"bbox"` with `"bytes"`, #3055) come back with their box marked
    // (`"window"`, as the app reads them off the frame), or as asked: the range with another box,
    // or with none (the whole record), isn't it, nor is a box for a range asked without one.
    // A vector area comes back with its original box on the download parameters.
    let boxed = |q: &Value| {
        q.get("window")
            .and_then(|w| w.get("bbox"))
            .or_else(|| q.get("bbox"))
            .filter(|b| !b.is_null() && b.as_bool() != Some(false))
            .cloned()
    };
    let vector =
        asked.get("url").and_then(Value::as_str).is_some_and(rustgis_data::source::is_remote_name) && super::b(asked, "cog") != Some(true);
    let boxes = (range.is_none() && !vector) || boxed(asked) == boxed(params);
    // ... and nothing it passes on that wasn't asked for (another import of the address).
    given && boxes && params.as_object().is_none_or(|p| p.iter().all(|(k, v)| k == "url" || !passed_on(k, v) || o.get(k) == Some(v)))
}

impl UrlWaits {
    pub(crate) fn owner(&self, n: u64) -> Option<&crate::policy::Continuation> {
        self.owners.get(&n)
    }

    /// The number of a download being made for `asked`, or made and added while its command
    /// waits to run again: a request made again then is that one, not another download.
    pub(crate) fn in_flight(&self, asked: &Value, owns: impl Fn(u64) -> bool) -> Option<u64> {
        // One that failed added nothing: asked again, it is downloaded again.
        let made = self.landed.iter().find(|(n, q, answer, _)| answer.is_ok() && owns(*n) && same_request(q, asked)).map(|(n, ..)| *n);
        self.in_flight.iter().find(|(n, q, _)| owns(*n) && same_request(q, asked)).map(|(n, ..)| *n).or(made)
    }

    /// Whether what request `n` added once it landed is no longer in the project.
    pub(crate) fn taken_away(&self, n: u64, project: &crate::project::Project) -> bool {
        self.landed.iter().any(|(m, _, answer, added)| {
            *m == n
                && (table_gone(answer, project)
                    || (added.added_any()
                        && project.maps.iter().find(|map| map.instance_id() == added.map).is_none_or(|map| added.gone(map))))
        })
    }

    /// Whether a front end's `params` (a `layer.addUrl` or `layer.addDownload` carrying number
    /// `n`) are what request `n` asked for: the same address. A number given with another address
    /// matches nothing, so no caller can land another command's wait.
    pub(crate) fn holds(&self, n: u64, params: &Value) -> bool {
        self.in_flight.iter().any(|(m, q, _)| *m == n && asked_by(q, params))
    }

    /// Whether request `n` is waited for (being made, or landed).
    pub(crate) fn has(&self, n: u64) -> bool {
        self.in_flight.iter().any(|(m, ..)| *m == n) || self.landed.iter().any(|(m, ..)| *m == n)
    }

    /// Request `n` landed, as `answer`, having `added` that: kept when a plugin command waits for it.
    pub(crate) fn land(&mut self, n: u64, answer: CmdResult, added: Added) {
        if let Some(i) = self.in_flight.iter().position(|(m, ..)| *m == n) {
            let (_, asked, _) = self.in_flight.remove(i);
            // (A document or a summary adds nothing, and no front end lands it again by its number.)
            if answer.is_ok() && added.document.is_none() && added.summary.is_none() {
                if self.added.len() >= MAX_EXPIRED {
                    self.added.pop_front();
                }
                self.added.push_back((n, asked.clone()));
            }
            self.landed.push((n, asked, answer, added));
        }
    }

    /// Whether `params` land request `n` again: it was added already.
    pub(crate) fn added_already(&self, n: u64, params: &Value) -> bool {
        self.added.iter().any(|(m, q)| *m == n && asked_by(q, params))
    }

    /// Whether request `n` is being made: waited for, and not landed.
    pub(super) fn waits_for(&self, n: u64) -> bool {
        self.in_flight.iter().any(|(m, ..)| *m == n)
    }

    /// Waits for request `n`, which asked for `asked`.
    pub(super) fn wait(&mut self, n: u64, asked: Value) {
        if !self.has(n) {
            self.in_flight.push((n, asked, Instant::now()));
        }
    }

    /// Downloads waited for past [`REQUEST_WAIT`] by `now` land as failed, and are remembered as
    /// given up: their addresses, redacted, to be said (a notice with a key in it loses what
    /// follows it).
    fn expire_at(&mut self, now: Instant) -> Vec<String> {
        let late: Vec<(u64, Value)> = self
            .in_flight
            .iter()
            // A summary still being read, or a GeoLibre run, has its own end, and its Cancel.
            .filter(|(n, q, at)| {
                now.saturating_duration_since(*at) >= REQUEST_WAIT && !self.summarising(*n) && !super::geolibre_runs::is_run(q)
            })
            .map(|(n, q, _)| (*n, q.clone()))
            .collect();
        let mut addresses = Vec::new();
        for (n, asked) in late {
            self.land(n, Err(format!("no download in {} minutes", REQUEST_WAIT.as_secs() / 60)), Added::default());
            addresses.extend(asked["url"].as_str().map(crate::sources::address_in_message));
            self.remember_given_up(n, asked);
        }
        addresses
    }

    /// Request `n`, no command waiting for it any more, is given up: forgotten, and remembered
    /// so a late landing is refused.
    /// `taken`: whether the front end took it (it may still land); one it didn't is just forgotten.
    pub(super) fn give_up(&mut self, n: u64, taken: bool) {
        // A summary being read is stopped, and never lands: there is nothing to refuse later.
        let taken = taken && !self.summarising(n);
        self.stop_summaries(|m| m != n);
        if let Some(i) = self.in_flight.iter().position(|(m, ..)| *m == n) {
            let (_, asked, _) = self.in_flight.remove(i);
            if taken {
                self.remember_given_up(n, asked);
            }
        }
        self.landed.retain(|(m, ..)| *m != n);
        if !taken {
            self.owners.remove(&n);
        }
    }

    /// Kept until its download lands (and is refused) or fails: never forgotten while it can
    /// still land. [`MAX_EXPIRED`] bounds them by refusing new downloads instead, so those under
    /// way by then can still take them a little past it.
    fn remember_given_up(&mut self, n: u64, asked: Value) {
        self.expired.push((n, asked));
    }

    /// Starts reading the document `asked` for off the frame, as request `n`.
    pub(crate) fn read_document(&mut self, n: u64, asked: &Value) {
        let slot: Arc<Mutex<Option<Result<Vec<u8>, String>>>> = Arc::default();
        let land = slot.clone();
        let url = asked["url"].as_str().unwrap_or("").to_string();
        let read = url.clone();
        crate::render::rustgis_tiles::cache::download_within_with_origin(
            &url,
            MAX_DOCUMENT,
            DOCUMENT_TIMEOUT,
            Box::new(move |r| *land.lock().unwrap_or_else(|e| e.into_inner()) = Some(document_read(&read, r))),
        );
        self.reading.push((n, url, slot));
    }

    /// Lands the documents read by now. One whose command gave up is dropped, and forgotten.
    fn documents_in(&mut self) {
        for (n, url, slot) in std::mem::take(&mut self.reading) {
            let answer = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
            let Some(answer) = answer else {
                self.reading.push((n, url, slot));
                continue;
            };
            match answer {
                Ok(bytes) => self.land(n, Ok(json!({})), Added { document: Some(bytes.into()), ..Added::default() }),
                // Its command gets this as its answer: without the address's keys.
                Err(e) => self.land(n, Err(crate::sources::message_with_address(&url, &e)), Added::default()),
            }
            self.refused(n);
        }
    }

    /// Whether as many given-up downloads are still out as are remembered ([`MAX_EXPIRED`]).
    fn given_up_full(&self) -> bool {
        self.expired.len() >= MAX_EXPIRED
    }

    /// Whether `params` land a request that was given up: its command no longer waits for it.
    pub(crate) fn given_up(&self, n: u64, params: &Value) -> bool {
        self.expired.iter().any(|(m, q)| *m == n && asked_by(q, params))
    }

    /// A given-up request's late download was refused: nothing more to remember of it.
    pub(crate) fn refused(&mut self, n: u64) {
        self.expired.retain(|(m, _)| *m != n);
        if !self.has(n) {
            self.owners.remove(&n);
        }
    }

    /// Keeps the views of the requests still being made or landed only.
    fn prune_views(&mut self) {
        let live: Vec<u64> = self.in_flight.iter().map(|(n, ..)| *n).chain(self.landed.iter().map(|(n, ..)| *n)).collect();
        self.views.retain(|n, _| live.contains(n));
    }

    /// Only what `waiting` still waits for is kept.
    fn keep_only(&mut self, waiting: &[Retry]) {
        let wanted = |n: &u64| waiting.iter().any(|r| r.requests.contains(n));
        self.in_flight.retain(|(n, ..)| wanted(n));
        self.landed.retain(|(n, ..)| wanted(n));
        self.views.retain(|n, _| wanted(n));
        self.stop_summaries(|n| wanted(&n));
        let retained: Vec<u64> = self
            .in_flight
            .iter()
            .map(|(n, ..)| *n)
            .chain(self.landed.iter().map(|(n, ..)| *n))
            .chain(self.expired.iter().map(|(n, ..)| *n))
            .collect();
        self.owners.retain(|n, _| retained.contains(n));
    }
}

/// The bytes of a service's document read off the frame from `url`. One that came from the
/// internet, wherever its name pointed, is recorded so ([`cache::restrict_to_public`]): the
/// command, run again, reads the documents it links to and adds the layers it lists only from
/// there, as it does for a document it fetches itself.
///
/// [`cache::restrict_to_public`]: crate::render::rustgis_tiles::cache::restrict_to_public
pub(crate) fn document_read(url: &str, read: Result<crate::render::rustgis_tiles::cache::Fetched, String>) -> Result<Vec<u8>, String> {
    read.map(|fetched| {
        if fetched.origin.reach() == address::Reach::Public {
            crate::render::rustgis_tiles::cache::restrict_to_public(url);
        }
        fetched.bytes
    })
}

/// A download request without its number: what a command asked for.
pub(crate) fn without_request(p: &Value) -> Value {
    let mut p = p.clone();
    if let Some(o) = p.as_object_mut() {
        o.remove("request");
    }
    p
}

/// Whether a download request asks for a service's document, which the session reads itself,
/// rather than data for the app to add.
pub(crate) fn is_document(p: &Value) -> bool {
    p.get("document").and_then(Value::as_bool) == Some(true)
}

/// Whether two download requests ask for the same thing, whatever their numbers, and whatever
/// spaces are around their addresses (the app downloads the address trimmed).
pub(crate) fn same_request(a: &Value, b: &Value) -> bool {
    let asked = |p: &Value| {
        let mut p = without_request(p);
        if let Some(u) = p.get("url").and_then(Value::as_str).map(|u| u.trim().to_string()) {
            p["url"] = json!(u);
        }
        p
    };
    asked(a) == asked(b)
}

impl Session {
    /// What a call for download `p` asks for: without its number, and read with no saved login
    /// when it comes from a plugin's command. The front end runs the queued request after that
    /// scope has ended, so the opt-out goes with it through probes, whole-file fallbacks and the
    /// eventual `layer.addDownload`; a command run again asks for the same.
    pub(crate) fn asked_for(&self, p: &Value) -> Value {
        let mut asked = without_request(p);
        if let Some(o) = asked.as_object_mut() {
            // Only the session tells windows of the view apart ([`Session::with_view`]): a caller's
            // own `viewAsked` is left out.
            o.remove(VIEW_ASKED);
            // Kept as the booleans the app reads them as, so completing the download matches.
            for key in crate::cmd::READ_FLAGS {
                if let Some(read) = o.get(key).and_then(crate::cmd::bool_value) {
                    o.insert(key.into(), json!(read));
                }
            }
            if self.web_logins.is_anonymous() {
                o.insert("anonymous".into(), json!(true));
            }
        }
        asked
    }

    /// What a command run again is answered for `wanted`: what adding the download answered, and
    /// what it added. A failure answers once a run, and a call made again after it is a new try:
    /// each run gets what the run before it got, in order, so a command that tries again after a
    /// failure goes on to its next try, and doesn't find the same failure every time.
    pub(crate) fn rerun_answer(&mut self, wanted: &Value) -> Option<(CmdResult, Added)> {
        let told = &self.rerun_told;
        let at = self
            .rerun_landed
            .iter()
            .enumerate()
            .position(|(i, (asked, answer, _))| same_request(asked, wanted) && (answer.is_ok() || !told.contains(&i)))?;
        let (_, answer, added) = self.rerun_landed.get(at)?;
        let answered = (answer.clone(), added.clone());
        if answered.0.is_err() {
            self.rerun_told.push(at);
        }
        Some(answered)
    }

    /// The service document at `url`, for a plugin command's `service.add` (#1319): what reading it
    /// off the frame gave, or `None` when it is asked for now, and the command runs again once it
    /// has come. Its waiting, replacing and giving up are a download's. `Err` when it can't be asked
    /// for now, with as many being read as can be: not a read that failed.
    pub(crate) fn left_document(&mut self, url: &str) -> Result<Option<Result<Arc<[u8]>, String>>, String> {
        let asked = self.asked_for(&json!({"url": url, "document": true}));
        if let Some((answer, added)) = self.rerun_answer(&asked) {
            return Ok(Some(answer.and_then(|_| added.document.ok_or_else(|| "no document came".to_string()))));
        }
        // Asked for already in this call, or by a run before it for the same caller: that read,
        // not another (as a download is shared, `enqueue_url`).
        let caller = self.continuation().ok();
        let owns = |n: u64| {
            caller.as_ref().is_some_and(|c| {
                self.url_waits.owner(n).is_some_and(|owner| self.same_url_caller(owner, c) && self.check_continuation(owner).is_ok())
            })
        };
        let now = self.call_requests.as_deref().unwrap_or_default();
        let number =
            match now.iter().find(|(_, q)| same_request(q, &asked)).map(|(n, _)| *n).or_else(|| self.url_waits.in_flight(&asked, owns)) {
                Some(n) => n,
                None => {
                    // Each one read stays in memory, so they wait in the numbers a download does.
                    let reading = self.url_waits.reading.len() + now.iter().filter(|(_, q)| is_document(q)).count();
                    if reading >= crate::MAX_URL_REQUESTS {
                        return Err(format!("{} documents are already being read; try again when they have come", crate::MAX_URL_REQUESTS));
                    }
                    self.next_request += 1;
                    self.next_request
                }
            };
        if let Some(asked_now) = self.call_requests.as_mut()
            && !asked_now.iter().any(|(n, _)| *n == number)
        {
            asked_now.push((number, asked));
        }
        Ok(None)
    }

    /// What a window of the view was asked as, for a command run again to be answered by: `asked`
    /// with the box the view was then (`UrlWaits::views`), so two windows of the view asked in
    /// two views are told apart. Others are `asked` as it is.
    pub(crate) fn with_view(asked: &Value, view: Option<[f64; 4]>) -> Value {
        let mut asked = asked.clone();
        if let (Some(v), Some(o)) = (view, asked.as_object_mut()) {
            o.insert(VIEW_ASKED.into(), json!(v));
        }
        asked
    }

    /// Whether a command run again has an answer for `wanted`.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn rerun_has(&self, wanted: &Value) -> bool {
        let wanted = self.asked_for(wanted);
        self.rerun_landed.iter().any(|(asked, ..)| same_request(asked, &wanted))
    }

    /// Keeps plugin command `id` to run again once `urls` (cache keys) have landed, and the
    /// downloads it left to the app (`requests`: their numbers and what was asked) have been
    /// added: its answer, which says so.
    pub(super) fn retry_plugin(&mut self, id: &str, params: &Value, run: u64, urls: Vec<String>, requests: Vec<(u64, Value)>) -> CmdResult {
        let tries = self.retry_tries;
        if tries >= MAX_RETRIES {
            // This call's downloads went with its undo, and aren't queued again; one another run
            // waits for still comes.
            let dropped: Vec<String> =
                requests.iter().filter(|(n, _)| !self.url_waits.has(*n)).filter_map(|(_, q)| q["url"].as_str().map(String::from)).collect();
            return Err(format!("{id}: gave up after fetching {MAX_RETRIES} times{}", not_started(&dropped)));
        }
        let continuation = self.continuation()?;
        // Past the given-up downloads that can still land, no more are asked for: each must be
        // remembered until it lands, to be refused then. Those not yet taken by the front end
        // aren't downloaded. It is refused before any wait changes, so the command's earlier run
        // and the others still wait.
        let fresh = |s: &Self, n: &u64| !s.url_waits.has(*n) && !s.plugin_retries.iter().any(|r| r.requests.contains(n));
        if requests.iter().any(|(n, _)| fresh(self, n)) && self.url_waits.given_up_full() {
            let mut cancelled = Vec::new();
            for (n, _) in &requests {
                if fresh(self, n) {
                    cancelled.extend(
                        self.url_requests
                            .iter()
                            .filter(|q| q.params()["request"].as_u64() == Some(*n))
                            .filter_map(|q| q.params()["url"].as_str().map(String::from)),
                    );
                    self.url_requests.retain(|q| q.params()["request"].as_u64() != Some(*n));
                    self.retire_abandoned_requests();
                }
            }
            return Err(format!(
                "{id}: {MAX_EXPIRED} downloads plugin commands stopped waiting for are still under way; run it again once they have come in{}",
                not_started(&cancelled)
            ));
        }
        // One waiting run per command: the latest call's, which replaces an earlier one. The
        // downloads a replaced or dropped run alone waited for are given up, so they aren't added
        // with no command to go on with them.
        let keeps: Vec<u64> = requests.iter().map(|(n, _)| *n).collect();
        if let Some(i) = self.plugin_retries.iter().position(|r| r.id == id && self.same_url_caller(&r.continuation, &continuation)) {
            let old = self.plugin_retries.remove(i);
            let cancelled = self.give_up_requests(&old, &keeps);
            self.notify(
                format!("{id}: an earlier run still waiting for the web was replaced by this one{}", not_started(&cancelled)),
                false,
            );
        }
        if self.plugin_retries.len() >= MAX_WAITING {
            let dropped = self.plugin_retries.remove(0);
            let cancelled = self.give_up_requests(&dropped, &keeps);
            let said = format!("{}: dropped while waiting for the web (too many plugin commands waiting)", dropped.id);
            self.notify(format!("{said}{}", not_started(&cancelled)), true);
        }
        // `urls` are cache keys (`<plugin> <url>`; plugin ids have no spaces): the answer names
        // the addresses, without their keys: the assistant and MCP get it as it is.
        // A key's `#…` names what the fetch asked for ([`Asked::key`]), not the address.
        let address = |k: &str| {
            let u = k.split_once(' ').map_or(k, |(_, u)| u);
            u.split_once('#').map_or(u, |(u, _)| u).to_string()
        };
        let mut fetching: Vec<String> = urls.iter().map(|k| crate::sources::redact(&address(k))).collect();
        // Two ranges of one file are one address.
        let mut seen = std::collections::HashSet::new();
        fetching.retain(|u| seen.insert(u.clone()));
        let mut answer = json!({"pending": true});
        if !fetching.is_empty() {
            answer["fetching"] = json!(fetching);
        }
        let (runs, requested): (Vec<&(u64, Value)>, Vec<&(u64, Value)>) =
            requests.iter().partition(|(_, q)| super::geolibre_runs::is_run(q));
        let (summaries, downloads): (Vec<&(u64, Value)>, Vec<&(u64, Value)>) =
            requested.into_iter().partition(|(_, q)| super::summary::is_summary(q));
        if !downloads.is_empty() {
            answer["downloading"] = json!(downloads.iter().map(|(_, q)| q["url"].as_str().map(crate::sources::redact)).collect::<Vec<_>>());
        }
        // A summary read off the frame, by its command's name.
        if !summaries.is_empty() {
            answer["reading"] = json!(summaries.iter().map(|(_, q)| q["summary"].clone()).collect::<Vec<_>>());
        }
        // A GeoLibre run left to the app, by its tool's id.
        if !runs.is_empty() {
            answer["running"] = json!(runs.iter().map(|(_, q)| super::geolibre_runs::tool_of(q)).collect::<Vec<_>>());
        }
        let numbers = requests.iter().map(|(n, _)| *n).collect();
        for (n, asked) in requests {
            self.url_waits.wait(n, asked);
            self.url_waits.owners.entry(n).or_insert_with(|| continuation.clone());
        }
        // What this run already had answered (it is a rerun waiting again): kept for the next.
        let answered = self.rerun_landed.clone();
        let said = self.rerun_said.clone();
        self.plugin_retries.push(Retry {
            continuation,
            id: id.to_string(),
            params: params.clone(),
            // (A run again holds the view of its first, so this keeps it.)
            view: (self.map().camera, self.view_size),
            notices: self.notice_mark(),
            urls,
            requests: numbers,
            answered,
            said,
            tries: tries + 1,
            run,
        });
        Ok(answer)
    }

    /// Whether request `n` is still kept by `keeps`, a rerun, or one of `retries`.
    fn request_is_kept<'a>(&self, n: u64, keeps: &[u64], mut retries: impl Iterator<Item = &'a Retry>) -> bool {
        keeps.contains(&n) || self.rerun_requests.contains(&n) || retries.any(|r| r.requests.contains(&n))
    }

    /// Whether replacing `command`'s waiting run would give up request `n`: that run waits for it,
    /// whichever command asked first, and neither the new call nor another waiting run keeps it.
    #[cfg(feature = "geolibre")]
    pub(crate) fn replacement_gives_up_request(&self, command: &str, continuation: &crate::policy::Continuation, n: u64) -> bool {
        let keeps: Vec<u64> = self.call_requests.as_deref().unwrap_or_default().iter().map(|(kept, _)| *kept).collect();
        let own = |r: &&Retry| r.id == command && self.same_url_caller(&r.continuation, continuation);
        self.plugin_retries.iter().any(|r| own(&r) && r.requests.contains(&n))
            && !self.request_is_kept(n, &keeps, self.plugin_retries.iter().filter(|r| !own(r)))
    }

    /// Gives up the downloads `gone` waited for that neither `keeps` (the run replacing it) nor
    /// another waiting run still waits for: the addresses of those not started, which are never
    /// downloaded now. (One under way is refused, and said, when it lands.)
    fn give_up_requests(&mut self, gone: &Retry, keeps: &[u64]) -> Vec<String> {
        let mut cancelled = Vec::new();
        for n in &gone.requests {
            if !self.request_is_kept(*n, keeps, self.plugin_retries.iter()) {
                // Not yet taken by the front end: not downloaded at all, so nothing will land it.
                let queued: Vec<String> = self
                    .url_requests
                    .iter()
                    .filter(|q| q.params()["request"].as_u64() == Some(*n))
                    .filter_map(|q| q.params()["url"].as_str().map(String::from))
                    .collect();
                // A GeoLibre run the app hasn't taken isn't run.
                let run_queued = self.drop_queued_geolibre_run(*n);
                self.url_waits.give_up(*n, queued.is_empty() && !run_queued);
                self.url_requests.retain(|q| q.params()["request"].as_u64() != Some(*n));
                self.retire_abandoned_requests();
                cancelled.extend(queued);
            }
        }
        cancelled
    }

    /// Whether plugin commands are waiting for their fetches or downloads, so the front end
    /// keeps polling.
    pub fn plugin_retries_waiting(&self) -> bool {
        !self.plugin_retries.is_empty()
    }

    /// Whether plugin command `id` is waiting to run again with these parameters: asked for again,
    /// it would only start over.
    pub fn plugin_command_waits(&self, id: &str, params: &Value) -> bool {
        self.plugin_retries.iter().any(|r| r.id == id && r.params == *params)
    }

    /// The plugin command waiting longest for its fetches or downloads, for the front end to show:
    /// not while the latest notice is an error given since it began to wait, which goes first. A
    /// command may wait for minutes, while the window takes other work.
    pub fn plugin_command_waiting(&self) -> Option<&str> {
        let first = self.plugin_retries.first()?;
        let failed = self.notices_since(first.notices).last().is_some_and(|n| n.error);
        (!failed).then_some(first.id.as_str())
    }

    /// Runs again the plugin commands whose fetches have all landed and whose downloads the app
    /// has all added (see `host.fetch` and `layer.addUrl` in `docs/plugins.md`): each command and
    /// what it answered this time. Its `layer.addUrl` calls answer what adding each download
    /// answered. Errors are also given as notices, as for any command.
    pub fn poll_plugin_retries(&mut self) -> Vec<(String, CmdResult)> {
        self.poll_plugin_retries_at(Instant::now())
    }

    /// [`Session::poll_plugin_retries`] as at `now`: downloads waited for past [`REQUEST_WAIT`]
    /// by then are given up (a test passes a later time instead of backdating the waits).
    fn poll_plugin_retries_at(&mut self, now: Instant) -> Vec<(String, CmdResult)> {
        self.url_waits.documents_in();
        self.summaries_said();
        if self.plugin_retries.is_empty() {
            self.url_waits.prune_views();
            return Vec::new();
        }
        // Said here too: the command may go on without it, and what it answers goes nowhere.
        let minutes = REQUEST_WAIT.as_secs() / 60;
        match self.url_waits.expire_at(now).as_slice() {
            [] => {}
            [url] => self.notify(format!("{url}: no download in {minutes} minutes, so its plugin command stopped waiting for it"), true),
            many => self.notify(
                format!(
                    "{} downloads gave nothing in {minutes} minutes, so their plugin commands stopped waiting for them: {}",
                    many.len(),
                    many.join(", ")
                ),
                true,
            ),
        }
        let (ready, waiting): (Vec<Retry>, Vec<Retry>) = std::mem::take(&mut self.plugin_retries).into_iter().partition(|r| {
            let c = cache();
            r.urls.iter().all(|u| c.landed(u)) && r.requests.iter().all(|n| self.url_waits.landed.iter().any(|(m, ..)| m == n))
        });
        self.plugin_retries = waiting;
        // A command run before them may drop or replace one waiting for the same download: still
        // theirs, not given up.
        self.rerun_requests = ready.iter().flat_map(|r| r.requests.iter().copied()).collect();
        let ran = ready
            .into_iter()
            .map(|r| {
                // What its downloads answered, for its `layer.addUrl` calls: those of its earlier
                // runs, and the ones it waited for. These stay in `landed` until no command waits
                // for them (`keep_only`, below), so another command waiting for the same download
                // gets the answer too.
                let mine = self.url_waits.landed.iter().filter(|(n, ..)| r.requests.contains(n)).map(|(n, asked, answer, added)| {
                    (Self::with_view(asked, self.url_waits.views.get(n).copied()), answer.clone(), added.clone())
                });
                self.rerun_landed = r.answered.iter().cloned().chain(mine).collect();
                self.rerun_said = r.said;
                self.retry_tries = r.tries;
                self.retry_run = r.run;
                // It sees the view it first ran with, whichever map is shown now, so it asks for the
                // same area; one it doesn't move itself goes back to what the user has moved to since.
                let (held, size) = r.view;
                let map = self.map().instance_id();
                let shown = std::mem::replace(&mut self.map_mut().camera, held);
                let shown_size = std::mem::replace(&mut self.view_size, size);
                // Run as the app runs a plugin's command, as the caller it first ran for: what it
                // asks for now is left to the app.
                let res = self.with_deferred_downloads(|s| s.retry_continuation(&r.continuation, &r.params));
                self.view_size = shown_size;
                if let Some(m) = self.project.maps.iter_mut().find(|m| m.instance_id() == map && m.camera == held) {
                    m.camera = shown;
                }
                self.retry_tries = 0;
                self.retry_run = 0;
                self.rerun_landed.clear();
                self.rerun_told.clear();
                self.rerun_said.clear();
                (r.id, res)
            })
            .collect();
        self.rerun_requests.clear();
        // Downloads no command waits for any more (it was run again, replaced or dropped).
        let waiting = std::mem::take(&mut self.plugin_retries);
        self.url_waits.keep_only(&waiting);
        self.plugin_retries = waiting;
        ran
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A long refused address is shortened without cutting an omission marker in half: the
    /// address before it is cut instead, and its query stays out.
    #[test]
    fn a_shortened_refused_address_keeps_whole_markers() {
        let url = format!("ftp://h.example/{}?page=1&token=hidden", "a".repeat(52));
        let error = checked(&url).unwrap_err();
        assert!(!error.contains("hidden") && !error.contains("page=1"), "{error}");
        assert!(error.ends_with("a…[query omitted]: plugins fetch only http:// and https:// addresses"), "{error}");
        assert_eq!(error.split(": plugins").next().map(|a| a.chars().count()), Some(80), "{error}");
    }

    /// A failure answers once a run, in the order it came, and a call made again after it is a new
    /// download: a command trying again gets its next try, not the same failure for ever. What was
    /// added answers as often as it is asked for (#1319).
    #[test]
    fn a_failed_answer_is_given_once_a_run() {
        let mut s = Session::new(crate::sample::world_project());
        s.leave_downloads = true;
        let id = u64::from(s.map().layers[0].id);
        let asked = json!({"url": "https://x.org/a.geojson"});
        let failed: CmdResult = Err("https://x.org/a.geojson: 502 Bad Gateway".into());
        s.rerun_landed = vec![(asked.clone(), failed.clone(), Added::default())];
        assert_eq!(s.run("layer.addUrl", &asked), failed);
        assert_eq!(s.run("layer.addUrl", &asked).unwrap()["pending"], true, "the next try");
        assert_eq!(s.take_url_requests().len(), 1);
        // The next run: that failure again, in its place, then what the try that followed gave.
        s.rerun_told.clear();
        let answer: CmdResult = Ok(json!({"layer": id}));
        s.rerun_landed.push((asked.clone(), answer.clone(), Added::of(s.map(), &answer)));
        assert_eq!(s.run("layer.addUrl", &asked), failed);
        for _ in 0..2 {
            assert_eq!(s.run("layer.addUrl", &asked), answer);
        }
        assert!(s.take_url_requests().is_empty(), "nothing asked again");
    }

    /// A document asked for twice in one call is one read, and they wait in the numbers a download
    /// does: each stays in memory until its command has run (#1319).
    #[test]
    fn documents_asked_for_in_a_call_are_one_read_each_and_limited() {
        let mut s = Session::new(crate::sample::world_project());
        s.call_requests = Some(Vec::new());
        assert!(s.left_document("https://x.org/same").unwrap().is_none());
        assert!(s.left_document("https://x.org/same").unwrap().is_none());
        assert_eq!(s.call_requests.as_ref().unwrap().len(), 1);
        for i in 1..crate::MAX_URL_REQUESTS {
            assert!(s.left_document(&format!("https://x.org/{i}")).unwrap().is_none());
        }
        let e = s.left_document("https://x.org/one-more").unwrap_err();
        assert!(e.contains("already being read"), "{e}");
        assert_eq!(s.call_requests.as_ref().unwrap().len(), crate::MAX_URL_REQUESTS);
        // One already asked for is still answered as waiting.
        assert!(s.left_document("https://x.org/same").unwrap().is_none());
    }

    /// `layer.addUrl` can't mark its download as a service's document: nothing would add it, and
    /// nothing would say so. A plugin's call and a direct one are refused, and nothing is read (#1319).
    #[test]
    fn a_download_cannot_be_marked_as_a_document() {
        let mut s = Session::new(crate::sample::world_project());
        s.leave_downloads = true;
        s.call_requests = Some(Vec::new());
        let marked = json!({"url": "https://x.org/a.csv", "document": true});
        assert!(s.run("layer.addUrl", &marked).unwrap_err().contains("internal"));
        assert!(s.call_requests.as_ref().unwrap().is_empty() && s.url_waits.reading.is_empty());
        // Without the mark, it is a download as ever.
        assert_eq!(s.run("layer.addUrl", &json!({"url": "https://x.org/a.csv"})).unwrap()["pending"], true);
    }

    /// A run refused for too many given-up downloads starts none of its documents' reads: with no
    /// command waiting, nothing would take them (#1319).
    #[test]
    fn a_refused_run_starts_no_read() {
        use rustgis_plugins as plugins;
        let pkg = plugins::Package::from_zip(&rustgis_plugins::testing::package("refused-read", &["edit", "network"])).unwrap();
        plugins::load(pkg, "test").unwrap();
        let mut s = Session::new(crate::sample::world_project());
        for n in 0..MAX_EXPIRED as u64 {
            s.url_waits.remember_given_up(n + 1000, json!({"url": format!("https://x.org/{n}")}));
        }
        let forwarded = json!({"op": "service.add", "params": {"url": "https://x.org/wfs", "type": "wfs", "layer": "a"}});
        let e = s.run_leaving_downloads("plugin:refused-read/f", &forwarded).unwrap_err();
        assert!(e.contains("still under way"), "{e}");
        assert!(s.url_waits.reading.is_empty());
        plugins::unload("refused-read");
    }

    /// A document read takes no download's place among those added: past [`MAX_EXPIRED`]
    /// documents, a download added is still refused when it lands again (#1319).
    #[test]
    fn documents_read_keep_no_download_out_of_those_added() {
        let mut waits = UrlWaits::default();
        waits.wait(1, json!({"url": "https://x.org/a.csv"}));
        waits.land(1, Ok(json!({})), Added::default());
        for n in 0..MAX_EXPIRED as u64 {
            waits.wait(n + 2, json!({"url": format!("https://x.org/doc/{n}"), "document": true}));
            waits.land(n + 2, Ok(json!({})), Added { document: Some(Arc::from(&b"caps"[..])), ..Added::default() });
        }
        assert!(waits.added_already(1, &json!({"url": "https://x.org/a.csv", "request": 1})));
    }

    /// A document read off the frame lands for the command waiting for it; one whose command gave
    /// up is dropped and forgotten. An unread one stays out, and asks nothing of the app (#1319).
    #[test]
    fn documents_read_off_the_frame_land_or_are_dropped() {
        let reading = |answer| -> Arc<Mutex<Option<Result<Vec<u8>, String>>>> { Arc::new(Mutex::new(answer)) };
        let doc = |n: u32| json!({"url": format!("https://x.org/{n}"), "document": true});
        let mut waits = UrlWaits::default();
        waits.wait(1, doc(1));
        waits.wait(2, doc(2));
        waits.wait(3, doc(3));
        waits.remember_given_up(4, doc(4));
        // Each read carries the address it fetched, which the error names.
        waits.reading = vec![
            (1, "https://x.org/1".into(), reading(Some(Ok(b"caps".to_vec())))),
            (2, "https://x.org/2?token=hunter2".into(), reading(Some(Err("https://x.org/2?token=hunter2: 404 Not Found".into())))),
            (3, "https://x.org/3".into(), reading(None)),
            (4, "https://x.org/4".into(), reading(Some(Ok(b"late".to_vec())))),
        ];
        waits.documents_in();
        let landed = |n: u64| waits.landed.iter().find(|(m, ..)| *m == n);
        assert_eq!(landed(1).unwrap().3.document.as_deref(), Some(&b"caps"[..]));
        let e = landed(2).unwrap().2.as_ref().unwrap_err();
        assert!(e.contains("404") && !e.contains("hunter2"), "{e}");
        assert!(landed(3).is_none() && waits.reading.len() == 1 && waits.reading[0].0 == 3);
        assert!(landed(4).is_none() && !waits.given_up(4, &doc(4)), "given up, it is forgotten");
        assert!(is_document(&doc(1)) && !is_document(&json!({"url": "https://x.org/1"})));
    }

    /// A command run again checks that what its download added is still there: a layer with its
    /// id but other data (one added after an undo), a tile layer taken away (another of its
    /// address left), or a table taken away, is said, not answered (#1202).
    #[test]
    fn a_rerun_says_when_what_its_download_added_is_gone() {
        let mut s = Session::new(crate::sample::world_project());
        s.leave_downloads = true;
        let asked = json!({"url": "https://x.org/a.geojson"});
        let id = s.map().layers[0].id;
        let answer: CmdResult = Ok(json!({"layer": id}));
        let added = Added::of(s.map(), &answer);
        assert!(added.layers.len() == 1 && !added.gone(s.map()), "{added:?}");
        s.rerun_landed = vec![(asked.clone(), answer.clone(), added)];
        assert_eq!(s.run("layer.addUrl", &asked).unwrap(), json!({"layer": id}));
        // Another map shown while the command waited: it would act on that one, and says so;
        // shown again, it is answered.
        s.run("map.new", &json!({"name": "Second"})).unwrap();
        s.run("map.activate", &json!({"name": "Second"})).unwrap();
        let e = s.run("layer.addUrl", &asked).unwrap_err();
        let first = s.project.maps[0].name.clone();
        assert!(e.contains(&format!("added to map '{first}', not the map shown now")), "{e}");
        // Its map deleted meanwhile: there is no showing it.
        let deleted = s.project.maps.remove(0);
        s.project.active_map = 0;
        let e = s.run("layer.addUrl", &asked).unwrap_err();
        assert!(e.contains("added to a map since taken away") && !e.contains("show that map"), "{e}");
        s.project.maps.insert(0, deleted);
        s.project.active_map = 1;
        // A download that failed added nothing: its own error, whichever map is shown.
        let failed: CmdResult = Err("https://x.org/a.geojson: 404 Not Found".into());
        let landed = s.rerun_landed.clone();
        s.rerun_landed = vec![(asked.clone(), failed.clone(), Added::of(&s.project.maps[0], &failed))];
        assert_eq!(s.run("layer.addUrl", &asked).unwrap_err(), "https://x.org/a.geojson: 404 Not Found");
        s.rerun_landed = landed;
        // A map put before it: still known as the map it was added to, not by its place.
        s.project.maps.insert(0, crate::map::Map::new("Before"));
        s.project.active_map = 1;
        assert_eq!(s.run("layer.addUrl", &asked).unwrap(), json!({"layer": id}));
        s.project.active_map = 0;
        let e = s.run("layer.addUrl", &asked).unwrap_err();
        assert!(e.contains(&format!("added to map '{first}', not the map shown now")), "{e}");
        s.project.maps.remove(0);
        s.run("map.activate", &json!({"name": first})).unwrap();
        assert_eq!(s.run("layer.addUrl", &asked).unwrap(), json!({"layer": id}));
        // Renamed while the command waited: still it.
        s.run("layer.rename", &json!({"layer": id, "name": "Renamed"})).unwrap();
        assert_eq!(s.run("layer.addUrl", &asked).unwrap(), json!({"layer": id}));
        // Another layer has its id now, of a file of the same name (its source is the same): not it.
        let added = s.rerun_landed[0].2.clone();
        let mut other = s.map().layer(id).unwrap().clone();
        other.renew_instance_id();
        let at = s.map().layers.iter().position(|l| l.id == id).unwrap();
        s.map_mut().layers[at] = other;
        s.rerun_landed = vec![(asked.clone(), answer, added)];
        let e = s.run("layer.addUrl", &asked).unwrap_err();
        assert!(e.contains("removed or undone"), "{e}");
        // A tile layer (a GeoTIFF read in place answers its place in the list), then taken away.
        let tiles = json!({"url": "https://x.org/{z}/{x}/{y}.png", "name": "T"});
        let answer = s.run("map.addTiles", &tiles);
        let added = Added::of(s.map(), &answer);
        assert!(added.tiles.len() == 1 && !added.gone(s.map()), "{added:?}");
        s.rerun_landed = vec![(asked.clone(), answer.clone(), added)];
        let at = answer.as_ref().unwrap()["index"].clone();
        assert_eq!(s.run("layer.addUrl", &asked).unwrap()["index"], at);
        // Another tile layer put above it: the answer gives where it is now.
        s.run("map.addTiles", &json!({"url": "https://y.org/{z}/{x}/{y}.png", "name": "U"})).unwrap();
        let moved = s.map().tiles.iter().position(|t| t.name == "T").unwrap();
        assert_eq!(s.run("layer.addUrl", &asked).unwrap()["index"], json!(moved));
        // The same address as an overlay too: not it, so with it taken away, the overlay doesn't
        // answer for it.
        s.run("map.addTiles", &json!({"url": "https://x.org/{z}/{x}/{y}.png", "name": "T2", "overlay": true})).unwrap();
        let moved = s.map().tiles.iter().position(|t| t.name == "T").unwrap();
        assert_eq!(s.run("layer.addUrl", &asked).unwrap()["index"], json!(moved));
        s.run("map.removeTiles", &json!({"index": moved})).unwrap();
        assert!(s.map().tiles.iter().any(|t| t.name == "T2"));
        let e = s.run("layer.addUrl", &asked).unwrap_err();
        assert!(e.contains("removed or undone"), "{e}");
        // A standalone table (a file with no geometry), then taken away.
        let answer = s.run("layer.addDataText", &json!({"fileName": "sites.csv", "text": "id,street\n1,Champ de Mars\n"}));
        assert!(answer.as_ref().unwrap()["table"].is_string(), "{answer:?}");
        s.rerun_landed = vec![(asked.clone(), answer.clone(), Added::of(s.map(), &answer))];
        assert_eq!(s.run("layer.addUrl", &asked), answer);
        s.run("table.remove", &json!({"table": "sites"})).unwrap();
        let e = s.run("layer.addUrl", &asked).unwrap_err();
        assert!(e.contains("the table its download added was removed or undone"), "{e}");
    }

    /// A number lands only the read it was given for: a plugin's has no login, and a read that
    /// may use one, or names a connection it wasn't given, is another.
    #[test]
    fn a_read_with_another_login_is_not_what_was_asked() {
        let u = "https://x.org/a.csv";
        let plugin = json!({"url": u, "anonymous": true});
        assert!(asked_by(&plugin, &json!({"url": u, "anonymous": true, "id": 1})));
        assert!(!asked_by(&plugin, &json!({"url": u, "id": 1})));
        assert!(!asked_by(&json!({"url": u}), &plugin));
        assert!(asked_by(&json!({"url": u, "connection": "c1"}), &json!({"url": u, "connection": "c1"})));
        assert!(!asked_by(&json!({"url": u, "connection": "c1"}), &json!({"url": u, "connection": "c2"})));
        assert!(!asked_by(&json!({"url": u}), &json!({"url": u, "connection": "c1"})));
    }

    /// A byte range of a GRIB file lands under the address the front end downloads, the range
    /// marked in it: that is what was asked, and another range of the same file isn't (#2428).
    #[test]
    fn a_byte_range_lands_under_its_marked_address() {
        let u = "https://x.org/model.grb";
        let asked = json!({"url": u, "bytes": [100, 199], "format": "grib", "name": "rain", "anonymous": true});
        let ranged = crate::cmd::layer::ranged_address(u, (100, 199));
        assert!(asked_by(&asked, &json!({"url": ranged, "name": "rain", "anonymous": true, "id": 3})));
        let other = crate::cmd::layer::ranged_address(u, (200, 299));
        assert!(!asked_by(&asked, &json!({"url": other, "name": "rain", "anonymous": true, "id": 3})));
        // An address asked with spaces around it: the app marks the range on it as given.
        let spaced = json!({"url": format!("{u} "), "bytes": [100, 199], "name": "rain", "anonymous": true});
        let marked = crate::cmd::layer::ranged_address(&format!("{u} "), (100, 199));
        assert!(asked_by(&spaced, &json!({"url": marked, "name": "rain", "anonymous": true, "id": 3})));
        assert!(asked_by(&spaced, &json!({"url": ranged, "name": "rain", "anonymous": true, "id": 3})));
        // Without a range asked, the marked address is another download.
        assert!(!asked_by(
            &json!({"url": u, "name": "rain", "anonymous": true}),
            &json!({"url": ranged, "name": "rain", "anonymous": true})
        ));
    }

    /// The rows of a box of a range (#3055) land with their box marked (`"window"`, as the app
    /// reads them off the frame), or as asked: the range with another box, or with none, isn't
    /// what was asked, nor are the rows of a box what a range asked without one is.
    #[test]
    fn the_rows_of_a_box_land_only_with_their_box() {
        let u = "https://x.org/model.grb";
        let bbox = json!([-51.45, -23.32, -39.46, -13.83]);
        let asked = json!({"url": u, "bytes": [100, 199], "bbox": bbox, "name": "rain", "anonymous": true});
        let ranged = crate::cmd::layer::ranged_address(u, (100, 199));
        let landed = |window: Value| json!({"url": ranged, "name": "rain", "anonymous": true, "id": 3, "window": window});
        assert!(asked_by(&asked, &landed(json!({"bbox": bbox}))));
        assert!(!asked_by(&asked, &landed(json!({"bbox": [-50, -23, -40, -14]}))));
        assert!(!asked_by(&asked, &json!({"url": ranged, "name": "rain", "anonymous": true, "id": 3})), "the whole record");
        // A failure the app says with the parameters asked.
        assert!(asked_by(&asked, &asked));
        // "view" stays "view": the box it was is the request's own.
        let view = json!({"url": u, "bytes": [100, 199], "bbox": "view", "anonymous": true});
        assert!(asked_by(&view, &json!({"url": ranged, "anonymous": true, "window": {"bbox": "view"}})));
        // A range asked without a box: its whole record lands it, the rows of a box don't.
        let whole = json!({"url": u, "bytes": [100, 199], "name": "rain", "anonymous": true});
        assert!(asked_by(&whole, &json!({"url": ranged, "name": "rain", "anonymous": true, "id": 3})));
        assert!(!asked_by(&whole, &landed(json!({"bbox": bbox}))));
        assert!(asked_by(&json!({"url": u, "bytes": [100, 199], "bbox": false}), &json!({"url": ranged})), "a false box is none");
    }

    fn load_test_plugin(id: &str) -> String {
        let package = rustgis_plugins::Package::from_zip(&rustgis_plugins::testing::package(id, &["edit", "network"])).unwrap();
        rustgis_plugins::load(package, "test").unwrap();
        format!("plugin:{id}/f")
    }

    fn ask(s: &mut Session, command: &str, params: Value) -> CmdResult {
        s.run_leaving_downloads(command, &json!({"op":"layer.addUrl", "params":params}))
    }

    /// Timeouts are one counted, redacted notice, and a real pinned command receives the failure.
    #[test]
    fn a_download_given_up_is_said_with_its_address() {
        let mut s = Session::new(crate::project::Project::default());
        let first = load_test_plugin("eng-slow-real");
        let other = load_test_plugin("eng-slow-other");
        ask(&mut s, &first, json!({"url":"https://x.org/slow.csv?token=hunter2"})).unwrap();
        let taken = s.take_url_requests();
        let mark = s.notice_mark();
        s.poll_plugin_retries();
        assert!(s.notices_since(mark).is_empty(), "it still has time");
        let ran = s.poll_plugin_retries_at(Instant::now() + REQUEST_WAIT);
        assert!(ran[0].1.is_err(), "{ran:?}");
        s.poll_plugin_retries();
        let said: Vec<_> = s.notices_since(mark).iter().filter(|n| n.error && n.text.contains("stopped waiting")).collect();
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].text.starts_with("https://x.org/slow.csv[query omitted]: no download") && !said[0].text.contains("hunter2"));
        // A real late claim is refused before its bytes can add anything.
        let id = s.download_started_for(&taken[0]).unwrap();
        assert!(s.download_landed(id, b"x,y\n1,2\n".to_vec()));
        let mut p = taken[0].params().clone();
        p["id"] = json!(id);
        assert!(s.complete_download(id, &p).unwrap_err().contains("stopped waiting"));
        assert!(s.work.downloaded.is_empty() && s.map().layers.is_empty());
        ask(&mut s, &first, json!({"url":"https://x.org/a.csv?token=hunter2"})).unwrap();
        ask(&mut s, &other, json!({"url":"https://x.org/b.csv"})).unwrap();
        let _taken = s.take_url_requests();
        let mark = s.notice_mark();
        s.poll_plugin_retries_at(Instant::now() + REQUEST_WAIT);
        let said: Vec<_> = s.notices_since(mark).iter().filter(|n| n.error && n.text.contains("stopped waiting")).collect();
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(
            said[0].text.starts_with("2 downloads")
                && said[0].text.contains("https://x.org/a.csv[query omitted]")
                && said[0].text.contains("https://x.org/b.csv")
                && !said[0].text.contains("b.csv[")
        );
        assert!(!said[0].text.contains("hunter2"));
        rustgis_plugins::unload("eng-slow-real");
        rustgis_plugins::unload("eng-slow-other");
    }

    #[test]
    fn a_waiting_answer_hides_the_keys_of_its_addresses() {
        let mut s = Session::new(crate::project::Project::default());
        let command = load_test_plugin("eng-keys-real");
        let doc = "https://x.org/doc.json?token=hunter2";
        let cache_key = key("eng-keys-real", doc);
        cache().in_flight.push((cache_key.clone(), Instant::now()));
        TEST.with(|t| t.set((false, false)));
        let r = s.run_leaving_downloads(&command, &json!({"op":"host.fetch","params":{"url":doc}})).unwrap();
        TEST.with(|t| t.set((false, true)));
        assert!(r["fetching"][0].as_str().unwrap().starts_with("https://x.org/doc.json") && !r.to_string().contains("hunter2"));
        let r = ask(&mut s, &command, json!({"url":"https://x.org/a.csv?token=hunter3"})).unwrap();
        assert!(r["downloading"][0].as_str().unwrap().starts_with("https://x.org/a.csv") && !r.to_string().contains("hunter3"));
        let taken = s.take_url_requests();
        assert!(taken[0].params()["url"].as_str().unwrap().contains("hunter3"), "the actual request remains exact");
        cache().in_flight.retain(|(k, _)| k != &cache_key);
        rustgis_plugins::unload("eng-keys-real");
    }

    /// A plugin's service download is added with the `drawingInfo` the app read from the ArcGIS
    /// layer's description, drawn as it says; the same key on a download that isn't a service's
    /// is a changed request, refused (#2080).
    #[test]
    fn a_plugins_service_download_is_added_with_its_drawing_info() {
        let mut s = Session::new(crate::project::Project::default());
        let command = load_test_plugin("eng-drawing-info");
        let answer = br#"{"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {"A": 1},
            "geometry": {"type": "Polygon", "coordinates": [[[0, 0], [1, 0], [1, 1], [0, 0]]]}}]}"#;
        let drawing = json!({"renderer": {"type": "simple", "symbol": {"type": "esriSFS", "color": [0, 92, 230, 255]}}});
        for (url, service) in
            [("https://x.org/arcgis/rest/services/Z/FeatureServer/0/query?f=geojson", true), ("https://x.org/zones.geojson", false)]
        {
            let mut asked = json!({"url": url, "name": if service { "Zones" } else { "Plain" }});
            if service {
                asked["service"] = json!(true);
            }
            ask(&mut s, &command, asked).unwrap();
            let taken = s.take_url_requests();
            let id = s.download_started_for(&taken[0]).unwrap();
            assert!(s.download_landed(id, answer.to_vec()));
            let mut p = taken[0].params().clone();
            p["id"] = json!(id);
            p["drawingInfo"] = drawing.clone();
            let r = s.complete_download(id, &p);
            if service {
                r.unwrap();
            } else {
                assert!(r.unwrap_err().contains("parameters changed"));
            }
        }
        let zones = s.map().layer_by_name("Zones").unwrap();
        let rustgis_map::Renderer::Single(sym) = zones.renderer else { panic!("{:?}", zones.renderer) };
        assert_eq!(sym.fill, rustgis_map::Rgba::rgb(0, 92, 230));
        assert!(s.map().layer_by_name("Plain").is_none());
        rustgis_plugins::unload("eng-drawing-info");
    }

    /// Refusal requires a real claim and cannot consume a different caller's bytes by number.
    #[test]
    fn a_refused_landing_hides_the_keys_of_its_address() {
        let mut s = Session::new(crate::project::Project::default());
        let command = load_test_plugin("eng-refuse-real");
        let url = "https://x.org/e.geojson?token=hunter2";
        ask(&mut s, &command, json!({"url":url})).unwrap();
        let taken = s.take_url_requests();
        let id = s.download_started_for(&taken[0]).unwrap();
        let n = taken[0].params()["request"].as_u64().unwrap();
        ask(&mut s, &command, json!({"url":"https://x.org/next.csv"})).unwrap();
        assert!(s.url_waits.given_up(n, taken[0].params()));
        assert!(s.download_landed(id, br#"{"type":"Point","coordinates":[1,2]}"#.to_vec()));
        let mut p = taken[0].params().clone();
        p["id"] = json!(id);
        s.merge_undo("late download");
        s.run("map.rename", &json!({"name":"Before late completion"})).unwrap();
        s.merge_undo("late download");
        let e = s.complete_download(id, &p).unwrap_err();
        assert!(e.starts_with("https://x.org/e.geojson") && e.contains("stopped waiting") && !e.contains("hunter2"), "{e}");
        let before = s.undo_depth();
        s.run("map.rename", &json!({"name":"After late completion"})).unwrap();
        assert_eq!(s.undo_depth(), before + 1, "a pre-guard completion refusal must consume its merge key");
        s.run("edit.undo", &Value::Null).unwrap();
        assert_eq!(s.map().name, "Before late completion");
        assert!(s.map().layers.is_empty() && s.work.downloaded.is_empty());
        rustgis_plugins::unload("eng-refuse-real");
    }

    /// Bookkeeping matches imports exactly and keeps bounded tombstones until a late delivery.
    #[test]
    fn landed_downloads_answer_every_waiting_run() {
        let mut waits = UrlWaits::default();
        let asked = json!({"url":"https://x.org/f.csv", "x":"lon", "anonymous":true});
        waits.wait(905, asked.clone());
        assert!(!waits.holds(905, &json!({"url":"https://x.org/f.csv", "x":"lng", "anonymous":true})));
        assert!(waits.holds(905, &json!({"url":"https://x.org/f.csv", "x":"lon", "anonymous":true,"id":3,"cog":true})));
        waits.land(905, Ok(json!({"layer":7})), Added::default());
        assert_eq!(waits.in_flight(&asked, |_| true), Some(905));
        assert_eq!(waits.in_flight(&asked, |_| false), None, "another owner cannot share it");
        assert!(waits.added_already(905, &asked));
        let passed = json!({"url":"https://x.org/g.csv","x":"lon","whole":true,"zoom":false,"dates":["2020"],"name":5,"bounds":"x"});
        waits.wait(906, passed);
        for zoom in [None, Some(true), Some(false)] {
            let mut p = json!({"url":"https://x.org/g.csv","x":"lon","id":4});
            if let Some(zoom) = zoom {
                p["zoom"] = json!(zoom);
            }
            assert!(waits.holds(906, &p));
        }
        assert!(!waits.holds(906, &json!({"url":"https://x.org/g.csv"})));
        waits.give_up(906, true);
        assert!(waits.given_up(906, &json!({"url":"https://x.org/g.csv","x":"lon"})));
        waits.refused(906);
        assert!(!waits.given_up(906, &json!({"url":"https://x.org/g.csv","x":"lon"})));
        let first = json!({"url":"https://x.org/out.csv"});
        waits.remember_given_up(800, first.clone());
        for n in 1..MAX_EXPIRED as u64 {
            waits.remember_given_up(10_000 + n, json!({"url":format!("https://x.org/{n}.csv")}));
        }
        assert!(waits.given_up_full() && waits.given_up(800, &first));
        waits.refused(800);
        assert!(!waits.given_up_full());
        let mut s = Session::new(crate::project::Project::default());
        let command = load_test_plugin("eng-full-real");
        ask(&mut s, &command, json!({"url":"https://x.org/kept.csv"})).unwrap();
        for n in 0..MAX_EXPIRED as u64 {
            s.url_waits.remember_given_up(10_000 + n, json!({"url":format!("https://x.org/{n}.csv")}));
        }
        let e = ask(&mut s, &command, json!({"url":"https://x.org/refused.csv"})).unwrap_err();
        assert!(e.contains("still under way") && e.contains("wasn't started"), "{e}");
        let kept = s.take_url_requests();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].params()["url"], "https://x.org/kept.csv");
        assert!(s.plugin_retries_waiting() && s.poll_plugin_retries().is_empty());
        rustgis_plugins::unload("eng-full-real");
        for cancelled in
            [vec!["https://x.org/a?token=hunter2".into()], vec!["https://x.org/a?token=hunter2".into(), "https://x.org/b".into()]]
        {
            let said = not_started(&cancelled);
            assert!(!said.contains("hunter2") && said.contains("https://x.org/a[query omitted]"), "{said}");
            // A second address with nothing taken out is named as it is.
            assert_eq!(said.contains("https://x.org/b"), cancelled.len() == 2, "{said}");
        }
        for clean in [vec!["https://x.org/a".into()], vec!["https://x.org/a".into(), "https://x.org/b".into()]] {
            assert!(!not_started(&clean).contains("omitted]"), "no query went, none said");
        }
        // A notice's own redaction already drops a public query and says so, whatever composed it:
        // naming the address with `address_in_message` changes that for secret queries only.
        let public = "https://x.org/wms?LAYER=a";
        let old = Session::redacted(&format!("its download of {} wasn't started", crate::sources::redact(public)));
        let new = Session::redacted(&format!("its download of {} wasn't started", crate::sources::address_in_message(public)));
        assert_eq!(old.as_str(), new.as_str());
        assert!(new.as_str().contains("https://x.org/wms[query omitted]"), "{}", new.as_str());
    }

    /// Sharing is bounded by the original plugin incarnation; duplicate clicks of that owner
    /// share one download, while another plugin gets its own real request and answer.
    #[test]
    fn a_failed_download_asked_again_is_downloaded_again() {
        let mut s = Session::new(crate::project::Project::default());
        let a = load_test_plugin("eng-share-real-a");
        let b = load_test_plugin("eng-share-real-b");
        let p = json!({"url":"https://x.org/a.csv"});
        ask(&mut s, &a, p.clone()).unwrap();
        let first = s.take_url_requests();
        ask(&mut s, &a, p.clone()).unwrap();
        assert!(s.take_url_requests().is_empty(), "same pinned owner shares its outstanding request");
        ask(&mut s, &b, p.clone()).unwrap();
        let other = s.take_url_requests();
        assert_ne!(first[0].params()["request"], other[0].params()["request"], "different plugin pins do not share authority");
        s.request_failed(first[0].params(), "404");
        let ran = s.poll_plugin_retries();
        assert_eq!(ran.len(), 1);
        assert_eq!(ran[0].0, a);
        assert!(ran[0].1.as_ref().unwrap_err().contains("404"));
        assert!(s.plugin_retries_waiting(), "the other owner's wait is intact");
        ask(&mut s, &a, p).unwrap();
        let again = s.take_url_requests();
        assert_ne!(again[0].params()["request"], first[0].params()["request"]);
        rustgis_plugins::unload("eng-share-real-a");
        rustgis_plugins::unload("eng-share-real-b");
    }

    /// Payload numbers never select an existing wait or authority. Native requests still get
    /// distinct engine receipts, and non-object requests are refused.
    #[test]
    fn a_number_given_for_another_address_is_set_aside() {
        let mut s = Session::new(crate::project::Project::default());
        s.request_url(&json!({"url":"https://x.org/a.geojson"})).unwrap();
        let first = s.take_url_requests();
        let n = first[0].params()["request"].as_u64().unwrap();
        s.request_url(&json!({"url":"https://x.org/a.geojson","request":n})).unwrap();
        s.request_url(&json!({"url":"https://x.org/b.geojson","request":n})).unwrap();
        let taken = s.take_url_requests();
        assert_eq!(taken.len(), 2);
        assert_ne!(taken[0].params()["request"], json!(n));
        assert_ne!(taken[1].params()["request"], taken[0].params()["request"]);
        assert!(s.request_url(&json!("https://x.org/d.geojson")).unwrap_err().contains("an object"));
    }

    /// In-place dispatch shares the same terminal result hook as downloaded-byte completion.
    #[test]
    fn an_owned_in_place_failure_settles_its_wait() {
        let mut s = Session::new(crate::project::Project::default());
        s.request_url(&json!({"url":""})).unwrap();
        let taken = s.take_url_requests();
        let p = taken[0].params();
        let n = p["request"].as_u64().unwrap();
        s.url_waits.wait(n, without_request(p));
        let id = s.download_started_for(&taken[0]).unwrap();
        let error = s.add_in_place_for(id, p).unwrap_err();
        assert!(error.contains("url is required"), "{error}");
        assert!(s.url_waits.landed.iter().any(|(m, _, answer, _)| *m == n && answer.is_err()));
        assert!(!s.url_waits.holds(n, p));
    }

    /// The ordinary pending-download cap can retire a plugin-owned claim below the claim cap.
    #[test]
    fn retiring_a_download_claim_settles_only_its_own_wait() {
        let mut s = Session::new(crate::project::Project::default());
        let mut requests = Vec::new();
        for url in ["https://retired.invalid/first.geojson", "https://retired.invalid/second.geojson"] {
            s.request_url(&json!({"url":url})).unwrap();
            let request = s.take_url_requests().pop().unwrap();
            let n = request.params()["request"].as_u64().unwrap();
            s.url_waits.wait(n, without_request(request.params()));
            let id = s.download_started_for(&request).unwrap();
            requests.push((id, n, request));
        }
        let (first, number, request) = &requests[0];
        let still = s.download_still(*first).unwrap();
        struct Live;
        impl crate::policy::Revocation for Live {
            fn allows(&self, _: crate::policy::Effects) -> bool {
                true
            }
        }
        let foreign = crate::policy::Scope::assistant(1521, std::sync::Arc::new(Live));
        s.with_scope(foreign, |s| {
            s.download_failed(*first);
            assert!(!s.download_done(*first));
            assert!(s.download_continues(*first).is_err());
            assert!(!s.download_landed(*first, Vec::new()));
        })
        .unwrap();
        assert!(still() && s.url_waits.holds(*number, request.params()), "foreign callbacks cannot consume the owner's claim or wait");
        for _ in 0..62 {
            s.download_started();
        }
        assert_eq!(
            requests.iter().filter(|(id, ..)| s.download_still(*id).is_some()).count(),
            2,
            "both original claims remain below the cap"
        );
        let mark = s.notice_mark();
        s.download_started();
        assert!(!still(), "retirement revokes its transport predicate");
        assert!(!s.url_waits.holds(*number, request.params()), "the retired request no longer blocks its plugin");
        let (_, other, request) = &requests[1];
        assert!(s.url_waits.holds(*other, request.params()), "the other wait is untouched");
        assert!(s.url_waits.landed.iter().any(|(n, _, answer, _)| n == number && answer.is_err()));
        assert_eq!(s.notices_since(mark).len(), 1, "retirement is reported once");
        s.download_failed(requests[1].0);
        assert!(!s.url_waits.holds(*other, request.params()), "an explicit failure also settles its exact wait");
        assert!(s.url_waits.landed.iter().any(|(n, _, answer, _)| n == other && answer.is_err()));
    }

    #[test]
    fn checks_addresses() {
        assert_eq!(checked(" https://example.com/a?b=1#frag ").unwrap(), "https://example.com/a?b=1");
        for bad in [
            "",
            "file:///etc/passwd",
            "s3://bucket/key",
            "ftp://example.com/x",
            "rustgis-anonymous:https://example.com/",
            "http://localhost:8080/",
            "http://127.0.0.1/",
            "http://10.0.0.1/",
            "http://169.254.169.254/latest/meta-data/",
            "http://[::1]/",
            "http://example.com/a b",
        ] {
            assert!(checked(bad).is_err(), "{bad}");
        }
        assert!(checked(&format!("https://example.com/{}", "a".repeat(MAX_URL))).is_err());
    }

    #[test]
    fn answers_text_and_json() {
        let a = answer("https://x.org/t", br#"{"select": [49059], "valid": true}"#, MAX_BYTES, false, true).unwrap();
        assert_eq!(a["json"]["select"][0], 49059);
        assert_eq!(a["url"], "https://x.org/t");
        let a = answer("https://x.org/t", b"\xEF\xBB\xBFplain", MAX_BYTES, false, true).unwrap();
        assert_eq!(a["text"], "plain");
        assert!(a.get("json").is_none());
        assert!(answer("https://x.org/t", b"{broken", MAX_BYTES, false, true).unwrap().get("json").is_none());
        // Not parsed when not asked to be (a large answer): `text` only.
        let a = answer("https://x.org/t", br#"{"a": 1}"#, MAX_BYTES, false, false).unwrap();
        assert_eq!(a, json!({"url": "https://x.org/t", "text": r#"{"a": 1}"#}));
        assert!(answer("https://x.org/t", b"\xff\xfe", MAX_BYTES, false, true).unwrap_err().contains("UTF-8"));
        assert!(answer("https://x.org/t", &vec![b' '; MAX_BYTES + 1], MAX_BYTES, false, true).unwrap_err().contains("larger"));
    }

    #[test]
    fn a_refusal_for_size_says_the_limit_and_what_raises_it() {
        let hint = format!("maxBytes raises it, up to {MAX_ASKED}");
        assert_eq!(with_limit_hint("larger than 10 bytes".into(), 10), format!("larger than 10 bytes: {hint}"));
        assert_eq!(
            with_limit_hint("5000 bytes is too large".into(), 10),
            format!("5000 bytes is too large, more than this fetch's 10: {hint}")
        );
        let most = format!("{MAX_ASKED} bytes is the most a plugin's fetch may read");
        assert_eq!(with_limit_hint(format!("larger than {MAX_ASKED} bytes"), MAX_ASKED), format!("larger than {MAX_ASKED} bytes: {most}"));
        // Anything else is left as it is: another limit's refusal, a server's answer.
        for other in ["larger than 11 bytes", "http status: 413: bytes is too large", "many bytes is too large"] {
            assert_eq!(with_limit_hint(other.into(), 10), other);
        }
        // An address named as fetched is said once, as the plugin gave it, its query left out.
        let url = "https://h.example.org/api?year=2024";
        let e = format!(
            "{}: the server doesn't answer byte-range requests",
            rustgis_data::diagnostics::address_in_message(&s3::anonymous(url))
        );
        let said = fetch_error(url, e, 10);
        assert!(!said.contains("rustgis-") && said.matches("h.example.org/api").count() == 1 && !said.contains("2024"), "{said}");
    }

    /// Answers fetched with a larger limit have their own budget: they never push the small ones
    /// out, and the newest always stays.
    #[test]
    fn large_answers_are_kept_apart() {
        let mut c = Cache::default();
        for i in 0..10 {
            c.keep(&format!("https://cache.test/small{i}"), Ok(json!({"text": "x"})), false);
        }
        let big = "x".repeat(CALL_ASKED / 2);
        for i in 0..3 {
            c.keep(&format!("https://cache.test/large{i}"), Ok(json!({"text": big})), true);
        }
        assert!((0..10).all(|i| c.get(&format!("https://cache.test/small{i}")).is_some()), "small answers stay");
        // Each counts twice its text: two fit the budget, the oldest went.
        assert!(c.get("https://cache.test/large0").is_none());
        assert!(c.get("https://cache.test/large1").is_some() && c.get("https://cache.test/large2").is_some());
        let large: usize = c.entries.iter().filter(|e| e.large).map(|e| e.size).sum();
        assert!(large <= LARGE_BYTES, "{large}");
    }

    /// One call's fetches above the default limit add up to at most `CALL_ASKED`, counted before
    /// anything is fetched; fetches within the default aren't counted.
    #[test]
    fn a_call_asks_for_a_bounded_total() {
        let url = "https://budget.example.org/a";
        let ceiling = Asked { max: MAX_ASKED, ..Asked::default() };
        cache().keep(&ceiling.key("eng-budget", url, 0), Ok(json!({"url": url, "text": "x"})), true);
        cache().keep(&key("eng-budget", url), Ok(json!({"url": url, "text": "y"})), false);
        let mut calls = Calls::for_plugin("eng-budget");
        assert_eq!(calls.fetch(&json!({"url": url, "maxBytes": MAX_ASKED})).unwrap()["text"], "x");
        assert_eq!(calls.fetch(&json!({"url": url})).unwrap()["text"], "y", "the default isn't counted");
        let e = calls.fetch(&json!({"url": url, "maxBytes": MAX_BYTES + 1})).unwrap_err();
        assert!(
            e.contains(&format!(
                "at most {CALL_ASKED} bytes with maxBytes above {MAX_BYTES} in all; this one asks for {} more",
                MAX_BYTES + 1
            )),
            "{e}"
        );
        assert_eq!(calls.count, 2, "a refused fetch isn't counted");
        // Nor is one refused for waiting for too many at once (the browser).
        let mut waiting = Calls::for_plugin("eng-budget-waiting");
        waiting.pending = (0..MAX_PENDING).map(|i| format!("eng-budget-waiting https://w.example.org/{i}")).collect();
        TEST.with(|t| t.set((false, false)));
        let e = waiting.fetch(&json!({"url": "https://w.example.org/more", "maxBytes": MAX_ASKED}));
        TEST.with(|t| t.set((false, true)));
        assert!(e.unwrap_err().contains(&format!("at most {MAX_PENDING} documents at once")));
        assert_eq!((waiting.count, waiting.asked), (0, 0), "given back");
        // The same for a large fetch the desktop app leaves off the frame, which doesn't wait (a
        // small one waits instead: `Calls::small_fits`).
        let mut app = Calls::for_plugin("eng-budget-waiting").leaving(true);
        app.pending = waiting.pending.clone();
        let e = app.fetch(&json!({"url": "https://w.example.org/more", "maxBytes": MAX_ASKED})).unwrap_err();
        assert!(e.contains(&format!("at most {MAX_PENDING} documents at once")), "{e}");
        assert_eq!((app.count, app.asked), (0, 0), "given back");
        // A new call starts again.
        assert_eq!(Calls::for_plugin("eng-budget").fetch(&json!({"url": url, "maxBytes": MAX_ASKED})).unwrap()["text"], "x");
    }

    /// On the desktop a small fetch is left off the frame only while the call's pending answers fit
    /// the cache for its next run (#4605): past [`MAX_PENDING`], or past what the cache keeps, it
    /// waits, as before, instead of failing or being fetched again run after run.
    #[test]
    fn the_desktop_waits_for_a_small_fetch_past_what_its_next_run_finds() {
        let asked = Asked::read(&json!({"url": "https://w.example.org/a"})).unwrap();
        let mut app = Calls::for_plugin("eng-small-fits").leaving(true);
        assert!(app.small_fits(&asked), "an empty call leaves it");
        app.small_pending = 3 * MAX_BYTES;
        assert!(app.small_fits(&asked), "4 at the default limit: 16 MiB counted twice");
        app.small_pending = 4 * MAX_BYTES;
        assert!(!app.small_fits(&asked), "a 5th would push the first out before the next run");
        app.small_pending = 0;
        app.pending = (0..MAX_PENDING).map(|i| format!("eng-small-fits https://w.example.org/{i}")).collect();
        assert!(!app.small_fits(&asked), "past MAX_PENDING it waits rather than fails");
    }

    /// On the desktop a fetch within [`MAX_BYTES`] that asks not to wait (`"wait": false`) leaves the
    /// frame too (#4605): it answers pending, as one over the limit does, instead of waiting for the
    /// network on the window's thread; a POST given it does too. A wrong `wait` is refused.
    #[test]
    fn the_desktop_leaves_a_small_fetch_off_the_frame() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/small", listener.local_addr().unwrap());
        TEST.with(|t| t.set((true, true)));
        let mut app = Calls::for_plugin("eng-small-app").leaving(true);
        let answer = app.fetch(&json!({"url": url, "wait": false})).unwrap();
        let refused = app.fetch(&json!({"url": url, "wait": "no"})).unwrap_err();
        let post = app.fetch(&json!({"url": url, "method": "POST", "body": "{}", "wait": false})).unwrap();
        TEST.with(|t| t.set((false, true)));
        assert_eq!(answer["pending"], true, "{answer}");
        assert_eq!(refused, "wait must be true or false");
        assert_eq!(post["pending"], true, "a POST takes wait too: {post}");
        assert_eq!(app.pending.len(), 2);
        drop(listener);
    }

    /// A POST is sent once for each time a command run sends it: two alike in one run are two,
    /// its next runs read their answers, and one whose answer is gone by then is an error, not a
    /// second POST. Natively each POST is sent, in one run too.
    #[test]
    fn a_post_is_sent_once_for_each_time_a_run_sends_it() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let url = format!("{base}/post");
        let sent = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = sent.clone();
        #[expect(clippy::disallowed_methods, reason = "a test's server answers on a thread of its own")]
        std::thread::spawn(move || {
            let mut failed: Vec<Vec<u8>> = Vec::new();
            for mut s in listener.incoming().flatten() {
                let (mut req, mut buf) = (Vec::new(), [0u8; 1024]);
                // The head and its 2-byte body.
                while !req.windows(4).any(|w| w == b"\r\n\r\n") || !req.ends_with(b"{}") {
                    match s.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => req.extend_from_slice(buf.get(..n).unwrap_or_default()),
                    }
                }
                let body = count.fetch_add(1, std::sync::atomic::Ordering::SeqCst).to_string();
                // Each `/once…` address fails its first time.
                let line = req.split(|b| *b == b'\r').next().unwrap_or_default().to_vec();
                let first = line.starts_with(b"POST /once") && !failed.contains(&line);
                let status = if first { "500 Internal Server Error" } else { "200 OK" };
                if first {
                    failed.push(line);
                }
                let _ = write!(s, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        let post = json!({"url": url, "method": "POST", "body": "{}"});
        let sends = || sent.load(std::sync::atomic::Ordering::SeqCst);
        // Natively, where no run waits for what a call left (the command line): each is sent.
        TEST.with(|t| t.set((true, true)));
        Calls::for_plugin("eng-post-run").in_run(7).fetch(&post).unwrap();
        Calls::for_plugin("eng-post-run").in_run(7).fetch(&post).unwrap();
        assert_eq!(sends(), 2);
        // In the desktop app, where the command may run again: waited for, and read by that run.
        let app = || Calls::for_plugin("eng-post-app").leaving(true).in_run(8);
        assert_eq!(app().fetch(&post).unwrap()["text"], "2");
        assert_eq!(app().fetch(&post).unwrap()["text"], "2");
        assert_eq!(sends(), 3, "not sent again for the next run");
        // The browser: two alike in one run, then its next runs.
        TEST.with(|t| t.set((true, false)));
        let mut first = Calls::for_plugin("eng-post-run").in_run(0);
        let run = first.run();
        for _ in 0..2 {
            assert_eq!(first.fetch(&post).unwrap()["pending"], true);
        }
        let t0 = Instant::now();
        while !first.pending.iter().all(|k| cache().landed(k)) && t0.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: polling for both POSTs to land
        }
        let answers = |calls: &mut Calls| -> Vec<String> {
            let mut got: Vec<String> = (0..2).map(|_| calls.fetch(&post).unwrap()["text"].as_str().unwrap().to_string()).collect();
            got.sort();
            got
        };
        for _ in 0..2 {
            assert_eq!(answers(&mut Calls::for_plugin("eng-post-run").in_run(run)), ["3", "4"]);
        }
        assert_eq!(sends(), 5, "each sent once, read by every next run");
        // Its answer dropped: an error, not sent again.
        cache().entries.retain(|e| !e.url.starts_with("eng-post-"));
        // Asked again in the same run (a plugin that catches the error), it is refused again.
        let mut rerun = Calls::for_plugin("eng-post-run").in_run(run);
        for _ in 0..3 {
            let e = rerun.fetch(&post).unwrap_err();
            assert!(e.contains(NOT_SENT_TWICE), "{e}");
        }
        TEST.with(|t| t.set((true, true)));
        let mut rerun = app();
        for _ in 0..2 {
            let e = rerun.fetch(&post).unwrap_err();
            assert!(e.contains(NOT_SENT_TWICE), "{e}");
        }
        assert_eq!((rerun.count, rerun.posts.len()), (0, 0), "nothing fetched: given back");
        assert_eq!(sends(), 5);
        // A POST tried again after an error: the next run, later than an error is usually kept,
        // reads the error and then the answer, as the first run did.
        let once = json!({"url": format!("{base}/once"), "method": "POST", "body": "{}"});
        let retry = || Calls::for_plugin("eng-post-retry").leaving(true).in_run(11);
        let mut first = retry();
        assert!(first.fetch(&once).unwrap_err().contains("http status: 500"));
        assert_eq!(first.fetch(&once).unwrap()["text"], "6");
        for e in cache().entries.iter_mut().filter(|e| e.url.starts_with("eng-post-retry ")) {
            e.at = Instant::now().checked_sub(ERROR_TTL + Duration::from_secs(1)).unwrap();
        }
        let mut next = retry();
        let e = next.fetch(&once).unwrap_err();
        assert!(e.contains("http status: 500"), "{e}");
        assert_eq!(next.fetch(&once).unwrap()["text"], "6");
        assert_eq!(sends(), 7);
        // The same in the browser, where the POST and its retry are made off the frame.
        let once = json!({"url": format!("{base}/once-web"), "method": "POST", "body": "{}"});
        let web = || Calls::for_plugin("eng-post-retry-web").in_run(12);
        let landed = |calls: &Calls| {
            let t0 = Instant::now();
            while !calls.pending.iter().all(|k| cache().landed(k)) && t0.elapsed() < Duration::from_secs(10) {
                std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: polling for the POST to land
            }
        };
        TEST.with(|t| t.set((true, false)));
        let mut first = web();
        assert_eq!(first.fetch(&once).unwrap()["pending"], true);
        landed(&first);
        let mut second = web();
        assert!(second.fetch(&once).unwrap_err().contains("http status: 500"));
        assert_eq!(second.fetch(&once).unwrap()["pending"], true, "the retry");
        landed(&second);
        for e in cache().entries.iter_mut().filter(|e| e.url.starts_with("eng-post-retry-web ")) {
            e.at = Instant::now().checked_sub(ERROR_TTL + Duration::from_secs(1)).unwrap();
        }
        let mut third = web();
        let e = third.fetch(&once).unwrap_err();
        assert!(e.contains("http status: 500"), "{e}");
        assert_eq!(third.fetch(&once).unwrap()["text"], "8");
        assert_eq!(sends(), 9);
        TEST.with(|t| t.set((true, true)));
        TEST.with(|t| t.set((false, true)));
    }

    #[test]
    fn each_plugin_has_answers_of_its_own() {
        let mut c = Cache::default();
        let url = "https://cache.test/t?token=1";
        c.keep(&key("one", url), Ok(json!({"text": "secret"})), false);
        assert!(c.get(&key("one", url)).is_some());
        assert!(c.get(&key("two", url)).is_none(), "another plugin's answer");
    }

    #[test]
    fn the_cache_is_bounded_and_keeps_errors_briefly() {
        let mut c = Cache::default();
        for i in 0..CACHE_ENTRIES + 10 {
            c.keep(&format!("https://cache.test/{i}"), Ok(json!({"text": ""})), false);
        }
        assert!(c.get("https://cache.test/0").is_none(), "the oldest went first");
        assert!(c.get(&format!("https://cache.test/{}", CACHE_ENTRIES + 9)).is_some());
        assert!(c.entries.len() <= CACHE_ENTRIES);
        c.in_flight.push(("https://cache.test/err".into(), Instant::now()));
        assert!(!c.landed("https://cache.test/err"));
        // A fetch that never answers is taken as lost after a while.
        if let Some(lost) = Instant::now().checked_sub(IN_FLIGHT_FOR) {
            c.in_flight.push(("https://cache.test/lost".into(), lost));
            assert!(c.landed("https://cache.test/lost"));
        }
        c.keep("https://cache.test/err", Err("HTTP 500".into()), false);
        assert!(c.landed("https://cache.test/err"));
        // An address no longer fetched counts as landed even once its answer is gone: the
        // command waiting for it runs again (and fetches it again) instead of waiting forever.
        assert!(c.landed("https://cache.test/never-kept"));
        // Every command waiting for it sees the error, until it expires.
        assert_eq!(c.get("https://cache.test/err"), Some(Err("HTTP 500".into())));
        assert_eq!(c.get("https://cache.test/err"), Some(Err("HTTP 500".into())));
        if let Some(e) = c.entries.iter_mut().find(|e| e.url == "https://cache.test/err") {
            e.at = e.at.checked_sub(ERROR_TTL).unwrap_or(e.at);
        }
        assert_eq!(c.get("https://cache.test/err"), None);
        // Large answers count by their bytes.
        let big = "x".repeat(MAX_BYTES / 2);
        for i in 0..40 {
            c.keep(&format!("https://cache.test/big{i}"), Ok(json!({"text": big})), false);
        }
        assert!(c.entries.iter().map(|e| e.size).sum::<usize>() <= CACHE_BYTES);
        assert!(c.get("https://cache.test/big39").is_some());
    }

    #[test]
    fn web_addresses_within_bounds_elements_and_addresses() {
        let ok_params = json!({"ids": ["a", "b", "c"], "url": "https://example.org/a.png"});
        let ok = web_addresses_within(&ok_params, 10, 2).unwrap();
        assert_eq!(ok, vec!["https://example.org/a.png"]);

        let many_elements = json!({"ids": [1, 2, 3, 4, 5, 6]});
        let too_many_elements = web_addresses_within(&many_elements, 5, 10).unwrap_err();
        assert!(too_many_elements.contains("over 5 values"), "{too_many_elements}");

        let many_urls = json!({"urls": ["https://a.example/1", "https://a.example/2", "https://a.example/3"]});
        let too_many_urls = web_addresses_within(&many_urls, 50, 2).unwrap_err();
        assert!(too_many_urls.contains("over 2 web addresses"), "{too_many_urls}");
    }
}
